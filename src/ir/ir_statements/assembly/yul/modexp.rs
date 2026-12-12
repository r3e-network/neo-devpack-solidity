//! Recognize the fixed three-word EIP-198 call frame. Validate every
//! address, length and output before emitting any instructions.
use super::arrays::{args, number, offset, variable};
use super::*;
use solang_parser::pt::{YulBlock, YulExpression as Expr, YulStatement as Stmt};

fn assignment(stmt: &Stmt) -> Option<(&str, &Expr)> {
    let Stmt::Assign(_, targets, expr) = stmt else {
        return None;
    };
    let [target] = targets.as_slice() else {
        return None;
    };
    Some((variable(target)?, expr))
}

const WORD: ValueType = ValueType::Integer {
    signed: false,
    bits: 256,
};

pub(super) fn lower_words(
    block: &YulBlock,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> Option<()> {
    let [Stmt::VariableDeclaration(_, ids, Some(init)), stores @ .., call, read] =
        block.statements.as_slice()
    else {
        return None;
    };
    let [id] = ids.as_slice() else { return None };
    let ptr = id.id.name.as_str();
    let [free] = args(init, "mload")? else {
        return None;
    };
    if !number(free, 64) || stores.len() != 6 {
        return None;
    }
    let mut operands = Vec::with_capacity(3);
    for (i, stmt) in stores.iter().enumerate() {
        let Stmt::FunctionCall(write) = stmt else {
            return None;
        };
        let [dest, value] = write.arguments.as_slice() else {
            return None;
        };
        let base = if i == 0 {
            dest
        } else {
            offset(dest, i as u64 * 32)?
        };
        if write.id.name != "mstore" || variable(base)? != ptr {
            return None;
        }
        if i < 3 {
            if !number(value, 32) {
                return None;
            }
        } else {
            let name = variable(value)?;
            if name == ptr || ctx.parameter_type(name)? != &WORD {
                return None;
            }
            operands.push(*ctx.param_index_map.get(name)?);
        }
    }
    let [b, e, m] = operands[..] else { return None };
    let (success, invocation) = assignment(call)?;
    let (result, load) = assignment(read)?;
    let [gas, address, input, len, dest, size] = args(invocation, "staticcall")? else {
        return None;
    };
    let [location] = args(load, "mload")? else {
        return None;
    };
    if !args(gas, "gas")?.is_empty()
        || !number(address, 5)
        || variable(input)? != ptr
        || !number(len, 192)
        || !number(dest, 0)
        || !number(size, 32)
        || !number(location, 0)
        || ptr == success
        || ptr == result
    {
        return None;
    }
    let ok = ctx.resolve_local(success)?;
    let dst = ctx.resolve_local(result)?;
    if ctx.local_type(ok)? != &ValueType::Boolean || ctx.local_type(dst)? != &WORD {
        return None;
    }

    use BinaryOperator::{BitAnd, Ge, Ne, Shr};
    use Instruction::{
        BinaryOp, CallFunction, Convert, Jump, JumpIf, Label, LoadLocal, LoadParameter,
        NativeModPow, PushLiteral, StoreLocal,
    };
    let int = |v: i32| PushLiteral(LiteralValue::int(v));
    let mulmod = || CallFunction {
        name: MULMOD_HELPER.to_owned(),
        arg_count: 3,
    };
    let done = ctx.next_label();
    let wide = ctx.next_label();
    let start = ctx.next_label();
    let shift = ctx.next_label();
    let base = ctx.allocate_local(format!("#modexp_base_{start}"), Some(WORD));
    let power = ctx.allocate_local(format!("#modexp_power_{start}"), Some(WORD));

    // The EVM precompile returns a zero word for modulus zero. Callers
    // such as Math.tryModExp reject it before entering the assembly.
    out.extend([
        PushLiteral(LiteralValue::Boolean(true)),
        StoreLocal(ok),
        int(0),
        StoreLocal(dst),
        LoadParameter(m),
        JumpIf { target: done },
    ]);
    for arg in [m, b, e] {
        out.extend([
            LoadParameter(arg),
            int(0),
            BinaryOp(Ge),
            JumpIf { target: wide },
        ]);
    }
    out.extend([
        LoadParameter(b),
        LoadParameter(e),
        LoadParameter(m),
        NativeModPow,
        StoreLocal(dst),
        Jump { target: done },
    ]);

    // A high bit makes the word look negative on NeoVM. Keep all 256
    // bits by using unsigned square-and-multiply with logical shifts.
    out.extend([
        Label(wide),
        LoadParameter(b),
        StoreLocal(base),
        LoadParameter(e),
        StoreLocal(power),
        int(1),
        LoadParameter(m),
        // 1 % m is zero only for m == 1. Signed MOD would also give
        // zero for uint256.max, which NeoVM represents as -1.
        BinaryOp(Ne),
        Convert {
            target: ConvertTarget::Integer,
        },
        StoreLocal(dst),
        Label(start),
        LoadLocal(power),
        JumpIf { target: done },
        LoadLocal(power),
        int(1),
        BinaryOp(BitAnd),
        JumpIf { target: shift },
        LoadLocal(dst),
        LoadLocal(base),
        LoadParameter(m),
        mulmod(),
        StoreLocal(dst),
        Label(shift),
        LoadLocal(power),
        int(1),
        BinaryOp(Shr),
        PushLiteral(LiteralValue::int(
            (BigInt::one() << 255usize) - BigInt::one(),
        )),
        BinaryOp(BitAnd),
        StoreLocal(power),
        LoadLocal(power),
        JumpIf { target: done },
        LoadLocal(base),
        LoadLocal(base),
        LoadParameter(m),
        mulmod(),
        StoreLocal(base),
        Jump { target: start },
        Label(done),
    ]);
    Some(())
}

/// OpenZeppelin's variable length call uses the bytes object itself for
/// input and output. Check the pointer, both stores and every length source.
pub(super) fn lower_bytes(
    block: &YulBlock,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> Option<()> {
    let [Stmt::VariableDeclaration(_, ids, Some(init)), call, Stmt::FunctionCall(resize), Stmt::FunctionCall(free)] =
        block.statements.as_slice()
    else {
        return None;
    };
    let [id] = ids.as_slice() else { return None };
    let ptr = id.id.name.as_str();
    let name = variable(offset(init, 32)?)?;
    let (success, invocation) = assignment(call)?;
    let [gas, address, input, len, dest, size] = args(invocation, "staticcall")? else {
        return None;
    };
    let [location] = args(len, "mload")? else {
        return None;
    };
    let [obj, count] = resize.arguments.as_slice() else {
        return None;
    };
    let [head, end] = free.arguments.as_slice() else {
        return None;
    };
    let [start, width] = args(end, "add")? else {
        return None;
    };
    let length = variable(size)?;
    if !args(gas, "gas")?.is_empty()
        || !number(address, 5)
        || variable(input)? != ptr
        || variable(dest)? != ptr
        || variable(location)? != name
        || resize.id.name != "mstore"
        || variable(obj)? != name
        || variable(count)? != length
        || free.id.name != "mstore"
        || !number(head, 64)
        || variable(start)? != ptr
        || variable(width)? != length
        || [success, name, length].contains(&ptr)
    {
        return None;
    }
    let ok = ctx.resolve_local(success)?;
    let buffer = ctx.resolve_local(name)?;
    let bytes = ctx.resolve_local(length)?;
    if ctx.local_type(ok)? != &ValueType::Boolean
        || ctx.local_type(bytes)? != &WORD
        || !matches!(
            ctx.local_type(buffer)?,
            ValueType::ByteArray { fixed_len: None }
        )
    {
        return None;
    }

    use Instruction::{ArrayGet, CallFunction, Dup, LoadLocal, PushLiteral, StoreLocal};
    let int = |v: i32| PushLiteral(LiteralValue::int(v));
    let result = ctx.allocate_local("#modexp_data".into(), None);
    out.extend([
        LoadLocal(buffer),
        CallFunction {
            name: MODEXP.to_owned(),
            arg_count: 1,
        },
        Dup,
        int(0),
        ArrayGet,
        StoreLocal(ok),
        int(1),
        ArrayGet,
        StoreLocal(result),
    ]);
    buffers::replace_prefix(buffer, result, bytes, ctx, out);
    Some(())
}
