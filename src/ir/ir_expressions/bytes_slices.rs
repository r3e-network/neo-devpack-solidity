use super::*;

/// Task #95: Returns true when the sliced expression's IR type is a
/// Solidity `bytes` (`ValueType::ByteArray`) — a contiguous byte-string —
/// rather than a `T[]` dynamic array (`ValueType::Array(_)`). Covers
/// `bytes memory`, `bytes calldata`, `bytes storage`, and byte-string
/// literals such as `hex"..."`.
pub(crate) fn is_bytes_slice_target(array: &Expression, ctx: &LoweringContext) -> bool {
    matches!(
        infer_type_from_expression(array, ctx),
        Some(ValueType::ByteArray { .. }) | Some(ValueType::String)
    )
}

/// Task #95: Lower `bytes b[start:end]` to a contiguous ByteString using
/// NeoVM SUBSTR (opcode 0x8C). SUBSTR stack order (bottom -> top):
/// `[bytes, index, count]` → `[bytes.sub(index, count)]`.
///
/// Solidity array slices are bounds-checked and revert (`revert(0, 0)`, empty
/// returndata — verified against solc 0.8.30) when `start > end`, `end > len`
/// or either bound is negative / past the end. Previously this lowering
/// clamped both bounds into `[0, len]`, so `b[2:9]` on a 6-byte value silently
/// returned the truncated tail and `b[4:2]` returned empty instead of
/// reverting — a semantic divergence reachable from calldata.
pub(crate) fn lower_bytes_slice_expression(
    array: &Expression,
    start: Option<&Expression>,
    end: Option<&Expression>,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> bool {
    // Evaluate the source bytes once and stash in a local — we need the
    // length both for end-clamping and for the final SUBSTR push.
    let bytes_local = ctx.allocate_local(
        "__bytes_slice_src".to_string(),
        Some(ValueType::ByteArray { fixed_len: None }),
    );
    if !lower_expression(array, ctx, instructions) {
        return false;
    }
    instructions.push(Instruction::StoreLocal(bytes_local));

    // len = SIZE(bytes)
    let size_local = ctx.allocate_local("__bytes_slice_size".to_string(), None);
    instructions.push(Instruction::LoadLocal(bytes_local));
    instructions.push(Instruction::GetSize);
    instructions.push(Instruction::StoreLocal(size_local));

    // Evaluate `start` (default 0).
    let start_local = ctx.allocate_local("__bytes_slice_start".to_string(), None);
    if let Some(start_expr) = start {
        if !lower_expression(start_expr, ctx, instructions) {
            return false;
        }
    } else {
        instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
            BigInt::zero(),
        )));
    }
    instructions.push(Instruction::StoreLocal(start_local));

    // Evaluate `end` (default = len).
    let end_local = ctx.allocate_local("__bytes_slice_end".to_string(), None);
    if let Some(end_expr) = end {
        if !lower_expression(end_expr, ctx, instructions) {
            return false;
        }
    } else {
        instructions.push(Instruction::LoadLocal(size_local));
    }
    instructions.push(Instruction::StoreLocal(end_local));

    // NOTE on branch shape: IR `JumpIf { target }` jumps when the cond on
    // the stack is FALSE (lowers to JMPIFNOT_L). So the pattern
    //     push <cond>; JumpIf ok; <revert>; Label(ok)
    // reverts iff <cond> is false.

    // Reject negative bounds first so the remaining comparisons are on
    // non-negative integers (negative values are what an unchecked cast to
    // uint256 would represent as a huge number and revert on in solc).
    emit_slice_bounds_guards(start_local, end_local, size_local, ctx, instructions);

    // SUBSTR expects [bytes, index, count] on the stack.
    instructions.push(Instruction::LoadLocal(bytes_local));
    instructions.push(Instruction::LoadLocal(start_local));
    instructions.push(Instruction::LoadLocal(end_local));
    instructions.push(Instruction::LoadLocal(start_local));
    instructions.push(Instruction::BinaryOp(BinaryOperator::Sub));
    instructions.push(Instruction::Substr);
    // SUBSTR yields a Buffer on NeoVM; coerce to ByteString so equality /
    // ABI-return layers see a canonical contiguous bytes value.
    instructions.push(Instruction::Convert {
        target: ConvertTarget::ByteArray,
    });
    true
}

/// Revert with empty returndata — matching solc's slice bounds-check revert
/// (`b[s:e]` with `s > e`, `s > len` or `e > len` yields a bare revert, not
/// `Panic(0x32)`; verified against solc 0.8.30).
fn emit_slice_oob_revert(instructions: &mut Vec<Instruction>) {
    instructions.push(Instruction::PushLiteral(LiteralValue::Null));
    instructions.push(Instruction::Throw);
}

/// Bounds-check a slice `[start_local, end_local)` over a value whose length
/// is `size_local`: revert (empty returndata) unless
/// `0 <= start <= end <= size`. Shared by the `bytes`/`string` SUBSTR lowering
/// and the calldata `T[]` element-copy lowering so both reject inverted and
/// out-of-range slices exactly like solc.
pub(crate) fn emit_slice_bounds_guards(
    start_local: usize,
    end_local: usize,
    size_local: usize,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) {
    guard_slice_nonnegative(start_local, ctx, instructions);
    guard_slice_nonnegative(end_local, ctx, instructions);

    // start > len → revert; end > len → revert.
    guard_slice_le_len(start_local, size_local, ctx, instructions);
    guard_slice_le_len(end_local, size_local, ctx, instructions);

    // end < start → revert.
    let order_ok = ctx.next_label();
    instructions.push(Instruction::LoadLocal(end_local));
    instructions.push(Instruction::LoadLocal(start_local));
    instructions.push(Instruction::BinaryOp(BinaryOperator::Lt));
    instructions.push(Instruction::JumpIf { target: order_ok });
    emit_slice_oob_revert(instructions);
    instructions.push(Instruction::Label(order_ok));
}

/// Revert unless `value_local >= 0`.
fn guard_slice_nonnegative(
    value_local: usize,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) {
    let ok = ctx.next_label();
    instructions.push(Instruction::LoadLocal(value_local));
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::zero(),
    )));
    instructions.push(Instruction::BinaryOp(BinaryOperator::Lt));
    instructions.push(Instruction::JumpIf { target: ok });
    emit_slice_oob_revert(instructions);
    instructions.push(Instruction::Label(ok));
}

/// Revert unless `value_local <= bound_local`.
fn guard_slice_le_len(
    value_local: usize,
    bound_local: usize,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) {
    let ok = ctx.next_label();
    instructions.push(Instruction::LoadLocal(value_local));
    instructions.push(Instruction::LoadLocal(bound_local));
    instructions.push(Instruction::BinaryOp(BinaryOperator::Gt));
    instructions.push(Instruction::JumpIf { target: ok });
    emit_slice_oob_revert(instructions);
    instructions.push(Instruction::Label(ok));
}
