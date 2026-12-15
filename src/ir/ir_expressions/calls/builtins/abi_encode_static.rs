//! ## ABI Encoding — Static Slots & Static Arrays
//!
//! Helpers extracted from `abi_encode.rs` to keep the orchestration module
//! under the 800-line limit. This module covers:
//!
//! * **Static slot emission** — 32-byte BE-padded slots for integers,
//!   addresses, bools, and fixed `bytesN`.
//! * **Struct flattening** — all-static structs expand to one slot per field.
//! * **Static array buffers** — in-place encoding of static-element arrays,
//!   used by both `abi.encode()` (length-prefixed) and `abi.encodePacked()`
//!   (raw concatenation).
//!
//! Functions are `pub(crate)` and re-exported from `builtins` so the main
//! `abi_encode` module and external callers can access them through a single
//! namespace.

use super::*;

pub(crate) fn lower_static_abi_slots_for_expr(
    expr: &Expression,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
    flatten_struct_params: bool,
) -> Option<usize> {
    let value_type = infer_type_from_expression(expr, ctx)?;
    match value_type {
        ValueType::Struct { ref name, ref fields } => {
            if fields.is_empty() {
                return None;
            }

            if flatten_struct_params {
                if let Some((param_slot, field_count)) = resolve_struct_param_flat_slots(expr, ctx)
                {
                    if field_count != fields.len() {
                        return None;
                    }
                    // The struct param arrives as a single `Array` (one arg
                    // slot); read field `index` by indexing into it (PICKITEM).
                    let mut slots = 0usize;
                    for (index, field) in fields.iter().enumerate() {
                        instructions.push(Instruction::LoadParameter(param_slot));
                        calldata_field(&value_type, index, ctx, instructions);
                        slots += emit_abi_struct_field_static_slots_ctx(
                            name,
                            field,
                            ctx,
                            instructions,
                        )?;
                    }
                    return Some(slots);
                }
            }

            let tmp_id = ctx.next_label();
            let struct_local = ctx.allocate_local(format!("__abi_static_struct_{tmp_id}"), None);
            if !lower_expression(expr, ctx, instructions) {
                return Some(0);
            }
            materialize_calldata(&value_type, ctx, instructions);
            instructions.push(Instruction::StoreLocal(struct_local));

            emit_static_struct_slots_from_local(struct_local, &value_type, ctx, instructions)
        }
        other if is_static_abi_type_value_ctx(&other, ctx) => {
            // A `bytesN` argument that is INTEGER-backed (a hex literal or a
            // named `bytesN` constant) is pushed little-endian / pre-reversed,
            // which the slot encoder would emit byte-reversed (N==32) or fault on
            // (N<32 via `GetSize`). Resolve it to its big-endian bytes and emit a
            // left-aligned 32-byte slot directly. ByteArray-backed values
            // (keccak/cast/storage/param) keep the normal (correct) path.
            if let ValueType::ByteArray { fixed_len: Some(n) } = other {
                if is_integer_backed_bytesn_operand(expr, ctx) {
                    if let Some(be) = fixed_len_bytes_be_from_hex_or_const(expr, n, ctx) {
                        let mut slot = be; // exactly `n` big-endian bytes
                        slot.resize(32, 0); // left-aligned, zero-padded to the 32-byte slot
                        instructions.push(Instruction::PushLiteral(LiteralValue::ByteArray(slot)));
                        return Some(1);
                    }
                }
            }
            if !lower_expression(expr, ctx, instructions) {
                return Some(0);
            }
            emit_expr_static_abi_slot_for_value_type(&other, ctx, instructions)?;
            Some(1)
        }
        _ => None,
    }
}

pub(crate) fn emit_expr_static_abi_slot_for_value_type(
    value_type: &ValueType,
    _ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> Option<()> {
    match value_type {
        // Neo stores uint256 values with bit 255 set as signed integers.
        ValueType::Integer { signed, bits } => {
            instructions.push(Instruction::AbiInteger {
                width: 32,
                sign_extend: *signed || *bits == 256,
            });
            Some(())
        }
        ValueType::Boolean | ValueType::Address => {
            instructions.push(Instruction::AbiInteger {
                width: 32,
                sign_extend: false,
            });
            Some(())
        }
        ValueType::ByteArray {
            fixed_len: Some(len),
        } if *len == 32 => Some(()),
        ValueType::ByteArray {
            fixed_len: Some(len),
        } if *len < 32 => {
            // This function operates on an already-lowered stack VALUE, so it
            // cannot see the operand's backing. It relies on every `bytesN`
            // value reaching it being ByteArray-backed (big-endian): that holds
            // for keccak/sha output, `bytesN(..)` casts, storage, and params,
            // and ALSO for hex literals/`bytesN` constants because those are
            // canonicalized to a big-endian ByteArray at their BINDING site
            // (`try_lower_bytesn_literal_canonical`: variable declaration,
            // assignment, struct field, array element). A raw integer-backed
            // `bytesN` literal passed DIRECTLY (e.g. a top-level `abi.encode`
            // arg) is intercepted before this point by the integer-backed
            // special-case in `lower_static_abi_slots_for_expr`.
            instructions.push(Instruction::AbiFixedBytes(*len as usize));
            Some(())
        }
        _ => None,
    }
}

/// Emit the inline words of an all-static struct whose `Array` sits in `local`.
///
/// Recurses through nested structs: a field that is itself a struct arrives as
/// another `Array` on the stack, so it is stored in its own local and walked
/// the same way. A field declared as a fixed-size array of a static leaf
/// (`uint256[2] b`) is a STATIC ABI type: its words are inlined row-major
/// with no offset and no length prefix. Returns the flattened word count,
/// which is the sum over fields rather than the field count.
pub(crate) fn emit_static_struct_slots_from_local(
    local: usize,
    value_type: &ValueType,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> Option<usize> {
    let ValueType::Struct { name, fields } = value_type else {
        return None;
    };
    if fields.is_empty() {
        return None;
    }
    let mut slots = 0usize;
    for (index, field) in fields.iter().enumerate() {
        instructions.push(Instruction::LoadLocal(local));
        instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
            BigInt::from(index as u64),
        )));
        instructions.push(Instruction::ArrayGet);
        slots += emit_abi_struct_field_static_slots_ctx(name, field, ctx, instructions)?;
    }
    Some(slots)
}

/// Emit the inline words for one struct field whose value sits on the stack.
/// Fixed-size array fields are expanded flat via the declared bounds; every
/// other static field goes through the shared stack-value emitter.
pub(crate) fn emit_abi_struct_field_static_slots_ctx(
    struct_name: &str,
    field: &StructField,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> Option<usize> {
    if let Some(dims) = ctx.struct_field_fixed_dims(struct_name, &field.name) {
        let leaf = fixed_array_static_leaf_type_ctx(&field.ty, &dims, ctx)?;
        return emit_abi_fixed_array_flat_slots(&dims, &leaf, ctx, instructions);
    }
    emit_static_slots_for_stack_value(&field.ty, ctx, instructions)
}

/// Encode one already-lowered value sitting on the stack into inline words.
///
/// A struct value is an `Array`, so it is moved into a local and expanded
/// field by field; every other static type emits a single slot.
pub(crate) fn emit_static_slots_for_stack_value(
    value_type: &ValueType,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> Option<usize> {
    match value_type {
        ValueType::Struct { .. } => {
            let tmp_id = ctx.next_label();
            let local = ctx.allocate_local(format!("__abi_static_nested_{tmp_id}"), None);
            instructions.push(Instruction::StoreLocal(local));
            emit_static_struct_slots_from_local(local, value_type, ctx, instructions)
        }
        other => {
            emit_expr_static_abi_slot_for_value_type(other, ctx, instructions)?;
            Some(1)
        }
    }
}

pub(crate) fn emit_abi_static_slots_from_local(
    local: usize,
    value_type: &ValueType,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> Option<usize> {
    match value_type {
        ValueType::Struct { .. } => {
            emit_static_struct_slots_from_local(local, value_type, ctx, instructions)
        }
        other if is_static_abi_type_value_ctx(other, ctx) => {
            instructions.push(Instruction::LoadLocal(local));
            emit_expr_static_abi_slot_for_value_type(other, ctx, instructions)?;
            Some(1)
        }
        _ => None,
    }
}

pub(crate) fn emit_abi_static_slots_for_stack_value(
    value_type: &ValueType,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> Option<usize> {
    if !is_static_abi_type_value_ctx(value_type, ctx) {
        return None;
    }
    emit_static_slots_for_stack_value(value_type, ctx, instructions)
}

pub(crate) fn emit_abi_packed_static_array(
    element_type: &ValueType,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> Option<()> {
    emit_abi_static_array_buffer(element_type, ctx, instructions, false)
}

pub(crate) fn emit_abi_static_array_buffer(
    element_type: &ValueType,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
    include_length: bool,
) -> Option<()> {
    let element_slot_count = abi_static_slot_count_ctx(element_type, ctx)?;
    if element_slot_count == 0 {
        return None;
    }
    let element_byte_len = element_slot_count * 32;
    let tmp_id = ctx.next_label();
    let arr_local = ctx.allocate_local(format!("__abi_arr_{tmp_id}"), None);
    let len_local = ctx.allocate_local(format!("__abi_arr_len_{tmp_id}"), None);
    let out_local = ctx.allocate_local(format!("__abi_arr_out_{tmp_id}"), None);
    let idx_local = ctx.allocate_local(format!("__abi_arr_idx_{tmp_id}"), None);
    let elem_slot_local = ctx.allocate_local(format!("__abi_arr_elem_slot_{tmp_id}"), None);

    instructions.push(Instruction::StoreLocal(arr_local));
    instructions.push(Instruction::LoadLocal(arr_local));
    instructions.push(Instruction::GetSize);
    instructions.push(Instruction::StoreLocal(len_local));

    instructions.push(Instruction::LoadLocal(len_local));
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::from(element_byte_len as u64),
    )));
    instructions.push(Instruction::BinaryOp(BinaryOperator::Mul));
    if include_length {
        instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
            BigInt::from(32u8),
        )));
        instructions.push(Instruction::BinaryOp(BinaryOperator::Add));
    }
    instructions.push(Instruction::NewBuffer);
    instructions.push(Instruction::StoreLocal(out_local));

    if include_length {
        instructions.push(Instruction::LoadLocal(len_local));
        emit_abi_u256_slot(ctx, instructions);
        let len_slot_local = ctx.allocate_local(format!("__abi_arr_len_slot_{tmp_id}"), None);
        instructions.push(Instruction::StoreLocal(len_slot_local));
        instructions.push(Instruction::LoadLocal(out_local));
        instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
            BigInt::zero(),
        )));
        instructions.push(Instruction::LoadLocal(len_slot_local));
        instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
            BigInt::zero(),
        )));
        instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
            BigInt::from(32u8),
        )));
        instructions.push(Instruction::MemCpy);
    }

    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::zero(),
    )));
    instructions.push(Instruction::StoreLocal(idx_local));

    let loop_label = ctx.next_label();
    let end_label = ctx.next_label();
    instructions.push(Instruction::Label(loop_label));
    instructions.push(Instruction::LoadLocal(idx_local));
    instructions.push(Instruction::LoadLocal(len_local));
    instructions.push(Instruction::BinaryOp(BinaryOperator::Lt));
    instructions.push(Instruction::JumpIf { target: end_label });

    instructions.push(Instruction::LoadLocal(arr_local));
    instructions.push(Instruction::LoadLocal(idx_local));
    instructions.push(Instruction::ArrayGet);
    let emitted_slots = emit_abi_static_slots_for_stack_value(element_type, ctx, instructions)?;
    if emitted_slots != element_slot_count {
        return None;
    }
    if emitted_slots > 1 {
        instructions.push(Instruction::CallBuiltin {
            builtin: BuiltinCall::BytesConcat,
            arg_count: emitted_slots,
        });
    }
    instructions.push(Instruction::StoreLocal(elem_slot_local));

    instructions.push(Instruction::LoadLocal(out_local));
    if include_length {
        instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
            BigInt::from(32u8),
        )));
    } else {
        instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
            BigInt::zero(),
        )));
    }
    instructions.push(Instruction::LoadLocal(idx_local));
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::from(element_byte_len as u64),
    )));
    instructions.push(Instruction::BinaryOp(BinaryOperator::Mul));
    instructions.push(Instruction::BinaryOp(BinaryOperator::Add));
    instructions.push(Instruction::LoadLocal(elem_slot_local));
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::zero(),
    )));
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::from(element_byte_len as u64),
    )));
    instructions.push(Instruction::MemCpy);

    instructions.push(Instruction::LoadLocal(idx_local));
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::one(),
    )));
    instructions.push(Instruction::BinaryOp(BinaryOperator::Add));
    instructions.push(Instruction::StoreLocal(idx_local));
    instructions.push(Instruction::Jump { target: loop_label });
    instructions.push(Instruction::Label(end_label));

    instructions.push(Instruction::LoadLocal(out_local));
    instructions.push(Instruction::Convert {
        target: ConvertTarget::ByteArray,
    });
    Some(())
}
