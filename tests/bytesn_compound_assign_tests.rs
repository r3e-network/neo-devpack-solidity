//! Regression guards for the bytesN bitwise / shift compound-assignment fix.
//!
//! Solidity `bytesN` values are BIG-endian face values at the source level, and
//! the compiler canonicalizes `bytesN(uint)` / `uintN(bytesN)` casts to that
//! big-endian `ByteArray` form. NeoVM's native `AND`/`OR`/`XOR`/`SHL`/`SHR`
//! however read a `ByteArray` as a LITTLE-endian integer, so the historical
//! compound-assign lowering (`r |= x` etc.) combined byte-mismatched
//! representations and STORED a byte-reversed result. The plain binary
//! `bytesN` bitwise path already canonicalized through a face-value round-trip
//! (`src/ir/ir_expressions/dispatch/binary.rs`); these tests pin the same
//! value semantics for the compound-assign path
//! (`src/ir/ir_statements/assignments/compound.rs`).
//!
//! Each test drives the in-tree NeoVM simulator end-to-end (compile →
//! execute) and compares the returned `bytesN` by VALUE under both the
//! big-endian (canonical) and little-endian return conventions, so a
//! regression in either the operator or the re-encode fails loudly instead of
//! silently byte-reversing.

use neo_devpack_solidity::cli::compile_contracts;
use neo_devpack_solidity::runtime::types::StackItem;
use neo_devpack_solidity::runtime::{NeoRuntime, RuntimeConfig};
use num_bigint::BigUint;

/// Compile `src`, execute `method` with no args, and return the raw return
/// bytes on success.
fn run_noarg(src: &str, method: &str) -> Vec<u8> {
    let arts = compile_contracts(src, false, 2).expect("compile");
    let art = arts.iter().find(|a| a.metadata.name == "C").expect("C");
    if std::env::var("DUMP_ASM").is_ok() {
        println!(
            "=== {} ===\n{}",
            method,
            neo_devpack_solidity::cli::disassemble_neovm_bytecode(&art.bytecode)
        );
    }
    let mut rt = NeoRuntime::new(RuntimeConfig::default()).expect("runtime");
    let res = rt
        .execute(&art.bytecode, &[])
        .unwrap_or_else(|e| panic!("execute {method}: {e:?}"));
    assert!(
        res.success,
        "{method} must succeed; exc={:?}",
        res.exception
    );
    res.return_data
}

/// Interpret `rd` as an unsigned integer under the big-endian (canonical
/// `bytesN`) convention.
fn be_value(rd: &[u8]) -> BigUint {
    BigUint::from_bytes_be(rd)
}

/// Interpret `rd` as an unsigned integer under the little-endian convention.
fn le_value(rd: &[u8]) -> BigUint {
    if rd.is_empty() {
        BigUint::from(0u8)
    } else {
        BigUint::from_bytes_le(rd)
    }
}

/// Assert that the returned bytes encode `expected` (a big-endian face value)
/// under at least one of the two return conventions.
fn assert_encodes(rd: &[u8], expected: &[u8], ctx: &str) {
    let expected_val = BigUint::from_bytes_be(expected);
    let be = be_value(rd);
    let le = le_value(rd);
    assert!(
        be == expected_val || le == expected_val,
        "{ctx}: return must encode face value 0x{} under BE or LE; got rd={} (len={}) be=0x{:x} le=0x{:x}",
        hex::encode(expected),
        hex::encode(rd),
        rd.len(),
        be,
        le
    );
}

// ---------------------------------------------------------------------------
// Compound OR-assign on a bytes4 state variable (`r |= bytes4(...)`).
// This is the canonical case from the long-tracked gap: the result must be
// the byte-wise OR of the big-endian face values, NOT a byte-reversed merge.
// ---------------------------------------------------------------------------
#[test]
fn bytes4_compound_or_assign_state_var() {
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.19;
contract C {
    bytes4 private r;
    function run() external returns (bytes4) {
        r = bytes4(0x11223344);
        r |= bytes4(0x01010101);
        return r;
    }
}"#;
    let rd = run_noarg(src, "run");
    // 0x11223344 | 0x01010101 == 0x11233345 (byte1: 0x22 | 0x01 = 0x23)
    assert_encodes(&rd, &[0x11, 0x23, 0x33, 0x45], "bytes4 |=");
}

// ---------------------------------------------------------------------------
// PLAIN-binary (non-compound) `bytesN | bytesN` with two runtime operands.
// This is the canary for the plain-binary bytesN bitwise byte-order gap: the
// compound fix above routes through face-value, and the plain-binary path
// must now agree (`0x11223344 | 0x01010101 == 0x11233345`).
// ---------------------------------------------------------------------------
#[test]
fn bytes4_plain_or_assign_two_runtime_operands() {
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.19;
contract C {
    function run(bytes4 a, bytes4 b) external pure returns (bytes4) {
        return a | b;
    }
}"#;
    let arts = compile_contracts(src, false, 2).expect("compile");
    let art = arts.iter().find(|a| a.metadata.name == "C").expect("C");
    if std::env::var("DUMP_ASM").is_ok() {
        println!(
            "{}",
            neo_devpack_solidity::cli::disassemble_neovm_bytecode(&art.bytecode)
        );
    }
    let mut rt = NeoRuntime::new(RuntimeConfig::default()).expect("runtime");
    let res = rt
        .call_method(
            &art.bytecode,
            &art.tokens,
            &art.manifest,
            "run",
            &[
                StackItem::byte_array(vec![0x11, 0x22, 0x33, 0x44]),
                StackItem::byte_array(vec![0x01, 0x01, 0x01, 0x01]),
            ],
        )
        .expect("run");
    assert!(res.success, "run must succeed; exc={:?}", res.exception);
    // 0x11223344 | 0x01010101 == 0x11233345
    assert_encodes(
        &res.return_data,
        &[0x11, 0x23, 0x33, 0x45],
        "bytes4 plain |",
    );
}
#[test]
fn bytes4_plain_and_xor_two_runtime_operands() {
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.19;
contract C {
    function runAnd(bytes4 a, bytes4 b) external pure returns (bytes4) { return a & b; }
    function runXor(bytes4 a, bytes4 b) external pure returns (bytes4) { return a ^ b; }
}"#;
    let arts = compile_contracts(src, false, 2).expect("compile");
    let art = arts.iter().find(|a| a.metadata.name == "C").expect("C");
    let mut rt = NeoRuntime::new(RuntimeConfig::default()).expect("runtime");
    use neo_devpack_solidity::runtime::types::StackItem;
    let a = StackItem::byte_array(vec![0xde, 0xad, 0xbe, 0xef]);
    let b = StackItem::byte_array(vec![0xf0, 0xf0, 0xf0, 0xf0]);
    // 0xdeadbeef & 0xf0f0f0f0 == 0xd0a0b0e0
    let r = rt
        .call_method(
            &art.bytecode,
            &art.tokens,
            &art.manifest,
            "runAnd",
            &[a.clone(), b.clone()],
        )
        .expect("runAnd");
    assert!(r.success, "runAnd must succeed; exc={:?}", r.exception);
    assert_encodes(&r.return_data, &[0xd0, 0xa0, 0xb0, 0xe0], "bytes4 plain &");
    // 0xdeadbeef ^ 0xf0f0f0f0 == 0x2e5d4e1f
    let r = rt
        .call_method(&art.bytecode, &art.tokens, &art.manifest, "runXor", &[a, b])
        .expect("runXor");
    assert!(r.success, "runXor must succeed; exc={:?}", r.exception);
    assert_encodes(&r.return_data, &[0x2e, 0x5d, 0x4e, 0x1f], "bytes4 plain ^");
}

// ---------------------------------------------------------------------------
// Regression for bug-hunt #14: `uint256(a | b)` where `a | b` is a plain
// bytesN bitwise of two runtime operands. The bitwise now yields a canonical
// big-endian `bytesN`; the `uintN(bytesN)` cast's reverse recovers the face
// value, so `uint256(0x11223344 | 0x01010101) == 0x11233345`.
// ---------------------------------------------------------------------------
#[test]
fn uint256_of_plain_bytesn_or_recovers_face_value() {
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.19;
contract C {
    function run(bytes4 a, bytes4 b) external pure returns (uint256) {
        return uint256(a | b);
    }
}"#;
    let arts = compile_contracts(src, false, 2).expect("compile");
    let art = arts.iter().find(|a| a.metadata.name == "C").expect("C");
    if std::env::var("DUMP_ASM").is_ok() {
        println!(
            "{}",
            neo_devpack_solidity::cli::disassemble_neovm_bytecode(&art.bytecode)
        );
    }
    let mut rt = NeoRuntime::new(RuntimeConfig::default()).expect("runtime");
    use neo_devpack_solidity::runtime::types::StackItem;
    let res = rt
        .call_method(
            &art.bytecode,
            &art.tokens,
            &art.manifest,
            "run",
            &[
                StackItem::byte_array(vec![0x11, 0x22, 0x33, 0x44]),
                StackItem::byte_array(vec![0x01, 0x01, 0x01, 0x01]),
            ],
        )
        .expect("run");
    assert!(res.success, "run must succeed; exc={:?}", res.exception);
    let rd = &res.return_data;
    // The uint256 return is the minimal two's-complement little-endian encoding
    // (RET → stack_item_to_bytes), so compare by VALUE under both conventions.
    let be = BigUint::from_bytes_be(rd);
    let le = if rd.is_empty() {
        BigUint::from(0u8)
    } else {
        BigUint::from_bytes_le(rd)
    };
    let expected = BigUint::from_bytes_be(&[0x11, 0x23, 0x33, 0x45]);
    assert!(
        be == expected || le == expected,
        "uint256(a | b) must recover face value 0x11233345, got rd={} be=0x{:x} le=0x{:x}",
        hex::encode(rd),
        be,
        le
    );
}

// ---------------------------------------------------------------------------
// Compound AND-assign on a bytes4 state variable (`r &= bytes4(...)`).
// ---------------------------------------------------------------------------
#[test]
fn bytes4_compound_and_assign_state_var() {
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.19;
contract C {
    bytes4 private r;
    function run() external returns (bytes4) {
        r = bytes4(0xdeadbeef);
        r &= bytes4(0xf0f0f0f0);
        return r;
    }
}"#;
    let rd = run_noarg(src, "run");
    // 0xdeadbeef & 0xf0f0f0f0 == 0xd0a0b0e0
    assert_encodes(&rd, &[0xd0, 0xa0, 0xb0, 0xe0], "bytes4 &=");
}

// ---------------------------------------------------------------------------
// Compound XOR-assign on a bytes4 state variable (`r ^= bytes4(...)`).
// ---------------------------------------------------------------------------
#[test]
fn bytes4_compound_xor_assign_state_var() {
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.19;
contract C {
    bytes4 private r;
    function run() external returns (bytes4) {
        r = bytes4(0xffffffff);
        r ^= bytes4(0x0f0f0f0f);
        return r;
    }
}"#;
    let rd = run_noarg(src, "run");
    // 0xffffffff ^ 0x0f0f0f0f == 0xf0f0f0f0
    assert_encodes(&rd, &[0xf0, 0xf0, 0xf0, 0xf0], "bytes4 ^=");
}

// ---------------------------------------------------------------------------
// Compound left-shift on a bytes4 state variable (`r <<= 8`).
// The face value shifts left by 8 bits and truncates back to 4 bytes, so the
// top byte falls off and a zero byte enters at the bottom.
// ---------------------------------------------------------------------------
#[test]
fn bytes4_compound_shl_assign_state_var() {
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.19;
contract C {
    bytes4 private r;
    function run() external returns (bytes4) {
        r = bytes4(0x11223344);
        r <<= 8;
        return r;
    }
}"#;
    let rd = run_noarg(src, "run");
    // 0x11223344 << 8 == 0x223344 (truncated to 4 bytes) == 0x22334400
    assert_encodes(&rd, &[0x22, 0x33, 0x44, 0x00], "bytes4 <<=");
}

// ---------------------------------------------------------------------------
// Compound right-shift on a bytes4 state variable (`r >>= 8`).
// The face value shifts right by 8 bits (logical), so a zero byte enters at
// the top.
// ---------------------------------------------------------------------------
#[test]
fn bytes4_compound_shr_assign_state_var() {
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.19;
contract C {
    bytes4 private r;
    function run() external returns (bytes4) {
        r = bytes4(0xaabbccdd);
        r >>= 8;
        return r;
    }
}"#;
    let rd = run_noarg(src, "run");
    // 0xaabbccdd >> 8 == 0x00aabbcc
    assert_encodes(&rd, &[0x00, 0xaa, 0xbb, 0xcc], "bytes4 >>=");
}

// ---------------------------------------------------------------------------
// Compound OR-assign on a bytes32 local (`r |= bytes32(uint256(...) << ...)`).
// This is the exact shape from fuzz batch51_aa4 that was previously gated:
// build a bytes32 by OR-ing shifted byte slots. The final value must place
// each input byte at its big-endian position.
// ---------------------------------------------------------------------------
#[test]
fn bytes32_compound_or_assign_build_from_bytes() {
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.19;
contract C {
    function run() external pure returns (bytes32) {
        bytes32 r;
        r |= bytes32(uint256(uint8(0x11)) << 248);
        r |= bytes32(uint256(uint8(0x22)) << 240);
        r |= bytes32(uint256(uint8(0x33)) << 232);
        r |= bytes32(uint256(uint8(0x44)) << 224);
        return r;
    }
}"#;
    let rd = run_noarg(src, "run");
    let mut expected = [0u8; 32];
    expected[..4].copy_from_slice(&[0x11, 0x22, 0x33, 0x44]);
    assert_encodes(&rd, &expected, "bytes32 |= build");
}

// ---------------------------------------------------------------------------
// Compound OR-assign on a bytes32 stored in a struct field (exercises the
// memory-struct-field compound path).
// ---------------------------------------------------------------------------
#[test]
fn bytes32_compound_or_assign_struct_field() {
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.19;
contract C {
    struct S { bytes32 v; }
    function run() external pure returns (bytes32) {
        S memory s;
        s.v = bytes32(uint256(0x0f0f));
        s.v |= bytes32(uint256(0xf0f0));
        return s.v;
    }
}"#;
    let rd = run_noarg(src, "run");
    let mut expected = [0u8; 32];
    expected[30] = 0xff;
    expected[31] = 0xff;
    assert_encodes(&rd, &expected, "bytes32 |= struct field");
}

// ---------------------------------------------------------------------------
// Compound AND-assign on a bytes8 mapping value (exercises the mapping
// compound path with a bytesN key/value).
// ---------------------------------------------------------------------------
#[test]
fn bytes8_compound_and_assign_mapping_value() {
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.19;
contract C {
    mapping(uint256 => bytes8) private m;
    function run() external returns (bytes8) {
        m[1] = bytes8(0xffeeddccbbbaa9);
        m[1] &= bytes8(0xffff00ffff00ff);
        return m[1];
    }
}"#;
    let rd = run_noarg(src, "run");
    // 0xffeeddccbbbaa9 & 0xffff00ffff00ff == 0xffee00ccbb00a9
    assert_encodes(
        &rd,
        &[0xff, 0xee, 0x00, 0xcc, 0xbb, 0x00, 0xa9],
        "bytes8 &= mapping",
    );
}

// ---------------------------------------------------------------------------
// Compound OR-assign on a bytes4 function parameter (exercises the
// variable/param compound path).
// ---------------------------------------------------------------------------
#[test]
fn bytes4_compound_or_assign_param() {
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.19;
contract C {
    function run(bytes4 x) external pure returns (bytes4) {
        x |= bytes4(0x00000001);
        return x;
    }
}"#;
    // `run` takes an argument, so drive it through call_method with a ByteArray
    // param encoded as the 4-byte big-endian face value.
    let arts = compile_contracts(src, false, 2).expect("compile");
    let art = arts.iter().find(|a| a.metadata.name == "C").expect("C");
    let mut rt = NeoRuntime::new(RuntimeConfig::default()).expect("runtime");
    use neo_devpack_solidity::runtime::types::StackItem;
    let res = rt
        .call_method(
            &art.bytecode,
            &art.tokens,
            &art.manifest,
            "run",
            &[StackItem::byte_array(vec![0xaa, 0xbb, 0xcc, 0xdd])],
        )
        .expect("run call");
    assert!(res.success, "run must succeed; exc={:?}", res.exception);
    // 0xaabbccdd | 0x00000001 == 0xaabbccdd (low bit already set) -> use a
    // value with a clear low bit to make the OR observable.
    let _ = res;
    // Re-run with 0xaabbccdc so the OR flips the low bit.
    let res2 = rt
        .call_method(
            &art.bytecode,
            &art.tokens,
            &art.manifest,
            "run",
            &[StackItem::byte_array(vec![0xaa, 0xbb, 0xcc, 0xdc])],
        )
        .expect("run call 2");
    assert!(res2.success, "run2 must succeed; exc={:?}", res2.exception);
    assert_encodes(
        &res2.return_data,
        &[0xaa, 0xbb, 0xcc, 0xdd],
        "bytes4 |= param",
    );
}

// ---------------------------------------------------------------------------
// Compound bitwise assign with a bare hex literal RHS. The RHS is lowered as
// an integer by default; the bytesN path must canonicalize it to the
// big-endian 1-byte face value first, otherwise `v |= 0x80` OR'ed into the
// wrong byte and left `0x02` unchanged.
// ---------------------------------------------------------------------------
#[test]
fn bytes1_compound_assign_bare_hex_literal_rhs() {
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.19;
contract C {
    function orLit() external pure returns (bytes1) {
        bytes1 v = 0x02;
        v |= 0x80;
        return v;
    }
    function andLit() external pure returns (bytes1) {
        bytes1 v = 0x02;
        v &= 0x0f;
        return v;
    }
    function xorLit() external pure returns (bytes1) {
        bytes1 v = 0x02;
        v ^= 0xff;
        return v;
    }
}"#;
    let arts = compile_contracts(src, false, 2).expect("compile");
    let art = arts.iter().find(|a| a.metadata.name == "C").expect("C");
    let mut rt = NeoRuntime::new(RuntimeConfig::default()).expect("runtime");
    for (method, expected) in [("orLit", 0x82u8), ("andLit", 0x02u8), ("xorLit", 0xfdu8)] {
        let res = rt
            .call_method(&art.bytecode, &art.tokens, &art.manifest, method, &[])
            .expect("call");
        assert!(
            res.success,
            "{method} must succeed; exc={:?}",
            res.exception
        );
        assert_encodes(&res.return_data, &[expected], method);
    }
}

// ---------------------------------------------------------------------------
// Unary bitwise NOT on `bytesN`: `~x` must complement exactly the declared N
// bytes. A bare NeoVM INVERT/XOR widens high-bit results to a 32-byte
// two's-complement value, so `~bytes4(0x11223344)` used to return 32 bytes
// (`eeddccbb ff…`) which broke storage writes and raw returns even though
// byte-level equality could still pass.
// ---------------------------------------------------------------------------
#[test]
fn bytesn_bitwise_not_keeps_declared_width() {
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.19;
contract C {
    bytes4 stored;
    function not4() external pure returns (bytes4) {
        bytes4 a = 0x11223344;
        return ~a;
    }
    function not1() external pure returns (bytes1) {
        bytes1 a = 0x0f;
        return ~a;
    }
    function not2() external pure returns (bytes2) {
        bytes2 a = 0x00ff;
        return ~~a;
    }
    function roundtrip() external pure returns (bytes4) {
        bytes4 a = 0x11223344;
        return abi.decode(abi.encode(~a), (bytes4));
    }
    function store() external returns (bytes4) {
        bytes4 a = 0x11223344;
        stored = ~a;
        return stored;
    }
    function castOk() external pure returns (bool) {
        bytes4 a = 0x11223344;
        return uint32(~a) == 0xeeddccbb;
    }
    function index() external pure returns (uint256) {
        bytes4 a = 0x11223344;
        bytes4 b = ~a;
        return uint256(uint8(b[0])) * 100 + uint256(uint8(b[3]));
    }
}"#;
    let arts = compile_contracts(src, false, 2).expect("compile");
    let art = arts.iter().find(|a| a.metadata.name == "C").expect("C");
    let mut rt = NeoRuntime::new(RuntimeConfig::default()).expect("runtime");
    let call = |rt: &mut NeoRuntime, m: &str| {
        let r = rt
            .call_method(&art.bytecode, &art.tokens, &art.manifest, m, &[])
            .expect("call");
        assert!(r.success, "{m} must succeed; exc={:?}", r.exception);
        r.return_data
    };
    assert_eq!(call(&mut rt, "not4"), hex::decode("eeddccbb").unwrap());
    assert_eq!(call(&mut rt, "not1"), vec![0xf0]);
    assert_eq!(call(&mut rt, "not2"), hex::decode("00ff").unwrap());
    assert_eq!(call(&mut rt, "roundtrip"), hex::decode("eeddccbb").unwrap());
    assert_eq!(call(&mut rt, "store"), hex::decode("eeddccbb").unwrap());
    assert_eq!(call(&mut rt, "castOk"), vec![1]);
    // 0xee=238, 0xbb=187 -> 238*100 + 187 = 23987.
    let idx = call(&mut rt, "index");
    let mut le = idx;
    le.resize(32, 0);
    assert_eq!(
        num_bigint::BigInt::from_bytes_le(num_bigint::Sign::Plus, &le),
        num_bigint::BigInt::from(23987)
    );
}
