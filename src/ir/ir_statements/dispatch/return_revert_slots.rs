use super::*;

pub(crate) fn is_static_abi_slot_value_type(value_type: &ValueType) -> bool {
    matches!(
        value_type,
        ValueType::Integer { .. }
            | ValueType::Boolean
            | ValueType::Address
            | ValueType::ByteArray {
                fixed_len: Some(1..=32)
            }
    )
}

pub(crate) fn emit_static_abi_slot_for_value_type(
    value_type: &ValueType,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> bool {
    emit_expr_static_abi_slot_for_value_type(value_type, ctx, instructions).is_some()
}

pub(crate) fn lower_static_abi_return_expr_slot(
    expr: &Expression,
    value_type: &ValueType,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> bool {
    // A bare hex literal / named constant implicitly returned as `bytesN` is
    // INTEGER-backed (pushed little-endian), so the generic slot encoder would
    // emit it RIGHT-aligned (uint-style) — but `bytesN` is LEFT-aligned.
    // Resolve it to its big-endian bytes against the DECLARED return type and
    // emit a left-aligned slot directly (mirrors the abi.encode fix).
    if let ValueType::ByteArray { fixed_len: Some(n) } = value_type {
        if is_integer_backed_bytesn_operand(expr, ctx) {
            if let Some(be) = fixed_len_bytes_be_from_hex_or_const(expr, *n, ctx) {
                let mut slot = be; // exactly `n` big-endian bytes
                slot.resize(32, 0); // left-aligned, zero-padded to the 32-byte slot
                instructions.push(Instruction::PushLiteral(LiteralValue::ByteArray(slot)));
                return true;
            }
        }
    }
    if !lower_expression(expr, ctx, instructions) {
        return false;
    }
    emit_static_abi_slot_for_value_type(value_type, ctx, instructions)
}

pub(crate) fn is_direct_static_revert_arg(expr: &Expression, ctx: &LoweringContext) -> bool {
    if resolve_struct_type_for_revert_arg(expr, ctx).is_some() {
        return false;
    }
    matches!(
        infer_type_from_expression(expr, ctx),
        Some(ValueType::Integer { signed: false, .. })
            | Some(ValueType::Boolean)
            | Some(ValueType::Address)
            | Some(ValueType::ByteArray { fixed_len: Some(_) })
    )
}

pub(crate) fn lower_direct_static_revert_arg_slot(
    expr: &Expression,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> bool {
    let Some(value_type) = infer_type_from_expression(expr, ctx) else {
        return false;
    };
    lower_static_abi_return_expr_slot(expr, &value_type, ctx, instructions)
}
