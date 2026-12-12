//! Keep typed byte buffers separate from the flat Yul scratch space.
use super::arrays::{args, offset, variable};
use super::*;
use solang_parser::pt::{YulBlock, YulExpression as Expr, YulStatement as Stmt};

fn int(n: usize) -> Instruction {
    Instruction::PushLiteral(LiteralValue::Integer(n.into()))
}

/// A zero-length calldata slice has a direct NeoVM representation. Require
/// both writes to the same binding before replacing the whole block.
pub(super) fn empty_calldata(
    block: &YulBlock,
    ctx: &LoweringContext,
    out: &mut Vec<Instruction>,
) -> Option<()> {
    fn zero_write(stmt: &Stmt) -> Option<(&str, &str)> {
        let Stmt::Assign(_, targets, value) = stmt else {
            return None;
        };
        let [Expr::SuffixAccess(_, base, suffix)] = targets.as_slice() else {
            return None;
        };
        if !super::arrays::number(value, 0) {
            return None;
        }
        Some((variable(base)?, &suffix.name))
    }
    let [first, second] = block.statements.as_slice() else {
        return None;
    };
    let (name, a) = zero_write(first)?;
    let (other, b) = zero_write(second)?;
    if name != other || !matches!((a, b), ("offset", "length") | ("length", "offset")) {
        return None;
    }
    if !matches!(
        ctx.variable_type(name)?,
        ValueType::String | ValueType::ByteArray { fixed_len: None }
    ) {
        return None;
    }
    let store = if let Some(&index) = ctx.param_index_map.get(name) {
        Instruction::StoreParameter(index)
    } else {
        Instruction::StoreLocal(ctx.resolve_local(name)?)
    };
    out.push(Instruction::PushLiteral(
        LiteralValue::ByteArray(Vec::new()),
    ));
    out.push(store);
    Some(())
}

fn payload<'a>(
    expr: &'a Expr,
    state: &YulLoweringState,
    ctx: &LoweringContext,
) -> Option<(&'a Expr, Option<&'a Expr>)> {
    let (base, index) = if let Some(base) = offset(expr, 32) {
        (base, None)
    } else {
        let [head, index] = args(expr, "add")? else {
            return None;
        };
        (offset(head, 32)?, Some(index))
    };
    let name = variable(base)?;
    if state.yul_locals.contains_key(name) || ctx.storage_alias(name).is_some() {
        return None;
    }
    let ty = ctx
        .parameter_type(name)
        .or_else(|| ctx.local_type(ctx.resolve_local(name)?));
    matches!(
        ty,
        Some(ValueType::String | ValueType::ByteArray { fixed_len: None })
    )
    .then_some((base, index))
}

/// Copy up to a word from the byte payload without converting it through
/// a signed NeoVM integer. Leave the unused low bytes zero in the buffer.
pub(super) fn read_word(
    target: &str,
    expr: &Expr,
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> Option<bool> {
    if state.yul_locals.contains_key(target)
        || !matches!(
            ctx.variable_type(target),
            Some(ValueType::ByteArray {
                fixed_len: Some(32)
            })
        )
    {
        return None;
    }
    let [addr] = args(expr, "mload")? else {
        return None;
    };
    let (base, index) = payload(addr, state, ctx)?;
    let id = ctx.next_label();
    let src = ctx.allocate_local(format!("__word_src_{id}"), None);
    let pos = ctx.allocate_local(format!("__word_pos_{id}"), None);
    if !lower_yul_expression(base, state, ctx, out) {
        return Some(false);
    }
    out.push(Instruction::StoreLocal(src));
    if let Some(index) = index {
        if !lower_yul_expression(index, state, ctx, out) {
            return Some(false);
        }
    } else {
        out.push(int(0));
    }
    let copy = ctx.next_label();
    let done = ctx.next_label();
    out.extend([
        Instruction::StoreLocal(pos),
        int(32),
        Instruction::NewBuffer,
        Instruction::LoadLocal(pos),
        Instruction::LoadLocal(src),
        Instruction::GetSize,
        Instruction::BinaryOp(BinaryOperator::Lt),
        Instruction::JumpIf { target: done },
        Instruction::Dup,
        int(0),
        Instruction::LoadLocal(src),
        Instruction::LoadLocal(pos),
        Instruction::LoadLocal(src),
        Instruction::GetSize,
        Instruction::LoadLocal(pos),
        Instruction::BinaryOp(BinaryOperator::Sub),
        Instruction::Dup,
        int(32),
        Instruction::BinaryOp(BinaryOperator::Gt),
        Instruction::JumpIf { target: copy },
        Instruction::Drop(ValueType::Any),
        int(32),
        Instruction::Label(copy),
        Instruction::MemCpy,
        Instruction::Label(done),
        Instruction::Convert {
            target: ConvertTarget::ByteArray,
        },
    ]);
    Some(true)
}

/// Recognize a single cursor assignment. Save the object itself so that
/// rebinding the Solidity variable later cannot redirect a pending write.
pub(super) fn bind_cursor(
    block: &YulBlock,
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> Option<bool> {
    let [Stmt::Assign(_, targets, expr)] = block.statements.as_slice() else {
        return None;
    };
    let [target] = targets.as_slice() else {
        return None;
    };
    let slot = ctx.resolve_local(variable(target)?)?;
    if !matches!(ctx.local_type(slot), Some(ValueType::Integer { .. })) {
        return None;
    }
    let (base, index) = payload(expr, state, ctx)?;
    let buffer = if let Some(&saved) = ctx.yul_buffer_pointers.get(&slot) {
        saved
    } else {
        ctx.allocate_local(format!("__yul_buffer_{slot}"), None)
    };
    let mut code = Vec::new();
    if !lower_yul_expression(base, state, ctx, &mut code) {
        return Some(false);
    }
    code.push(Instruction::StoreLocal(buffer));
    if let Some(index) = index {
        if !lower_yul_expression(index, state, ctx, &mut code) {
            return Some(false);
        }
    } else {
        code.push(int(0));
    }
    code.push(Instruction::StoreLocal(slot));
    ctx.yul_buffer_pointers.insert(slot, buffer);
    out.extend(code);
    Some(true)
}

pub(super) fn store_byte(
    addr: &Expr,
    value: &Expr,
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> Option<bool> {
    if let Some((base, index)) = payload(addr, state, ctx) {
        if !lower_yul_expression(base, state, ctx, out) {
            return Some(false);
        }
        if let Some(index) = index {
            if !lower_yul_expression(index, state, ctx, out) {
                return Some(false);
            }
        } else {
            out.push(int(0));
        }
    } else {
        let name = variable(addr)?;
        if state.yul_locals.contains_key(name) {
            return None;
        }
        let slot = ctx.resolve_local(name)?;
        out.push(Instruction::LoadLocal(*ctx.yul_buffer_pointers.get(&slot)?));
        out.push(Instruction::LoadLocal(slot));
    }
    if !lower_yul_expression(value, state, ctx, out) {
        return Some(false);
    }
    out.extend([
        int(255),
        Instruction::BinaryOp(BinaryOperator::BitAnd),
        Instruction::ArraySet,
    ]);
    Some(true)
}

/// BYTE uses a big-endian word and returns zero past the end. Solidity
/// bytesN values are already left aligned ByteStrings, integers are not.
pub(super) fn byte(
    args: &[Expr],
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> bool {
    let [index, word] = args else { return false };
    let width = variable(word)
        .filter(|name| !state.yul_locals.contains_key(*name))
        .and_then(|name| ctx.variable_type(name))
        .and_then(|ty| match ty {
            ValueType::ByteArray { fixed_len } => fixed_len,
            _ => None,
        });
    if !lower_yul_expression(word, state, ctx, out) || !lower_yul_expression(index, state, ctx, out)
    {
        return false;
    }
    let zero = ctx.next_label();
    let end = ctx.next_label();
    out.extend([
        Instruction::Dup,
        int(0),
        Instruction::BinaryOp(BinaryOperator::Ge),
        Instruction::JumpIf { target: zero },
        Instruction::Dup,
        int(width.unwrap_or(32) as usize),
        Instruction::BinaryOp(BinaryOperator::Lt),
        Instruction::JumpIf { target: zero },
    ]);
    if width.is_some() {
        out.push(Instruction::ArrayGet);
    } else {
        out.extend([
            int(31),
            Instruction::Swap,
            Instruction::BinaryOp(BinaryOperator::Sub),
            int(8),
            Instruction::BinaryOp(BinaryOperator::Mul),
            Instruction::BinaryOp(BinaryOperator::Shr),
            int(255),
            Instruction::BinaryOp(BinaryOperator::BitAnd),
        ]);
    }
    out.extend([
        Instruction::Jump { target: end },
        Instruction::Label(zero),
        Instruction::Drop(ValueType::Any),
        Instruction::Drop(ValueType::Any),
        int(0),
        Instruction::Label(end),
    ]);
    true
}
