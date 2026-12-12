//! Typed Yul staticcalls. Keep the actual return length separate from
//! the maximum number of bytes the caller requested in scratch memory.
use super::arrays::{args, number, offset, store, variable};
use super::*;
use solang_parser::pt::{YulExpression as Expr, YulStatement as Stmt};
use Instruction::{
    BinaryOp, CallBuiltin, EndTry, GetSize, Jump, JumpIf, Label, LoadLocal, LoadParameter,
    PushLiteral, StoreLocal,
};

fn int(n: usize) -> Instruction {
    PushLiteral(LiteralValue::int(n))
}

fn target(gas: &Expr, address: &Expr, ctx: &LoweringContext) -> Option<usize> {
    if !(number(gas, 30000) || args(gas, "gas").is_some_and(<[_]>::is_empty)) {
        return None;
    }
    let id = variable(address)?;
    if ctx.parameter_type(id)? != &ValueType::Address {
        return None;
    }
    ctx.param_index_map.get(id).copied()
}

/// Recognize the selector + one bytes4 word written into scratch space
/// before a call (ERC165Checker). Keep both stores for any later reads.
pub(super) fn prefix<'a>(
    body: &'a [Stmt],
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> Option<&'a [Stmt]> {
    let [first, second, Stmt::Assign(_, lhs, invocation), rest @ ..] = body else {
        return None;
    };
    let [ok] = lhs.as_slice() else { return None };
    let ok = ctx.resolve_local(variable(ok)?)?;
    let [gas, address, input, len, dest, size] = args(invocation, "staticcall")? else {
        return None;
    };
    let addr = target(gas, address, ctx)?;
    let (loc, sel) = store(first)?;
    let (pos, arg) = store(second)?;
    if !number(loc, 0)
        || !number(pos, 4)
        || !number(input, 0)
        || !number(len, 36)
        || !number(dest, 0)
        || !number(size, 32)
        || ctx.local_type(ok)? != &ValueType::Boolean
    {
        return None;
    }
    let sel = ctx.resolve_local(variable(sel)?)?;
    let name = variable(arg)?;
    let fixed = ValueType::ByteArray { fixed_len: Some(4) };
    if ctx.local_type(sel)? != &fixed || ctx.parameter_type(name)? != &fixed {
        return None;
    }
    let arg = *ctx.param_index_map.get(name)?;
    let [.., PushLiteral(LiteralValue::ByteArray(bytes)), StoreLocal(id)] = out.as_slice() else {
        return None;
    };
    if *id != sel {
        return None;
    }
    let method = super::selector_call::method_name(
        sel,
        bytes.as_slice().try_into().ok()?,
        &["bytes4"],
        crate::type_system::NeoType::Boolean,
        ctx,
    )?;
    let mut code = Vec::new();
    if !lower_yul_statement(first, state, ctx, &mut code)
        || !lower_yul_statement(second, state, ctx, &mut code)
    {
        return None;
    }
    code.extend([LoadParameter(arg), int(1), Instruction::Pack]);
    emit(addr, method, ValueType::Boolean, 32, state, ctx, &mut code)?;
    code.push(StoreLocal(ok));
    out.extend(code);
    Some(rest)
}

/// A tracked ABI payload local stores a serialized Neo argument array.
/// Only accept the entire object, starting immediately past its length.
pub(super) fn encoded(
    arguments: &[Expr],
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> Option<()> {
    let [gas, address, input, len, dest, size] = arguments else {
        return None;
    };
    let addr = target(gas, address, ctx)?;
    let data = variable(offset(input, 32)?)?;
    let [obj] = args(len, "mload")? else {
        return None;
    };
    if variable(obj)? != data
        || !number(dest, 0)
        || state.yul_locals.contains_key(data)
        || state.yul_locals.contains_key(variable(address)?)
    {
        return None;
    }
    let capacity = [0, 32, 64].into_iter().find(|n| number(size, *n))? as usize;
    let slot = ctx.resolve_local(data)?;
    let (slot, name, output) = ctx.call_data_locals.get(&slot)?.clone();
    let ty = output?;
    if !matches!(
        ty,
        ValueType::Integer { .. }
            | ValueType::Boolean
            | ValueType::Address
            | ValueType::ByteArray { fixed_len: Some(_) }
    ) {
        return None;
    }
    out.extend([
        LoadLocal(slot),
        CallBuiltin {
            builtin: BuiltinCall::NativeCall {
                contract: NativeContract::StdLib,
                method: "deserialize".into(),
            },
            arg_count: 1,
        },
    ]);
    emit(addr, name.into_bytes(), ty, capacity, state, ctx, out)
}

/// The argument array is on the stack. Leave the success flag as the
/// expression result. Neo ReadOnly flags do not emulate an EVM gas stipend.
fn emit(
    addr: usize,
    method: Vec<u8>,
    ty: ValueType,
    capacity: usize,
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> Option<()> {
    let caught = ctx.next_label();
    let end = ctx.next_label();
    let ok = ctx.allocate_local(format!("#static_ok_{end}"), None);
    out.extend([
        Instruction::Try {
            catch_target: caught,
        },
        int(5),
        PushLiteral(LiteralValue::String(method)),
        LoadParameter(addr),
        CallBuiltin {
            builtin: BuiltinCall::Syscall("System.Contract.Call".into()),
            arg_count: 4,
        },
    ]);
    if ty == ValueType::Boolean {
        // Some implementations extend a boolean interface with a second
        // word. Solidity external tuple methods already return ABI bytes.
        let scalar = ctx.next_label();
        let ready = ctx.next_label();
        out.extend([
            Instruction::Dup,
            Instruction::IsType {
                target: ConvertTarget::ByteArray,
            },
            JumpIf { target: scalar },
            Instruction::Dup,
            GetSize,
            int(32),
            BinaryOp(BinaryOperator::Ge),
            JumpIf { target: scalar },
            Jump { target: ready },
            Label(scalar),
        ]);
        emit_abi_encode_single_stack_value_for_type(&ty, ctx, out)?;
        out.push(Label(ready));
    } else {
        emit_abi_encode_single_stack_value_for_type(&ty, ctx, out)?;
    }
    finish(caught, end, ok, capacity, state, ctx, out);
    Some(())
}

/// Complete a typed CALL or STATICCALL with the encoded return bytes on
/// the stack. Retain the complete response even when the caller requested
/// only a prefix in scratch memory.
pub(super) fn finish(
    caught: usize,
    end: usize,
    ok: usize,
    capacity: usize,
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) {
    let non_null = ctx.next_label();
    out.extend([
        Instruction::StoreReturnData,
        PushLiteral(LiteralValue::Boolean(true)),
        StoreLocal(ok),
        EndTry { target: end },
        Label(caught),
        // A bare revert can throw Null. Its EVM return buffer is empty.
        Instruction::Dup,
        PushLiteral(LiteralValue::Null),
        BinaryOp(BinaryOperator::Eq),
        JumpIf { target: non_null },
        Instruction::Drop(ValueType::Any),
        PushLiteral(LiteralValue::ByteArray(Vec::new())),
        Label(non_null),
        Instruction::Convert {
            target: ConvertTarget::ByteArray,
        },
        Instruction::StoreReturnData,
        PushLiteral(LiteralValue::Boolean(false)),
        StoreLocal(ok),
        EndTry { target: end },
        Label(end),
    ]);
    if capacity > 0 {
        let copy = ctx.next_label();
        out.extend([
            LoadLocal(state.ensure_memory(ctx)),
            int(0),
            Instruction::LoadReturnData,
            int(0),
            Instruction::LoadReturnData,
            GetSize,
            Instruction::Dup,
            int(capacity),
            BinaryOp(BinaryOperator::Gt),
            JumpIf { target: copy },
            Instruction::Drop(ValueType::Any),
            int(capacity),
            Label(copy),
            Instruction::MemCpy,
        ]);
    }
    out.push(LoadLocal(ok));
}
