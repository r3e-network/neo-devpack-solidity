//! Translate word-addressed memory operations on Solidity arrays to VM items.
//! Never interpret an untyped buffer address as an array reference.
use super::*;
use solang_parser::pt::{YulBlock, YulExpression as Expr, YulStatement as Stmt};

// Allocate a disjoint range per array, far above the scratch buffer.
// High bits select the reference, low bits are a byte offset in its
// payload. No array contents are copied, even across internal calls.
const STRIDE: u64 = 1 << 32;

/// Solidity can reinterpret an array of words by assigning its memory
/// pointer. NeoVM represents bytes32 and uint256 differently, so convert
/// each element of the returned snapshot without modifying the source.
pub(super) fn retype_words(
    block: &YulBlock,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> Option<()> {
    let [Stmt::Assign(_, lhs, source)] = block.statements.as_slice() else {
        return None;
    };
    let [dest] = lhs.as_slice() else { return None };
    let target = ctx.resolve_local(variable(dest)?)?;
    let src = ctx.resolve_local(variable(source)?)?;
    let ValueType::Array(from) = ctx.local_type(src)? else {
        return None;
    };
    let ValueType::Array(to) = ctx.local_type(target)? else {
        return None;
    };
    if !matches!(
        from.as_ref(),
        ValueType::ByteArray {
            fixed_len: Some(32)
        }
    ) || !matches!(
        to.as_ref(),
        ValueType::Integer {
            signed: false,
            bits: 256
        }
    ) {
        return None;
    }
    out.extend([
        Instruction::LoadLocal(src),
        Instruction::GetSize,
        Instruction::NewArray {
            element_type: (**to).clone(),
        },
        Instruction::StoreLocal(target),
    ]);
    let start = ctx.next_label();
    let end = ctx.next_label();
    let idx = ctx.allocate_local(format!("__word_index_{start}"), None);
    out.extend([
        int(0),
        Instruction::StoreLocal(idx),
        Instruction::Label(start),
        Instruction::LoadLocal(idx),
        Instruction::LoadLocal(src),
        Instruction::GetSize,
        Instruction::BinaryOp(BinaryOperator::Lt),
        Instruction::JumpIf { target: end },
        Instruction::LoadLocal(target),
        Instruction::LoadLocal(idx),
        Instruction::LoadLocal(src),
        Instruction::LoadLocal(idx),
        Instruction::ArrayGet,
        Instruction::Convert {
            target: ConvertTarget::ByteArray,
        },
    ]);
    crate::ir::materialize_byte_array_buffer(ctx, out, true);
    out.extend([
        Instruction::Convert {
            target: ConvertTarget::Integer,
        },
        Instruction::ArraySet,
        Instruction::LoadLocal(idx),
        int(1),
        Instruction::BinaryOp(BinaryOperator::Add),
        Instruction::StoreLocal(idx),
        Instruction::Jump { target: start },
        Instruction::Label(end),
    ]);
    Some(())
}

fn int(n: u64) -> Instruction {
    Instruction::PushLiteral(LiteralValue::Integer(n.into()))
}

/// The first word of a dynamic memory array is its length. Fixed arrays,
/// calldata views, storage aliases and Yul scratch pointers have no such header.
pub(super) fn header(
    addr: &Expr,
    state: &YulLoweringState,
    ctx: &LoweringContext,
) -> Option<Instruction> {
    let name = variable(addr)?;
    if state.yul_locals.contains_key(name) || ctx.storage_alias(name).is_some() {
        return None;
    }
    if let Some(&i) = ctx.param_index_map.get(name) {
        return ctx
            .dynamic_memory_params
            .contains(&i)
            .then_some(Instruction::LoadParameter(i));
    }
    let i = ctx.resolve_local(name)?;
    (matches!(ctx.local_type(i), Some(ValueType::Array(_)))
        && !ctx.fixed_memory_lengths.contains_key(&i))
    .then_some(Instruction::LoadLocal(i))
}

/// Solidity libraries trim preallocated results with mstore(array, used).
/// Mutate the shared VM array so aliases observe the same length. A length
/// beyond the currently allocated elements has no equivalent VM storage.
pub(super) fn trim(
    array: Instruction,
    value: &Expr,
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> bool {
    use Instruction::{
        Abort, ArrayPop, BinaryOp, GetSize, Jump, JumpIf, Label, LoadLocal, StoreLocal,
    };
    if !lower_yul_expression(value, state, ctx, out) {
        return false;
    }
    let head = ctx.next_label();
    let end = ctx.next_label();
    let valid = ctx.next_label();
    let size = ctx.allocate_local(format!("#array_length:{head}"), None);
    out.extend([
        StoreLocal(size),
        LoadLocal(size),
        int(0),
        BinaryOp(BinaryOperator::Lt),
        LoadLocal(size),
        array.clone(),
        GetSize,
        BinaryOp(BinaryOperator::Gt),
        BinaryOp(BinaryOperator::BitOr),
        JumpIf { target: valid },
        Abort,
        Label(valid),
        Label(head),
        array.clone(),
        GetSize,
        LoadLocal(size),
        BinaryOp(BinaryOperator::Gt),
        JumpIf { target: end },
        array,
        ArrayPop,
        Jump { target: head },
        Label(end),
    ]);
    true
}

/// add(array, 32) points at element zero. Reuse an existing handle for
/// aliases of the same array, so independently computed end - begin works.
pub(super) fn begin(
    expr: &Expr,
    state: &YulLoweringState,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> Option<()> {
    let name = variable(offset(expr, 32)?)?;
    if state.yul_locals.contains_key(name) || ctx.storage_alias(name).is_some() {
        return None;
    }
    let load = if let Some(&i) = ctx.param_index_map.get(name) {
        if !matches!(ctx.parameter_type(name), Some(ValueType::Array(_))) {
            return None;
        }
        Instruction::LoadParameter(i)
    } else {
        let i = ctx.resolve_local(name)?;
        if !matches!(ctx.local_type(i), Some(ValueType::Array(_))) {
            return None;
        }
        Instruction::LoadLocal(i)
    };
    let search = ctx.next_label();
    let register = ctx.next_label();
    let found = ctx.next_label();
    let id = ctx.allocate_local(format!("__array_id_{search}"), None);
    out.extend([
        int(1),
        Instruction::StoreLocal(id),
        Instruction::Label(search),
        Instruction::LoadLocal(id),
        Instruction::LoadYulArrays,
        Instruction::GetSize,
        Instruction::BinaryOp(BinaryOperator::Le),
        Instruction::JumpIf { target: register },
        Instruction::LoadYulArrays,
        Instruction::LoadLocal(id),
        Instruction::ArrayGet,
        load.clone(),
        Instruction::BinaryOp(BinaryOperator::Ne),
        Instruction::JumpIf { target: found },
        Instruction::LoadLocal(id),
        int(1),
        Instruction::BinaryOp(BinaryOperator::Add),
        Instruction::StoreLocal(id),
        Instruction::Jump { target: search },
        Instruction::Label(register),
        Instruction::LoadYulArrays,
        Instruction::LoadLocal(id),
        load,
        Instruction::ArraySet,
        Instruction::Label(found),
        Instruction::LoadLocal(id),
        int(STRIDE),
        Instruction::BinaryOp(BinaryOperator::Mul),
    ]);
    Some(())
}

/// A helper may receive an array cursor or a normal scratch address.
/// Generate both branches for integer parameters, retaining scratch
/// semantics for low addresses. Never round a misaligned pointer down.
pub(super) fn indirect(
    addr: &Expr,
    value: Option<&Expr>,
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> Option<bool> {
    let name = variable(addr)?;
    if state.yul_locals.contains_key(name)
        || !matches!(
            ctx.parameter_type(name),
            Some(ValueType::Integer {
                signed: false,
                bits: 256
            })
        )
    {
        return None;
    }
    let arg = *ctx.param_index_map.get(name)?;
    let scratch = ctx.next_label();
    let aligned = ctx.next_label();
    let end = ctx.next_label();
    out.extend([
        Instruction::LoadParameter(arg),
        int(STRIDE),
        Instruction::BinaryOp(BinaryOperator::Ge),
        Instruction::JumpIf { target: scratch },
        Instruction::LoadParameter(arg),
        int(32),
        Instruction::BinaryOp(BinaryOperator::Mod),
        Instruction::JumpIf { target: aligned },
        Instruction::Abort,
        Instruction::Label(aligned),
        Instruction::LoadYulArrays,
        Instruction::LoadParameter(arg),
        int(STRIDE),
        Instruction::BinaryOp(BinaryOperator::Div),
        Instruction::ArrayGet,
        Instruction::LoadParameter(arg),
        int(STRIDE),
        Instruction::BinaryOp(BinaryOperator::Mod),
        int(32),
        Instruction::BinaryOp(BinaryOperator::Div),
    ]);
    if let Some(v) = value {
        if !lower_yul_expression(v, state, ctx, out) {
            return Some(false);
        }
        out.push(Instruction::ArraySet);
    } else {
        out.push(Instruction::ArrayGet);
    }
    out.extend([
        Instruction::Jump { target: end },
        Instruction::Label(scratch),
    ]);
    let ok = match value {
        Some(v) => lower_yul_mstore(addr, v, state, ctx, out),
        None => lower_yul_mload(addr, state, ctx, out),
    };
    out.push(Instruction::Label(end));
    Some(ok)
}

fn literal_offset(expr: &Expr) -> Option<usize> {
    match expr {
        Expr::NumberLiteral(_, digits, exp, _) if exp.is_empty() => digits.parse().ok(),
        Expr::HexNumberLiteral(_, digits, _) => {
            usize::from_str_radix(digits.trim_start_matches("0x"), 16).ok()
        }
        _ => None,
    }
}

/// Memory and calldata structs are Neo arrays. Constant word offsets are
/// field indices for a flat ABI head. Never expose a dynamic offset as
/// the field value or guess the stride of a nested aggregate.
pub(super) fn struct_word(
    address: &Expr,
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> Option<bool> {
    let (base, offset) = match args(address, "add") {
        Some([base, n]) if variable(base).is_some() => (base, literal_offset(n)),
        Some([n, base]) => (base, literal_offset(n)),
        _ => (address, Some(0)),
    };
    let name = variable(base)?;
    if state.yul_locals.contains_key(name) || ctx.storage_alias(name).is_some() {
        return None;
    }
    let ValueType::Struct { fields, .. } = ctx.variable_type(name)? else {
        return None;
    };
    let Some(offset) = offset else {
        return Some(false);
    };
    let index = offset / 32;
    if offset % 32 != 0
        || index >= fields.len()
        || fields[..index]
            .iter()
            .any(|f| matches!(f.ty, ValueType::Array(_) | ValueType::Struct { .. }))
        || !matches!(
            fields[index].ty,
            ValueType::Boolean
                | ValueType::Integer { .. }
                | ValueType::ByteArray {
                    fixed_len: Some(1..=32)
                }
        )
    {
        return Some(false);
    }
    if !lower_yul_expression(base, state, ctx, out) {
        return Some(false);
    }
    out.extend([int(index as u64), Instruction::ArrayGet]);
    if matches!(fields[index].ty, ValueType::ByteArray { .. }) {
        // ABI bytesN occupies the high N bytes. Pad before reversing to
        // NeoVM integer order and never reverse the original field in place.
        coerce_to_fixed_bytes(32, true, ctx, out);
    }
    out.push(Instruction::Convert {
        target: ConvertTarget::Integer,
    });
    Some(true)
}

pub(super) fn input_index(expr: &Expr, count: usize) -> Option<usize> {
    let address = literal_offset(expr)?;
    let offset = address.checked_sub(128)?;
    (offset % 32 == 0 && offset / 32 < count).then_some(offset / 32)
}

pub(super) fn number(expr: &Expr, expected: u64) -> bool {
    match expr {
        Expr::NumberLiteral(_, value, exp, _) if exp.is_empty() => value.parse() == Ok(expected),
        Expr::HexNumberLiteral(_, value, _) => {
            u64::from_str_radix(value.trim_start_matches("0x"), 16) == Ok(expected)
        }
        _ => false,
    }
}

pub(super) fn args<'a>(expr: &'a Expr, name: &str) -> Option<&'a [Expr]> {
    let Expr::FunctionCall(call) = expr else {
        return None;
    };
    (call.id.name == name).then_some(&call.arguments)
}

pub(super) fn offset(expr: &Expr, bytes: u64) -> Option<&Expr> {
    let [base, n] = args(expr, "add")? else {
        return None;
    };
    number(n, bytes).then_some(base)
}

pub(super) fn variable(expr: &Expr) -> Option<&str> {
    let Expr::Variable(id) = expr else {
        return None;
    };
    Some(&id.name)
}

/// mload(add(add(arr, 32), mul(index, 32))) skips the length word.
pub(super) fn array_index<'a>(
    address: &'a Expr,
    state: &YulLoweringState,
    ctx: &LoweringContext,
) -> Option<(&'a Expr, &'a Expr)> {
    let [head, stride] = args(address, "add")? else {
        return None;
    };
    let array = offset(head, 32)?;
    let name = variable(array)?;
    if state.yul_locals.contains_key(name)
        || !matches!(ctx.variable_type(name), Some(ValueType::Array(_)))
    {
        return None;
    }
    let [index, width] = args(stride, "mul")? else {
        return None;
    };
    number(width, 32).then_some((array, index))
}

pub(super) fn store(stmt: &Stmt) -> Option<(&Expr, &Expr)> {
    let Stmt::FunctionCall(call) = stmt else {
        return None;
    };
    let [addr, value] = call.arguments.as_slice() else {
        return None;
    };
    (call.id.name == "mstore").then_some((addr, value))
}

/// Accept only a complete sequence of adjacent one-word array allocations
/// starting at mload(64) and ending with the corresponding pointer update.
/// A partial match leaves the original block to the regular Yul lowerer.
pub(super) fn singleton_allocations(
    block: &YulBlock,
    ctx: &LoweringContext,
) -> Option<Vec<Instruction>> {
    let (last, rest) = block.statements.split_last()?;
    let (free, next) = store(last)?;
    if !number(free, 64) || rest.is_empty() || rest.len() % 3 != 0 {
        return None;
    }
    let mut output = Vec::new();
    let mut previous = None;
    for group in rest.as_chunks::<3>().0 {
        let Stmt::Assign(_, targets, start) = &group[0] else {
            return None;
        };
        let [target] = targets.as_slice() else {
            return None;
        };
        let name = variable(target)?;
        let slot = ctx.resolve_local(name)?;
        let ValueType::Array(element) = ctx.local_type(slot)? else {
            return None;
        };
        if let Some(prev) = previous {
            if variable(offset(start, 64)?)? != prev {
                return None;
            }
        } else {
            let [ptr] = args(start, "mload")? else {
                return None;
            };
            if !number(ptr, 64) {
                return None;
            }
        }
        let (base, length) = store(&group[1])?;
        let (addr, value) = store(&group[2])?;
        if variable(base)? != name || !number(length, 1) || variable(offset(addr, 32)?)? != name {
            return None;
        }
        let value_name = variable(value)?;
        if ctx.variable_type(value_name).as_ref() != Some(element.as_ref()) {
            return None;
        }
        let load = if let Some(index) = ctx.param_index_map.get(value_name) {
            Instruction::LoadParameter(*index)
        } else {
            Instruction::LoadLocal(ctx.resolve_local(value_name)?)
        };
        output.extend([
            Instruction::PushLiteral(LiteralValue::Integer(BigInt::one())),
            Instruction::NewArray {
                element_type: element.as_ref().clone(),
            },
            Instruction::Dup,
            Instruction::PushLiteral(LiteralValue::Integer(BigInt::zero())),
            load,
            Instruction::ArraySet,
            Instruction::StoreLocal(slot),
        ]);
        previous = Some(name);
    }
    (variable(offset(next, 64)?) == previous).then_some(output)
}
