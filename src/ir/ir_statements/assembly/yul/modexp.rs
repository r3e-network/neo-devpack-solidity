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

    use Instruction::{CallFunction, Dup, LoadParameter, PushLiteral, StoreLocal};
    out.extend([
        PushLiteral(LiteralValue::Boolean(true)),
        StoreLocal(ok),
        LoadParameter(b),
        LoadParameter(e),
        LoadParameter(m),
        CallFunction {
            name: WORD_MODEXP.into(),
            arg_count: 3,
        },
        Dup,
        StoreLocal(dst),
    ]);
    encode_uint256(ctx, out)?;
    out.push(Instruction::StoreReturnData);
    Some(())
}

// NeoVM represents unsigned words with bit 255 set as negative integers.
// Sign-extend the minimal signed encoding to recover all 32 bytes.
fn encode_uint256(ctx: &mut LoweringContext, out: &mut Vec<Instruction>) -> Option<()> {
    emit_abi_encode_single_stack_value_for_type(
        &ValueType::Integer {
            signed: true,
            bits: 256,
        },
        ctx,
        out,
    )
}

/// Match address 5 reading six words and writing one word. The header is
/// supplied at runtime. A short response overwrites only its actual prefix.
pub(super) fn lower_arrays(
    block: &YulBlock,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> Option<()> {
    let [stmt] = block.statements.as_slice() else {
        return None;
    };
    let (name, invocation) = assignment(stmt)?;
    let [gas, address, src, size, dst, cap] = args(invocation, "staticcall")? else {
        return None;
    };
    if !(matches!(args(gas, "gas"), Some([]))
        || matches!(args(gas, "not"), Some([n]) if number(n, 0)))
        || !number(address, 5)
        || !number(size, 192)
        || !number(cap, 32)
    {
        return None;
    }
    let array = |expr: &Expr, count| {
        let slot = ctx.resolve_local(variable(expr)?)?;
        let ValueType::Array(elem) = ctx.local_type(slot)? else {
            return None;
        };
        (elem.as_ref() == &WORD && ctx.fixed_memory_lengths.get(&slot) == Some(&count))
            .then_some(slot)
    };
    let input = array(src, 6)?;
    let output = array(dst, 1)?;
    let ok = ctx.resolve_local(name)?;
    let boolean = ctx.local_type(ok)? == &ValueType::Boolean;
    if !boolean && ctx.local_type(ok)? != &WORD {
        return None;
    }

    use BinaryOperator::{Add, Lt, Mul};
    use Instruction::{
        ArrayGet, ArraySet, BinaryOp as op, CallFunction, Convert, Dup, GetSize, Jump, JumpIf,
        Label, LoadLocal as load, LoadReturnData, MemCpy, NewBuffer, PushLiteral,
        StoreLocal as save, StoreReturnData,
    };
    let int = |n: usize| PushLiteral(LiteralValue::int(n));
    let start = ctx.next_label();
    let ready = ctx.next_label();
    let write = ctx.next_label();
    let frame = ctx.allocate_local(format!("#modexp_frame_{start}"), None);
    let i = ctx.allocate_local(format!("#modexp_index_{start}"), None);
    // The common case is a whole word for each operand. Skip the
    // encode/decode round trip, but keep the return buffer observable.
    let raw = ctx.next_label();
    let done = ctx.next_label();
    for n in 0..3 {
        out.extend([
            load(input),
            int(n),
            ArrayGet,
            int(32),
            op(BinaryOperator::Eq),
            JumpIf { target: raw },
        ]);
    }
    out.extend([load(output), int(0)]);
    for n in 3..6 {
        out.extend([load(input), int(n), ArrayGet]);
    }
    out.extend([
        CallFunction {
            name: WORD_MODEXP.into(),
            arg_count: 3,
        },
        Dup,
        save(frame),
        ArraySet,
        load(frame),
    ]);
    encode_uint256(ctx, out)?;
    out.extend([
        StoreReturnData,
        if boolean {
            PushLiteral(LiteralValue::Boolean(true))
        } else {
            int(1)
        },
        save(ok),
        Jump { target: done },
        Label(raw),
        int(192),
        NewBuffer,
        save(frame),
        int(0),
        save(i),
        Label(start),
        load(i),
        int(6),
        op(Lt),
        JumpIf { target: ready },
        load(frame),
        load(i),
        int(32),
        op(Mul),
        load(input),
        load(i),
        ArrayGet,
    ]);
    encode_uint256(ctx, out)?;
    out.extend([
        int(0),
        int(32),
        MemCpy,
        load(i),
        int(1),
        op(Add),
        save(i),
        Jump { target: start },
        Label(ready),
        load(frame),
        CallFunction {
            name: MODEXP.into(),
            arg_count: 1,
        },
        Dup,
        int(0),
        ArrayGet,
        Convert {
            target: if boolean {
                ConvertTarget::Boolean
            } else {
                ConvertTarget::Integer
            },
        },
        save(ok),
        int(1),
        ArrayGet,
        StoreReturnData,
        load(output),
        int(0),
        ArrayGet,
    ]);
    encode_uint256(ctx, out)?;
    out.extend([
        Convert {
            target: ConvertTarget::Buffer,
        },
        save(frame),
        int(32),
        save(i),
        LoadReturnData,
        GetSize,
        int(32),
        op(Lt),
        JumpIf { target: write },
        LoadReturnData,
        GetSize,
        save(i),
        Label(write),
        load(frame),
        int(0),
        LoadReturnData,
        int(0),
        load(i),
        MemCpy,
        load(output),
        int(0),
        load(frame),
        Dup,
        Instruction::ReverseItems,
        Convert {
            target: ConvertTarget::Integer,
        },
        ArraySet,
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
