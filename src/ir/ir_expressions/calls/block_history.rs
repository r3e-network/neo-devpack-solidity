//! Solidity BLOCKHASH and EIP-2935 lookups over the Neo Ledger.
use super::*;
use Instruction::{
    ArrayGet, BinaryOp, CallBuiltin, Convert, Drop, Dup, GetSize, Jump, JumpIf, Label, LoadLocal,
    LoadRuntimeValue, Pack, PushLiteral, StoreLocal, StoreReturnData, Substr,
};

fn int(n: usize) -> Instruction {
    PushLiteral(LiteralValue::int(n))
}

/// Consume one unsigned word. Reject out-of-range heights before the
/// native call. Ledger.getBlock treats a 32-byte operand as a hash and
/// attempts to narrow shorter integers to uint32. Only a past height can
/// reach it. Checking the bounds separately avoids signed overflow.
fn lookup(window: usize, invalid: usize, ctx: &mut LoweringContext, out: &mut Vec<Instruction>) {
    let height = ctx.allocate_local(format!("__hash_height_{invalid}"), None);
    let index = ctx.allocate_local(format!("__hash_index_{invalid}"), None);
    let found = ctx.next_label();
    let end = ctx.next_label();
    out.extend([
        Convert {
            target: ConvertTarget::Integer,
        },
        StoreLocal(index),
        LoadLocal(index),
        int(0),
        BinaryOp(BinaryOperator::Ge),
        JumpIf { target: invalid },
        LoadRuntimeValue(RuntimeValue::BlockNumber),
        StoreLocal(height),
        LoadLocal(index),
        LoadLocal(height),
        BinaryOp(BinaryOperator::Lt),
        JumpIf { target: invalid },
        LoadLocal(height),
        LoadLocal(index),
        BinaryOp(BinaryOperator::Sub),
        int(window),
        BinaryOp(BinaryOperator::Le),
        JumpIf { target: invalid },
        LoadLocal(index),
        CallBuiltin {
            builtin: BuiltinCall::NativeCall {
                contract: NativeContract::Ledger,
                method: "getBlock".into(),
            },
            arg_count: 1,
        },
        Dup,
        PushLiteral(LiteralValue::Null),
        BinaryOp(BinaryOperator::Eq),
        JumpIf { target: found },
        Drop(ValueType::Any),
        PushLiteral(LiteralValue::ByteArray(vec![0; 32])),
        Jump { target: end },
        Label(found),
        int(0),
        ArrayGet,
        Label(end),
    ]);
}

pub(crate) fn emit_block_hash(ctx: &mut LoweringContext, out: &mut Vec<Instruction>) {
    let invalid = ctx.next_label();
    let done = ctx.next_label();
    lookup(256, invalid, ctx, out);
    out.extend([
        Jump { target: done },
        Label(invalid),
        PushLiteral(LiteralValue::ByteArray(vec![0; 32])),
        Label(done),
    ]);
}

/// Input is a private copy of the 32-byte big-endian request. A valid
/// lookup returns a word, even when the node has pruned the block.
pub(crate) fn emit_history_word(
    invalid: usize,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) {
    out.extend([Dup, Instruction::ReverseItems]);
    lookup(8191, invalid, ctx, out);
}

/// EIP-2935 reverts with empty data for invalid requests. STATICCALL
/// catches that revert, exposing (false, bytes("")) and zero return size.
pub(crate) fn emit_history_call(
    payload: &Expression,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> bool {
    if !lower_expression(payload, ctx, out) {
        return false;
    }
    let wrong_size = ctx.next_label();
    let invalid = ctx.next_label();
    let done = ctx.next_label();
    out.extend([
        Dup,
        GetSize,
        int(32),
        BinaryOp(BinaryOperator::Eq),
        JumpIf { target: wrong_size },
        int(0),
        int(32),
        Substr,
    ]);
    emit_history_word(invalid, ctx, out);
    out.extend([
        Dup,
        StoreReturnData,
        PushLiteral(LiteralValue::Boolean(true)),
        Jump { target: done },
        Label(wrong_size),
        Drop(ValueType::Any),
        Label(invalid),
        PushLiteral(LiteralValue::ByteArray(Vec::new())),
        Dup,
        StoreReturnData,
        PushLiteral(LiteralValue::Boolean(false)),
        Label(done),
        int(2),
        Pack,
    ]);
    true
}
