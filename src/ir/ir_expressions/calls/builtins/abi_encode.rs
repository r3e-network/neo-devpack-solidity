//! ## ABI Encoding Lowering
//!
//! Lowers Solidity `abi.encode()` / `abi.encodePacked()` / `abi.encodeCall()`
//! builtin calls into NeoVM instructions. Static-slot helpers, dynamic-tail
//! helpers, and packed-mode helpers have been extracted into sibling modules
//! (`abi_encode_static`, `abi_encode_dynamic`, `abi_encode_packed`) to keep
//! this orchestration module under the 800-line limit.
//!
//! * **Static slots** — `abi_encode_static` — 32-byte BE-padded slots for static
//!   types (integers, addresses, bools, bytesN)
//! * **Dynamic tails** — `abi_encode_dynamic` — offset+length+data layout for
//!   strings, bytes, dynamic arrays, and dynamic structs
//! * **Head+tail encoding** — `lower_abi_encode_head_tail_direct` below
//! * **Packed encoding** — `abi_encode_packed` — `abi.encodePacked()` semantics
//! * **Struct flattening** — `try_flatten_struct_arg_for_abi_encode` below
//!
//! ### Related
//!
//! * `abi_decode.rs` — inverse operation
//! * `abi_encode_static.rs` / `abi_encode_dynamic.rs` / `abi_encode_packed.rs`
//! * `stdlib.rs` (runtime) — the `invoke_native_stdlib` handler that produces
//!   the head+tail bytes at runtime

use super::*;

/// Task #124 — `abi.encode(struct)` whole-struct expansion. If `expr` has a
/// struct type, emit per-field extraction instructions so the downstream
/// `AbiEncode` builtin receives N individual stack items (one per direct
/// field) instead of a single `StackItem::Array` that the runtime's
/// `abiencode` handler would misclassify as a DYNAMIC type (Task #121's
/// offset+length+elements shape).
///
/// EVM ABI spec: a struct whose fields are all static types is itself a
/// STATIC type, and `abi.encode(s)` must equal the byte-for-byte concatenation
/// of each field's 32-byte BE-padded slot (no offset/length header). For the
/// `keccak256(abi.encode(Voucher{amount, recipient, expiry}))` case this is
/// the 96-byte buffer `BE(amount) || BE(addr) || BE(expiry)`.
///
/// Emission shape (per field `i`):
///   `lower_expression(expr); push i; ArrayGet`
/// which reads the struct's `StackItem::Array` backing storage and indexes
/// into it. For a bare Variable reference to a struct param this is cheap
/// (each `lower_expression` is a single `LoadParameter`); for storage-
/// backed struct locals it re-runs the storage-load but is still correct.
/// The runtime's `ArrayGet` unwraps the field value (Integer / ByteArray /
/// Boolean) so `abi_pad32_be` in the runtime handler sees a scalar it can
/// classify as STATIC.
///
/// Returns `Some(field_count)` if flattening fired, `None` if the expression
/// is not struct-typed (caller falls through to standard `lower_expression`).
/// `success` is threaded through so the caller can short-circuit when a
/// nested lowering fails.
pub(crate) fn try_flatten_struct_arg_for_abi_encode(
    expr: &Expression,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
    success: &mut bool,
) -> Option<usize> {
    // Look through parentheses to reach the expression we'll type-check.
    let mut current = expr;
    while let Expression::Parenthesis(_, inner) = current {
        current = inner.as_ref();
    }
    let ty = infer_type_from_expression(current, ctx)?;
    let ValueType::Struct { name, fields } = &ty else {
        return None;
    };
    // Only flatten when EVERY field is a STATIC EVM type. Dynamic fields
    // (string/bytes/T[]) would still need the head+tail layout, which the
    // runtime handler already produces for a top-level Array. A fixed-size
    // array field is static too, but flattening it to one stack item would
    // hand the runtime an `Array`; the direct encoder handles it inline, so
    // leave it out of this fallback.
    let all_static = fields.iter().all(|f| {
        ctx.struct_field_fixed_dims(name, &f.name).is_none() && is_static_abi_type_value(&f.ty)
    });
    if !all_static {
        return None;
    }
    let field_count = fields.len();
    if field_count == 0 {
        return None;
    }
    for i in 0..field_count {
        if !lower_expression(current, ctx, instructions) {
            *success = false;
            return Some(field_count);
        }
        calldata_field(&ty, i, ctx, instructions);
    }
    Some(field_count)
}

pub(crate) fn lower_abi_encode_args_direct_from_slice(
    args: &[Expression],
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> Option<bool> {
    let refs: Vec<&Expression> = args.iter().collect();
    lower_abi_encode_args_direct(&refs, ctx, instructions)
}

pub(crate) fn lower_abi_encode_args_direct(
    args: &[&Expression],
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> Option<bool> {
    lower_abi_encode_args_direct_impl(args, ctx, instructions, false)
}

pub(crate) fn lower_abi_encode_args_direct_for_encode_call(
    args: &[&Expression],
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> Option<bool> {
    lower_abi_encode_args_direct_impl(args, ctx, instructions, true)
}

pub(crate) fn lower_abi_encode_args_direct_impl(
    args: &[&Expression],
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
    flatten_struct_params: bool,
) -> Option<bool> {
    if args.is_empty() {
        instructions.push(Instruction::PushLiteral(
            LiteralValue::ByteArray(Vec::new()),
        ));
        return Some(true);
    }

    let arg_dims: Vec<Option<Vec<usize>>> = args
        .iter()
        .map(|arg| abi_fixed_array_dims(arg, ctx))
        .collect();

    if let Some(result) =
        lower_abi_encode_head_tail_direct(args, ctx, instructions, &arg_dims)
    {
        return Some(result);
    }

    let pre_len = instructions.len();
    let mut slot_count = 0usize;
    for (arg, dims) in args.iter().zip(arg_dims.iter()) {
        // A declared fixed-size array is a STATIC ABI type: solc inlines one
        // word per leaf with no offset and no length prefix. `ValueType` alone
        // cannot tell it from `T[]`, so the bounds resolved above decide.
        if let Some(dims) = dims {
            match lower_abi_fixed_array_flat(arg, dims, ctx, instructions) {
                Some(slots) => slot_count += slots,
                None => {
                    instructions.truncate(pre_len);
                    return None;
                }
            }
            continue;
        }
        match lower_static_abi_slots_for_expr(arg, ctx, instructions, flatten_struct_params) {
            Some(slots) => slot_count += slots,
            None => {
                instructions.truncate(pre_len);
                return None;
            }
        }
    }

    if slot_count == 0 {
        instructions.truncate(pre_len);
        return None;
    }

    instructions.push(Instruction::CallBuiltin {
        builtin: BuiltinCall::BytesConcat,
        arg_count: slot_count,
    });
    Some(true)
}

/// Declared `T[N]` / `T[N][M]` bounds of an argument, outermost dimension
/// first. Only a bare variable reference can be resolved: the bounds live in
/// the declared type of the parameter or local (`ValueType` collapses fixed
/// and dynamic arrays), not in the value's inferred type. Anything else — a
/// call result, a member access, a literal — keeps the dynamic lowering.
pub(crate) fn abi_fixed_array_dims(
    expr: &Expression,
    ctx: &LoweringContext,
) -> Option<Vec<usize>> {
    let mut current = expr;
    while let Expression::Parenthesis(_, inner) = current {
        current = inner.as_ref();
    }
    match current {
        Expression::Variable(identifier) => {
            if let Some(dims) = ctx.fixed_array_dims_for_name(&identifier.name) {
                return Some(dims.to_vec());
            }
        }
        // Direct internal call returning a fixed-size array; the declared
        // return type string preserves bounds erased by `ValueType::Array`.
        Expression::FunctionCall(_, func, args) => {
            if let Expression::Variable(id) = func.as_ref() {
                if let Some(return_ty) = ctx
                    .function_return_type_strings
                    .get(&(id.name.clone(), args.len()))
                {
                    if let Some((dims, _)) = parse_fixed_array_dim_string_with_leaf(return_ty) {
                        return Some(dims);
                    }
                }
            }
        }
        _ => {}
    }
    // State-variable arrays, mapping values, struct fields and storage array
    // elements carry their declared fixed bounds on the storage reference.
    if let Some(reference) = resolve_storage_reference(current, ctx) {
        if let Some(dims) = crate::ir::storage_reference_fixed_array_dims(&reference, ctx) {
            return Some(dims);
        }
    }
    match current {
        // Struct field declared `T[N]` / `bytes[2]` etc on a memory value.
        Expression::MemberAccess(_, base, member) => {
            let base_type = infer_type_from_expression(base, ctx).or_else(|| {
                resolve_storage_reference(base, ctx).map(|reference| reference.value_type)
            })?;
            let ValueType::Struct { name, .. } = base_type else {
                return None;
            };
            ctx.struct_field_fixed_dims(&name, &member.name)
        }
        // Array literal `[a, b]` is a fixed-size `T[N]`; nested literal
        // elements contribute their own inner fixed dimensions.
        Expression::ArrayLiteral(_, elements) => {
            if elements.is_empty() {
                return None;
            }
            let mut dims = vec![elements.len()];
            if let Some(inner) = abi_fixed_array_dims(&elements[0], ctx) {
                dims.extend(inner);
            }
            Some(dims)
        }
        // Indexing a fixed nested array drops its outermost dimension
        // (`bytes[2][2]` indexed once is `bytes[2]`).
        Expression::ArraySubscript(_, base, Some(_)) => {
            let dims = abi_fixed_array_dims(base, ctx)?;
            (dims.len() >= 2).then(|| dims[1..].to_vec())
        }
        _ => None,
    }
}

/// Lower one argument whose declared type is a fixed-size array and emit its
/// EVM-canonical flat words (no offset, no length). Returns the word count.
fn lower_abi_fixed_array_flat(
    arg: &Expression,
    dims: &[usize],
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> Option<usize> {
    let pre_len = instructions.len();
    let value_type = infer_type_from_expression(arg, ctx)?;
    let leaf_type = fixed_array_static_leaf_type_ctx(&value_type, dims, ctx)?;
    if !lower_expression(arg, ctx, instructions) {
        instructions.truncate(pre_len);
        return None;
    }
    materialize_calldata(&value_type, ctx, instructions);
    match emit_abi_fixed_array_flat_slots(dims, &leaf_type, ctx, instructions) {
        Some(words) => Some(words),
        None => {
            instructions.truncate(pre_len);
            None
        }
    }
}

pub(crate) fn lower_abi_encode_head_tail_direct(
    args: &[&Expression],
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
    arg_dims: &[Option<Vec<usize>>],
) -> Option<bool> {
    let arg_types: Vec<ValueType> = args
        .iter()
        .map(|arg| infer_type_from_expression(arg, ctx))
        .collect::<Option<Vec<_>>>()?;

    // A declared fixed-size array is a STATIC ABI type when its leaf is
    // static, even though `ValueType::Array` is classified as dynamic, so it
    // takes inline head slots and never an offset word. A fixed-size array
    // with a DYNAMIC leaf (`bytes[2]`, `string[2]`) is dynamic and takes one
    // offset word like any other dynamic value.
    let is_dynamic: Vec<bool> = arg_types
        .iter()
        .zip(arg_dims.iter())
        .map(|(value_type, dims)| {
            let dynamic_shape = match dims {
                None => true,
                Some(dims) => fixed_array_static_leaf_type_ctx(value_type, dims, ctx).is_none(),
            };
            dynamic_shape && abi_value_type_is_dynamic_ctx(value_type, ctx)
        })
        .collect();

    if !is_dynamic.iter().any(|dynamic| *dynamic) {
        return None;
    }

    let mut head_slot_count = 0usize;
    for (value_type, dims) in arg_types.iter().zip(arg_dims.iter()) {
        if let Some(dims) = dims {
            if let Some(leaf) = fixed_array_static_leaf_type_ctx(value_type, dims, ctx) {
                head_slot_count += dims
                    .iter()
                    .try_fold(1usize, |acc, dim| acc.checked_mul(*dim))?
                    * abi_static_slot_count_ctx(&leaf, ctx)?;
            } else if abi_dynamic_value_type_is_supported_ctx(value_type, ctx) {
                head_slot_count += 1;
            } else {
                return None;
            }
            continue;
        }
        if abi_value_type_is_dynamic_ctx(value_type, ctx) {
            if !abi_dynamic_value_type_is_supported_ctx(value_type, ctx) {
                return None;
            }
            head_slot_count += 1;
        } else {
            head_slot_count += abi_static_slot_count_ctx(value_type, ctx)?;
        }
    }

    let entry_len = instructions.len();
    let pre_len = instructions.len();
    let mut value_locals = Vec::with_capacity(args.len());
    for (index, (arg, value_type)) in args.iter().zip(arg_types.iter()).enumerate() {
        if !lower_expression(arg, ctx, instructions) {
            instructions.truncate(pre_len);
            return Some(false);
        }
        materialize_calldata(value_type, ctx, instructions);
        let tmp_id = ctx.next_label();
        let local = ctx.allocate_local(
            format!("__abi_arg_{index}_{tmp_id}"),
            Some(value_type.clone()),
        );
        instructions.push(Instruction::StoreLocal(local));
        value_locals.push(local);
    }

    match emit_abi_tuple_locals_with_dims(
        &value_locals,
        &arg_types,
        arg_dims,
        head_slot_count,
        ctx,
        instructions,
    ) {
        Some(result) => Some(result),
        // Declining here must not leave the evaluated arguments behind: the
        // caller would then lower the same arguments again on top of them.
        None => {
            instructions.truncate(entry_len);
            None
        }
    }
}

/// Encode previously evaluated arguments so a saved call frame can serve
/// both Neo dispatch and ABI byte consumers without repeating side effects.
pub(crate) fn emit_abi_tuple_locals(
    value_locals: &[usize],
    arg_types: &[ValueType],
    head_slot_count: usize,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> Option<bool> {
    let no_dims = vec![None; value_locals.len()];
    emit_abi_tuple_locals_with_dims(
        value_locals,
        arg_types,
        &no_dims,
        head_slot_count,
        ctx,
        instructions,
    )
}

/// [`emit_abi_tuple_locals`] with declared fixed-size array bounds per
/// argument. A bound present at index `i` turns argument `i` into a static
/// inline run of words instead of a dynamic tail.
pub(crate) fn emit_abi_tuple_locals_with_dims(
    value_locals: &[usize],
    arg_types: &[ValueType],
    arg_dims: &[Option<Vec<usize>>],
    head_slot_count: usize,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> Option<bool> {
    let pre_len = instructions.len();
    let offset_local = ctx.allocate_local("__abi_tail_offset".to_string(), None);
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::from((head_slot_count * 32) as u64),
    )));
    instructions.push(Instruction::StoreLocal(offset_local));

    let mut tail_locals = Vec::new();
    let mut part_count = 0usize;

    for (index, (local, value_type)) in value_locals.iter().zip(arg_types.iter()).enumerate() {
        if let Some(dims) = arg_dims.get(index).and_then(Option::as_ref) {
            if let Some(leaf) = fixed_array_static_leaf_type_ctx(value_type, dims, ctx) {
                instructions.push(Instruction::LoadLocal(*local));
                let Some(words) = emit_abi_fixed_array_flat_slots(dims, &leaf, ctx, instructions)
                else {
                    instructions.truncate(pre_len);
                    return None;
                };
                part_count += words;
                continue;
            }
            // Fixed-size array with a dynamic leaf: dynamic layout (head
            // offset word + fixed-array tail without a length prefix).
            if !abi_dynamic_value_type_is_supported_ctx(value_type, ctx) {
                instructions.truncate(pre_len);
                return None;
            }
            instructions.push(Instruction::LoadLocal(offset_local));
            emit_abi_u256_slot(ctx, instructions);
            part_count += 1;
            instructions.push(Instruction::LoadLocal(*local));
            if emit_abi_dynamic_fixed_array_tail(dims, value_type, 0, ctx, instructions).is_none() {
                instructions.truncate(pre_len);
                return None;
            }
            let tail_local = ctx.allocate_local("__abi_tail".to_string(), None);
            instructions.push(Instruction::StoreLocal(tail_local));
            instructions.push(Instruction::LoadLocal(offset_local));
            instructions.push(Instruction::LoadLocal(tail_local));
            instructions.push(Instruction::GetSize);
            instructions.push(Instruction::BinaryOp(BinaryOperator::Add));
            instructions.push(Instruction::StoreLocal(offset_local));
            tail_locals.push(tail_local);
            continue;
        }
        if abi_value_type_is_dynamic_ctx(value_type, ctx) {
            instructions.push(Instruction::LoadLocal(offset_local));
            emit_abi_u256_slot(ctx, instructions);
            part_count += 1;

            instructions.push(Instruction::LoadLocal(*local));
            if emit_abi_dynamic_tail_for_value_type(value_type, 0, ctx, instructions).is_none() {
                instructions.truncate(pre_len);
                return None;
            }
            let tail_local = ctx.allocate_local("__abi_tail".to_string(), None);
            instructions.push(Instruction::StoreLocal(tail_local));

            instructions.push(Instruction::LoadLocal(offset_local));
            instructions.push(Instruction::LoadLocal(tail_local));
            instructions.push(Instruction::GetSize);
            instructions.push(Instruction::BinaryOp(BinaryOperator::Add));
            instructions.push(Instruction::StoreLocal(offset_local));
            tail_locals.push(tail_local);
        } else {
            let Some(slots) =
                emit_abi_static_slots_from_local(*local, value_type, ctx, instructions)
            else {
                instructions.truncate(pre_len);
                return None;
            };
            part_count += slots;
        }
    }

    for tail_local in tail_locals {
        instructions.push(Instruction::LoadLocal(tail_local));
        part_count += 1;
    }

    if part_count == 0 {
        instructions.truncate(pre_len);
        return None;
    }

    instructions.push(Instruction::CallBuiltin {
        builtin: BuiltinCall::BytesConcat,
        arg_count: part_count,
    });
    Some(true)
}

pub(crate) fn emit_abi_encode_single_stack_value_for_type(
    value_type: &ValueType,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> Option<()> {
    if abi_value_type_is_dynamic_ctx(value_type, ctx) {
        if !abi_dynamic_value_type_is_supported_ctx(value_type, ctx) {
            return None;
        }

        let value_local = ctx.allocate_local("__abi_single_value".to_string(), None);
        instructions.push(Instruction::StoreLocal(value_local));
        instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
            BigInt::from(32u8),
        )));
        emit_abi_u256_slot(ctx, instructions);
        instructions.push(Instruction::LoadLocal(value_local));
        emit_abi_dynamic_tail_for_value_type(value_type, 0, ctx, instructions)?;
        instructions.push(Instruction::CallBuiltin {
            builtin: BuiltinCall::BytesConcat,
            arg_count: 2,
        });
        return Some(());
    }

    if abi_static_slot_count_ctx(value_type, ctx) == Some(1) {
        emit_expr_static_abi_slot_for_value_type(value_type, ctx, instructions)?;
        return Some(());
    }

    // A static type occupying MORE than one slot — an all-static struct —
    // flattens into an inline run of words. Handling only the single-slot case
    // made callers fall back to keeping whatever was on the stack, which for a
    // low-level call's returndata meant Neo serialization instead of ABI words
    // (`address.call` on a callee returning `struct {uint256 a; bool b;}`
    // produced 9 bytes of Array/Integer tags where solc produces 64).
    //
    // The slot emitter leaves one word per slot on the stack, so concatenate
    // them into the single byte string this function must leave behind —
    // otherwise the caller sees an extra stack item and faults.
    if let Some(slots) = abi_static_slot_count_ctx(value_type, ctx) {
        emit_abi_static_slots_for_stack_value(value_type, ctx, instructions)?;
        if slots > 1 {
            instructions.push(Instruction::CallBuiltin {
                builtin: BuiltinCall::BytesConcat,
                arg_count: slots,
            });
        }
        return Some(());
    }

    None
}
