//! Single-transaction Neo N3 deployment. Only the invocation script is
//! compressed. ContractManagement receives the original NEF and compact JSON.
use super::{parse_nef, parse_uint160_hex_be, MAX_NEF_SIZE, MAX_TRANSACTION_SCRIPT_SIZE};
use crate::codegen::{emit_syscall, native_contract_hash, push_data, push_integer_bigint};
use crate::ir::NativeContract;
use crate::opcode::OpCode::{
    ADD, CONVERT, INC, INITSLOT, JMP, JMPGE, JMPGT, LDLOC0, LDLOC1, LDLOC2, LDLOC3, LDLOC4, LDLOC5,
    MEMCPY, NEWBUFFER, PACK, PICKITEM, PUSH0, PUSH15, PUSH2, PUSH3, PUSH8, PUSHF, PUSHINT8,
    PUSHNULL, PUSHT, SHL, SIZE, STLOC0, STLOC1, STLOC2, STLOC3, STLOC4, STLOC5, SUB,
};
use num_bigint::BigInt;
use serde_json::Value;

/// Build an unsigned invocation script, suitable for a transaction's Script
/// field. Arguments are packed as a native array for the compiler's _deploy
/// entry point. Data strings are UTF-8. Use {"bytes":"0x..."} for raw bytes,
/// {"hash160":"0x..."} for a displayed Neo hash and {"integer":"..."} for
/// a decimal integer beyond JSON's native range.
pub fn build_deployment_script(
    nef: &[u8],
    manifest: &Value,
    args: &[Value],
) -> Result<Vec<u8>, String> {
    if nef.len() > MAX_NEF_SIZE {
        return Err(format!("NEF exceeds the {MAX_NEF_SIZE}-byte VM item limit"));
    }
    parse_nef(nef)?;
    let json = serde_json::to_vec(manifest).map_err(|e| e.to_string())?;
    if json.len() > u16::MAX as usize {
        return Err("Manifest exceeds the 65535-byte Neo N3 manifest limit".into());
    }

    let mut parameters = Vec::new();
    if !args.is_empty() {
        let mut count = 0;
        pack(&mut parameters, args, &mut count)?;
    }
    let mut call = Vec::new();
    call.extend([
        if args.is_empty() { PUSH2 } else { PUSH3 }.byte(),
        PACK.byte(),
        PUSH15.byte(),
    ]);
    push_data(&mut call, b"deploy");
    push_data(
        &mut call,
        &native_contract_hash(NativeContract::ContractManagement),
    );
    emit_syscall(&mut call, "System.Contract.Call");

    let mut script = Vec::new();
    if super::direct_deploy_script_size(nef.len(), json.len()) + parameters.len()
        <= MAX_TRANSACTION_SCRIPT_SIZE
    {
        script.extend(parameters);
        push_data(&mut script, &json);
        push_data(&mut script, nef);
    } else {
        // Decode each item separately. Their combined size may exceed
        // MaxItemSize even when both are independently valid.
        script.extend([INITSLOT.byte(), 6, 0]);
        script.extend(parameters);
        emit_item(&mut script, &json)?;
        emit_item(&mut script, nef)?;
    }
    script.extend(call);
    if script.len() > MAX_TRANSACTION_SCRIPT_SIZE {
        return Err(format!("Deployment script still needs {} bytes after compression, exceeding the {MAX_TRANSACTION_SCRIPT_SIZE}-byte transaction script limit", script.len()));
    }
    Ok(script)
}

fn pack(code: &mut Vec<u8>, args: &[Value], count: &mut usize) -> Result<(), String> {
    // Leave room for the decoder's locals and temporary stack items.
    *count = count.saturating_add(args.len() + 1);
    if *count > 2000 {
        return Err("Too many constructor argument items for the NeoVM stack".into());
    }
    for arg in args.iter().rev() {
        match arg {
            Value::Null => code.push(PUSHNULL.byte()),
            Value::Bool(v) => code.push(if *v { PUSHT } else { PUSHF }.byte()),
            Value::Number(n) => integer(code, &n.to_string())?,
            Value::String(s) => push_data(code, s.as_bytes()),
            Value::Array(items) => pack(code, items, count)?,
            Value::Object(obj) => {
                if obj.len() != 1 {
                    return Err("Expected one constructor argument type tag".into());
                }
                if let Some(Value::String(s)) = obj.get("bytes") {
                    let data = hex::decode(s.strip_prefix("0x").unwrap_or(s))
                        .map_err(|e| e.to_string())?;
                    push_data(code, &data);
                } else if let Some(Value::String(s)) = obj.get("hash160") {
                    push_data(code, &parse_uint160_hex_be(s)?);
                } else if let Some(Value::String(s)) = obj.get("integer") {
                    integer(code, s)?;
                } else {
                    return Err("Expected a bytes, hash160 or integer constructor argument".into());
                }
            }
        }
        if code.len() > MAX_TRANSACTION_SCRIPT_SIZE {
            return Err("Constructor data exceeds the transaction script limit".into());
        }
    }
    push_integer_bigint(code, &args.len().into());
    code.push(PACK.byte());
    Ok(())
}

fn integer(code: &mut Vec<u8>, s: &str) -> Result<(), String> {
    let n: BigInt = s
        .parse()
        .map_err(|_| "Expected an integer constructor argument")?;
    if n.bits() > 256 || n < -(BigInt::from(1) << 255usize) {
        return Err("Constructor integer is outside the int256/uint256 range".into());
    }
    push_integer_bigint(code, &n);
    Ok(())
}

// Literal run: tag 0..127 followed by tag + 1 bytes.
// Match: tag 128..255 followed by a positive little-endian u16 distance.
// Copy tag - 124 bytes from the already materialized prefix. No match may
// overlap its destination, including short-period runs like 00 00 00 00.
fn encode(bytes: &[u8]) -> Vec<u8> {
    use std::collections::HashMap;
    let mut latest = HashMap::new();
    let mut previous = vec![usize::MAX; bytes.len()];
    let mut packed = Vec::new();
    let mut pos = 0;
    let mut start = 0;
    while pos < bytes.len() {
        let mut best = 0;
        let mut distance = 0;
        if let Some(key) = bytes.get(pos..pos + 4) {
            let mut cursor = latest.get(key).copied();
            for _ in 0..48 {
                let Some(j) = cursor else { break };
                if j == usize::MAX || pos - j > u16::MAX as usize {
                    break;
                }
                cursor = Some(previous[j]);
                let limit = (bytes.len() - pos).min(pos - j).min(131);
                if limit < 4 || limit <= best {
                    continue;
                }
                let mut n = 4;
                while n < limit && bytes[j + n] == bytes[pos + n] {
                    n += 1;
                }
                if n > best {
                    best = n;
                    distance = pos - j;
                    if n == 131 {
                        break;
                    }
                }
            }
        }
        if best > 0 {
            if start < pos {
                packed.push((pos - start - 1) as u8);
                packed.extend_from_slice(&bytes[start..pos]);
            }
            packed.push((best + 124) as u8);
            packed.extend_from_slice(&(distance as u16).to_le_bytes());
            start = pos + best;
        } else {
            best = 1;
            if pos - start == 127 || pos + 1 == bytes.len() {
                packed.push((pos - start) as u8);
                packed.extend_from_slice(&bytes[start..=pos]);
                start = pos + 1;
            }
        }
        for (j, link) in previous.iter_mut().enumerate().skip(pos).take(best) {
            if let Some(key) = bytes.get(j..j + 4) {
                *link = latest.insert(key, j).unwrap_or(usize::MAX);
            }
        }
        pos += best;
    }
    packed
}

fn emit_item(script: &mut Vec<u8>, data: &[u8]) -> Result<(), String> {
    let packed = encode(data);
    let mut code = Vec::new();
    push_data(&mut code, &packed);
    code.push(STLOC0.byte());
    push_integer_bigint(&mut code, &data.len().into());
    // Locals 0..5 are source, destination, input cursor, output cursor,
    // tag/length and distance. MEMCPY consumes dst, dstPos, src, srcPos, n.
    macro_rules! ops {
        ($($op:ident),+) => { code.extend([$($op.byte()),+]) };
    }
    ops!(NEWBUFFER, STLOC1, PUSH0, STLOC2, PUSH0, STLOC3);
    let head = code.len();
    ops!(LDLOC2, LDLOC0, SIZE);
    let end = code.len();
    code.extend([JMPGE.byte(), 0]);
    ops!(LDLOC0, LDLOC2, PICKITEM, STLOC4, LDLOC2, INC, STLOC2, LDLOC4);
    code.extend([PUSHINT8.byte(), 127]);
    let backref = code.len();
    code.extend([JMPGT.byte(), 0]);
    ops!(LDLOC4, INC, STLOC4, LDLOC1, LDLOC3, LDLOC0, LDLOC2, LDLOC4, MEMCPY);
    ops!(LDLOC2, LDLOC4, ADD, STLOC2);
    let done = code.len();
    code.extend([JMP.byte(), 0]);
    patch(&mut code, backref, None)?;
    code.extend([
        LDLOC4.byte(),
        PUSHINT8.byte(),
        124,
        SUB.byte(),
        STLOC4.byte(),
    ]);
    ops!(LDLOC0, LDLOC2, PICKITEM, LDLOC0, LDLOC2, INC, PICKITEM, PUSH8, SHL, ADD, STLOC5);
    ops!(LDLOC1, LDLOC3, LDLOC1, LDLOC3, LDLOC5, SUB, LDLOC4, MEMCPY);
    ops!(LDLOC2, PUSH2, ADD, STLOC2);
    patch(&mut code, done, None)?;
    ops!(LDLOC3, LDLOC4, ADD, STLOC3);
    let repeat = code.len();
    code.extend([JMP.byte(), 0]);
    patch(&mut code, repeat, Some(head))?;
    patch(&mut code, end, None)?;
    code.extend([LDLOC1.byte(), CONVERT.byte(), 0x28]); // immutable ByteString
    if code.len() < data.len() {
        script.extend(code);
    } else {
        push_data(script, data);
    }
    Ok(())
}

fn patch(code: &mut [u8], branch: usize, to: Option<usize>) -> Result<(), String> {
    let distance = to.unwrap_or(code.len()) as isize - branch as isize;
    code[branch + 1] =
        i8::try_from(distance).map_err(|_| "Deployment decoder branch out of range")? as u8;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::neo::build_nef;
    use crate::opcode::OpCode::{PUSH1, PUSHDATA1, PUSHDATA2, RET};
    use serde_json::json;

    fn decode(packed: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut cursor = packed;
        while let Some((&tag, tail)) = cursor.split_first() {
            if tag < 128 {
                let (literal, rest) = tail.split_at(usize::from(tag) + 1);
                out.extend_from_slice(literal);
                cursor = rest;
            } else {
                let n = usize::from(tag) - 124;
                let d = usize::from(u16::from_le_bytes([tail[0], tail[1]]));
                assert!(d >= n && d <= out.len());
                let base = out.len() - d;
                out.extend_from_within(base..base + n);
                cursor = &tail[2..];
            }
        }
        out
    }

    #[test]
    fn compression_handles_runs_distance_and_literal_boundaries() {
        let mut data = Vec::new();
        for n in [
            0usize, 1, 3, 4, 127, 128, 129, 131, 255, 65535, 65536, 131070,
        ] {
            data.resize(n, 0);
            assert_eq!(decode(&encode(&data)), data);
            let sequence: Vec<_> = (0..n).map(|i| (i % 251) as u8).collect();
            assert_eq!(decode(&encode(&sequence)), sequence);
        }
    }

    #[test]
    fn compact_deploy_preserves_the_exact_image_and_honors_limits() {
        let m = json!({"name":"Example"});
        let small = build_nef(&[RET.byte()], "compiler").unwrap();
        let direct = build_deployment_script(&small, &m, &[]).unwrap();
        assert_eq!(
            direct.len(),
            super::super::direct_deploy_script_size(
                small.len(),
                serde_json::to_vec(&m).unwrap().len()
            )
        );
        assert!(direct.windows(small.len()).any(|x| x == small));
        let large = build_nef(&vec![RET.byte(); 120000], "compiler").unwrap();
        let packed = build_deployment_script(&large, &m, &[]).unwrap();
        assert_eq!(&packed[..3], &[INITSLOT.byte(), 6, 0]);
        let pos = 3 + 2 + serde_json::to_vec(&m).unwrap().len();
        assert_eq!(packed[pos], PUSHDATA2.byte());
        let len = usize::from(u16::from_le_bytes([packed[pos + 1], packed[pos + 2]]));
        assert_eq!(decode(&packed[pos + 3..pos + 3 + len]), large);
        let noisy: Vec<_> = (0u32..18000).flat_map(u32::to_le_bytes).collect();
        let unfit = build_nef(&noisy, "compiler").unwrap();
        assert!(build_deployment_script(&unfit, &m, &[]).is_err());
        assert!(build_deployment_script(&vec![0; MAX_NEF_SIZE + 1], &m, &[]).is_err());
        assert!(build_deployment_script(&small, &json!("x".repeat(65536)), &[]).is_err());
    }

    #[test]
    fn constructor_data_can_tip_a_full_direct_script_into_compression() {
        let image = build_nef(&[RET.byte()], "compiler").unwrap();
        // PUSHDATA1 for NEF, PUSHDATA2 for JSON and the 38-byte call.
        let json_size = MAX_TRANSACTION_SCRIPT_SIZE - image.len() - 2 - 3 - 38;
        let empty = json!({"name":"Example","extra":""});
        let padding = json_size - serde_json::to_vec(&empty).unwrap().len();
        let m = json!({"name":"Example","extra":"a".repeat(padding)});
        let exact = build_deployment_script(&image, &m, &[]).unwrap();
        assert_eq!(exact.len(), MAX_TRANSACTION_SCRIPT_SIZE);
        let args = [json!(1)];
        let packed = build_deployment_script(&image, &m, &args).unwrap();
        assert_eq!(
            &packed[..6],
            &[
                INITSLOT.byte(),
                6,
                0,
                PUSH1.byte(),
                PUSH1.byte(),
                PACK.byte()
            ]
        );
        assert!(packed.len() < MAX_TRANSACTION_SCRIPT_SIZE);
        assert!(packed.windows(image.len()).any(|b| b == image));
        assert_eq!(packed, build_deployment_script(&image, &m, &args).unwrap());
        assert!(build_deployment_script(&image, &empty, &[json!("a".repeat(65536))]).is_err());
        assert!(build_deployment_script(&image, &empty, &vec![json!(0); 2048]).is_err());
    }

    #[test]
    fn native_arguments_use_neo_byte_order_and_reject_invalid_data() {
        let mut bytes = Vec::new();
        let mut count = 0;
        pack(
            &mut bytes,
            &[
                json!({"bytes":"0x1234"}),
                json!({"hash160":"0x0102030405060708090a0b0c0d0e0f1011121314"}),
            ],
            &mut count,
        )
        .unwrap();
        let mut expected = vec![PUSHDATA1.byte(), 20];
        expected.extend((1..=20).rev());
        expected.extend([PUSHDATA1.byte(), 2, 0x12, 0x34, PUSH2.byte(), PACK.byte()]);
        assert_eq!(bytes, expected);
        for bad in [
            json!(1.5),
            json!({"hash160":"00"}),
            json!({"bytes":"xy"}),
            json!({"integer":"9".repeat(79)}),
            json!({"unexpected":true}),
        ] {
            assert!(pack(&mut bytes, &[bad], &mut count).is_err());
        }
    }
}
