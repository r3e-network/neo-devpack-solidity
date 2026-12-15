//! Calls built without an interface-typed receiver. Keep the original return
//! data predicate and require a complete selector-prefixed input frame.
use super::arrays::{args, number, offset, store, variable};
use super::*;
use solang_parser::pt::{YulExpression as Expr, YulStatement as Stmt};
use Instruction::{
    BinaryOp, CallBuiltin, Convert, LoadLocal, LoadParameter, PushLiteral, StoreLocal,
};

const UINT: ValueType = ValueType::Integer {
    signed: false,
    bits: 256,
};

/// Only bind the complete buffer of a directly initialized creation image.
/// Arbitrary initcode, value transfers and partial buffers are not Neo deployments.
pub(super) fn create2(
    call: &[Expr],
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> Option<()> {
    let [value, start, size, salt] = call else {
        return None;
    };
    let buffer = variable(offset(start, 32)?)?;
    let [length_of] = args(size, "mload")? else {
        return None;
    };
    if ctx.is_safe
        || !number(value, 0)
        || variable(length_of)? != buffer
        || state.yul_locals.contains_key(buffer)
    {
        return None;
    }
    let slot = ctx.resolve_local(buffer)?;
    let mut stores = out
        .iter()
        .enumerate()
        .filter(|(_, op)| **op == StoreLocal(slot));
    let (index, _) = stores.next()?;
    if stores.next().is_some() {
        return None;
    }
    // The buffer must be built from exactly one creation image. `type(C).creationCode`
    // always lowers to the image plus a Buffer conversion.
    let mut codes = out[..index]
        .iter()
        .enumerate()
        .filter(|(_, op)| matches!(op, Instruction::ContractCode { runtime: false, .. }));
    let (code_index, name) = match codes.next() {
        Some((at, Instruction::ContractCode { name, .. })) => (at, name.clone()),
        _ => return None,
    };
    if codes.next().is_some() {
        return None;
    }
    if out.get(code_index + 1)
        != Some(&Convert {
            target: ConvertTarget::Buffer,
        })
    {
        return None;
    }
    // Anything between the image and the store is the appended constructor
    // payload. The image must come first, so the deployer can check the
    // buffer prefix against the linked child and decode only the tail.
    let appends_args = code_index + 2 != index;
    if appends_args {
        // A memory `bytes` local holds a writable Buffer, so the lowering
        // normalizes the concatenation result (`CAT` → ByteString) with a
        // trailing Convert→Buffer right before the store. Inspect the payload
        // instruction underneath it.
        let payload = match out.get(index - 1) {
            Some(Convert {
                target: ConvertTarget::Buffer,
            }) => index - 2,
            _ => index - 1,
        };
        match out.get(payload) {
            // `abi.encodePacked(image, args...)` reaches the runtime fallback
            // whenever the image type is unknown to the direct lowering, and
            // that fallback emits a Neo `serialize` frame. Packed mode is
            // plain concatenation, so use the raw CAT chain instead.
            Some(CallBuiltin {
                builtin: BuiltinCall::AbiEncodePacked,
                arg_count,
            }) => {
                let arg_count = *arg_count;
                out[payload] = CallBuiltin {
                    builtin: BuiltinCall::BytesConcat,
                    arg_count,
                };
            }
            Some(CallBuiltin {
                builtin: BuiltinCall::BytesConcat,
                ..
            }) => {}
            _ => return None,
        }
    }
    out.push(LoadLocal(slot));
    if !lower_yul_expression(salt, state, ctx, out) {
        return None;
    }
    // CREATE2 salts occupy one EVM word. Normalize integers (including
    // Neo's negative representation of the high half of uint256) so a
    // numeric salt and the equivalent bytes32 select the same identity.
    let salt_ty = variable(salt)
        .filter(|n| !state.yul_locals.contains_key(*n))
        .and_then(|n| ctx.variable_type(n));
    match salt_ty {
        Some(ty @ (ValueType::ByteArray { fixed_len: Some(_) } | ValueType::Address)) => {
            emit_expr_static_abi_slot_for_value_type(&ty, ctx, out)?;
        }
        _ => {
            let done = ctx.next_label();
            out.push(Instruction::Dup);
            out.push(Instruction::IsType {
                target: ConvertTarget::Integer,
            });
            out.push(Instruction::JumpIf { target: done });
            emit_expr_static_abi_slot_for_value_type(
                &ValueType::Integer {
                    signed: true,
                    bits: 256,
                },
                ctx,
                out,
            )?;
            out.push(Instruction::Label(done));
        }
    }
    out.push(Instruction::Create2 { name, appends_args });
    Some(())
}

/// CALL with no input or output and a value operand is the Yul form of
/// address.send. Use the same native GAS units as Solidity send/transfer.
pub(super) fn native(
    call: &[Expr],
    state: &YulLoweringState,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> Option<()> {
    let [gas, to, amount, start, size, dst, cap] = call else {
        return None;
    };
    let to = variable(to)?;
    let amount = variable(amount)?;
    if ctx.is_safe
        || !args(gas, "gas")?.is_empty()
        || ![start, size, dst, cap].iter().all(|arg| number(arg, 0))
        || [to, amount]
            .iter()
            .any(|name| state.yul_locals.contains_key(*name))
        || ctx.parameter_type(to)? != &ValueType::Address
        || ctx.parameter_type(amount)? != &UINT
    {
        return None;
    }
    let receiver = *ctx.param_index_map.get(to)?;
    let value = *ctx.param_index_map.get(amount)?;
    let caught = ctx.next_label();
    let end = ctx.next_label();
    let result = ctx.allocate_local(format!("#gas_sent_{end}"), None);
    out.extend([
        Instruction::Try {
            catch_target: caught,
        },
        CallBuiltin {
            builtin: BuiltinCall::Syscall("System.Runtime.GetExecutingScriptHash".into()),
            arg_count: 0,
        },
        LoadParameter(receiver),
        LoadParameter(value),
        PushLiteral(LiteralValue::ByteArray(Vec::new())),
        CallBuiltin {
            builtin: BuiltinCall::NativeCall {
                contract: NativeContract::Gas,
                method: "transfer".into(),
            },
            arg_count: 4,
        },
        StoreLocal(result),
        PushLiteral(LiteralValue::ByteArray(Vec::new())),
        Instruction::StoreReturnData,
        Instruction::EndTry { target: end },
        Instruction::Label(caught),
        Convert {
            target: ConvertTarget::ByteArray,
        },
        Instruction::StoreReturnData,
        PushLiteral(LiteralValue::Boolean(false)),
        StoreLocal(result),
        Instruction::EndTry { target: end },
        Instruction::Label(end),
        LoadLocal(result),
    ]);
    ctx.record_warning_with_suggestion(
        "Empty-input Yul CALL with value transfers native GAS in its smallest units on Neo N3.",
        "Check the amount and account for Neo payment callbacks when porting ETH transfers.",
    );
    Some(())
}

/// The input frame is dead after the call. The success test may observe
/// the return buffer at 0 and the full length, but no part of that frame.
fn return_test(expr: &Expr) -> bool {
    match expr {
        Expr::NumberLiteral(..) | Expr::HexNumberLiteral(..) => true,
        Expr::FunctionCall(f) => match (f.id.name.as_str(), f.arguments.as_slice()) {
            ("returndatasize", []) => true,
            ("mload", [a]) => number(a, 0),
            ("iszero", [a]) => return_test(a),
            ("and" | "or" | "eq" | "lt" | "gt", [a, b]) => return_test(a) && return_test(b),
            _ => false,
        },
        _ => false,
    }
}

pub(super) fn scratch(
    body: &[Stmt],
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> Option<bool> {
    let [Stmt::VariableDeclaration(_, ids, Some(init)), head, rest @ ..] = body else {
        return None;
    };
    let [id] = ids.as_slice() else { return None };
    let ptr = id.id.name.as_str();
    let [free] = args(init, "mload")? else {
        return None;
    };
    let (start, Expr::HexNumberLiteral(_, selector, _)) = store(head)? else {
        return None;
    };
    let hex = selector.strip_prefix("0x")?;
    if ctx.is_safe
        || !number(free, 64)
        || variable(start)? != ptr
        || ctx.variable_type(ptr).is_some()
        || hex.len() != 64
        || !hex[8..].bytes().all(|c| c == b'0')
    {
        return None;
    }
    let key = hex_decode(&hex[..8]).ok()?.try_into().ok()?;
    let method = literal_word_method(key, ctx)?;
    let (writes, rest) = rest.split_at_checked(method.inputs.len())?;
    let [Stmt::Assign(_, lhs, rhs), cleanup @ ..] = rest else {
        return None;
    };
    let [result] = lhs.as_slice() else {
        return None;
    };
    let slot = ctx.resolve_local(variable(result)?)?;
    if ctx.local_type(slot)? != &ValueType::Boolean {
        return None;
    }
    // Yul evaluates the right operand first. Consume the call once before
    // evaluating the left operand, which reads the newly written returndata.
    let (test, invoke) = match args(rhs, "and") {
        Some([test, invoke]) if return_test(test) => (Some(test), invoke),
        None => (None, rhs),
        _ => return None,
    };
    let [gas, receiver, amount, input, len, dest, cap] = args(invoke, "call")? else {
        return None;
    };
    let receiver = variable(receiver)?;
    if !args(gas, "gas")?.is_empty()
        || !number(amount, 0)
        || variable(input)? != ptr
        || !number(len, 4 + 32 * writes.len() as u64)
        || !number(dest, 0)
        || !number(cap, 32)
        || ctx.parameter_type(receiver)? != &ValueType::Address
    {
        return None;
    }
    let receiver = *ctx.param_index_map.get(receiver)?;
    let mut params = Vec::new();
    for (i, (write, ty)) in writes.iter().zip(&method.inputs).enumerate() {
        let (pos, expr) = store(write)?;
        if variable(offset(pos, 4 + 32 * i as u64)?)? != ptr {
            return None;
        }
        let arg = if ty == "address" {
            let name = word_call::masked_address(expr)?;
            if ctx.parameter_type(name)? != &ValueType::Address {
                return None;
            }
            name
        } else {
            let name = variable(expr)?;
            if ctx.parameter_type(name)? != &UINT {
                return None;
            }
            name
        };
        params.push(*ctx.param_index_map.get(arg)?);
    }
    for (i, stmt) in cleanup.iter().enumerate() {
        let (pos, zero) = store(stmt)?;
        let base = if i == 0 {
            pos
        } else {
            offset(pos, 32 * i as u64)?
        };
        if i > writes.len() || variable(base)? != ptr || !number(zero, 0) {
            return None;
        }
    }
    out.extend(params.iter().rev().copied().map(LoadParameter));
    out.extend([
        PushLiteral(LiteralValue::int(params.len())),
        Instruction::Pack,
    ]);
    let frame = forwarded::Frame {
        receiver: LoadParameter(receiver),
        capacity: 32,
        read_only: false,
        amount: None,
    };
    if forwarded::invoke(&frame, &method, state, ctx, out).is_none() {
        return Some(false);
    }
    if let Some(test) = test {
        if !lower_yul_expression(test, state, ctx, out) {
            return Some(false);
        }
        out.extend([
            BinaryOp(BinaryOperator::BitAnd),
            Convert {
                target: ConvertTarget::Boolean,
            },
        ]);
    }
    out.push(StoreLocal(slot));
    Some(true)
}
