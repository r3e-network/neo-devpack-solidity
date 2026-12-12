//! EIP-7951. An invalid input is a successful call with empty return data.
use super::*;
use arrays::{args, number};
use solang_parser::pt::YulExpression;
use Instruction::{
    BinaryOp, GetSize, Jump, JumpIf, Label, LoadLocal, LoadReturnData, StoreLocal, StoreReturnData,
};

fn int(value: usize) -> Instruction {
    Instruction::PushLiteral(LiteralValue::int(value))
}

pub(super) fn lower(
    input: &[YulExpression],
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> Option<()> {
    let [gas, address, src, size, dest, capacity] = input else {
        return None;
    };
    if !number(address, 256) || !matches!(args(gas, "gas"), Some([])) {
        return None;
    }
    state.p256 = true;
    let mem = state.ensure_memory(ctx);
    let id = ctx.next_label();
    let mut slots = [0; 4];
    for (i, expr) in [capacity, dest, size, src].into_iter().enumerate() {
        if !lower_yul_expression(expr, state, ctx, out) {
            return None;
        }
        slots[i] = ctx.allocate_local(format!("__p256_arg_{id}_{i}"), None);
        out.push(StoreLocal(slots[i]));
    }
    let [capacity, dest, size, src] = slots;
    let invalid = ctx.next_label();
    let result = ctx.next_label();
    let copy = ctx.next_label();
    let done = ctx.next_label();
    out.extend([
        LoadLocal(size),
        int(160),
        BinaryOp(BinaryOperator::Eq),
        JumpIf { target: invalid },
        LoadLocal(mem),
        LoadLocal(src),
        int(160),
        Instruction::Substr,
        Instruction::CallFunction {
            name: crate::ir::P256_VERIFY.into(),
            arg_count: 1,
        },
        Jump { target: result },
        Label(invalid),
        Instruction::PushLiteral(LiteralValue::ByteArray(Vec::new())),
        Label(result),
        StoreReturnData,
        LoadReturnData,
        GetSize,
        JumpIf { target: done },
        LoadLocal(capacity),
        JumpIf { target: done },
        LoadLocal(mem),
        LoadLocal(dest),
        LoadReturnData,
        int(0),
        LoadLocal(capacity),
        Instruction::Dup,
        int(32),
    ]);
    emit_u256_unsigned_compare(out, BinaryOperator::Gt);
    out.extend([
        JumpIf { target: copy },
        Instruction::Drop(ValueType::Any),
        int(32),
        Label(copy),
        Instruction::MemCpy,
        Label(done),
        int(1),
    ]);
    Some(())
}
