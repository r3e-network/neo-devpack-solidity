use super::*;

// ============================================================================
// Section 2 — Storage Array Memory ↔ Storage Copy (Task #102)
// ============================================================================

pub(crate) fn lower_storage_array_assign_from_memory(
    state_index: usize,
    rhs: &Expression,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) {
    let writable = ctx.ensure_state_writable(state_index);

    // Lower RHS into a dedicated local so we can iterate over it twice (length
    // probe + per-index read) without re-evaluating side-effectful expressions.
    let src_local = ctx.allocate_local("__arr_assign_src".to_string(), None);
    if !lower_expression(rhs, ctx, instructions) {
        // RHS failed to lower; nothing useful we can do. `lower_expression`
        // already recorded an error, so just bail out quietly.
        return;
    }
    instructions.push(Instruction::StoreLocal(src_local));

    // If the target state is not writable (e.g. immutable after construction),
    // we've still evaluated the RHS for side effects; skip the mutation half.
    if !writable {
        return;
    }

    let uint256 = ValueType::Integer {
        signed: false,
        bits: 256,
    };

    // new_len = m.length (GetSize on the NeoVM array/buffer).
    let new_len_local =
        ctx.allocate_local("__arr_assign_new_len".to_string(), Some(uint256.clone()));
    instructions.push(Instruction::LoadLocal(src_local));
    instructions.push(Instruction::GetSize);
    instructions.push(Instruction::StoreLocal(new_len_local));

    // old_len = current length slot (the state var itself holds the length).
    let old_len_local =
        ctx.allocate_local("__arr_assign_old_len".to_string(), Some(uint256.clone()));
    instructions.push(Instruction::LoadState(state_index));
    instructions.push(Instruction::StoreLocal(old_len_local));

    // Length slot := new_len. Writing the length before the loops matches the
    // existing `.pop()` helper's ordering and keeps `arr.length` consistent
    // if the copy loop ever panics partway through.
    instructions.push(Instruction::LoadLocal(new_len_local));
    instructions.push(Instruction::StoreState(state_index));

    let element_type = match ctx.state_type(state_index).cloned() {
        Some(ValueType::Array(elem)) => (*elem).clone(),
        _ => ValueType::Any,
    };

    // Copy loop: for (i = 0; i < new_len; i++) { slot[i] = src[i] }
    let copy_cond_label = ctx.next_label();
    let copy_end_label = ctx.next_label();
    let idx_local = ctx.allocate_local("__arr_assign_idx".to_string(), Some(uint256.clone()));
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::zero(),
    )));
    instructions.push(Instruction::StoreLocal(idx_local));

    instructions.push(Instruction::Label(copy_cond_label));
    instructions.push(Instruction::LoadLocal(idx_local));
    instructions.push(Instruction::LoadLocal(new_len_local));
    instructions.push(Instruction::BinaryOp(BinaryOperator::Lt));
    // IR JumpIf branches when the condition is false, so this exits the loop
    // once idx >= new_len.
    instructions.push(Instruction::JumpIf {
        target: copy_end_label,
    });

    // slot[idx] := src[idx]
    instructions.push(Instruction::LoadLocal(src_local));
    instructions.push(Instruction::LoadLocal(idx_local));
    instructions.push(Instruction::ArrayGet);
    instructions.push(Instruction::LoadLocal(idx_local));
    match &element_type {
        ValueType::Struct { .. } => {
            // Struct elements use per-field slots; a blob store would be
            // invisible to `arr[i].field` reads.
            instructions.push(Instruction::StoreStructArrayElement {
                state_index,
                key_types: Vec::new(),
                field_keys: Vec::new(),
                element_type: element_type.clone(),
            });
        }
        ValueType::Array(_) => {
            instructions.push(Instruction::StoreArrayDeepCopy {
                state_index,
                key_types: vec![uint256.clone()],
            });
        }
        _ => {
            instructions.push(Instruction::StoreMappingElement {
                state_index,
                key_types: vec![uint256.clone()],
            });
        }
    }

    // idx += 1
    instructions.push(Instruction::LoadLocal(idx_local));
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::one(),
    )));
    instructions.push(Instruction::BinaryOp(BinaryOperator::Add));
    instructions.push(Instruction::StoreLocal(idx_local));
    instructions.push(Instruction::Jump {
        target: copy_cond_label,
    });
    instructions.push(Instruction::Label(copy_end_label));

    // Deletion loop: for (i = new_len; i < old_len; i++) { slot[i] = default }
    // Matches the `.pop()` convention of overwriting removed slots with the
    // element type's default value so subsequent reads of the shrunk tail
    // return 0 / "" / etc. instead of stale data.
    let delete_cond_label = ctx.next_label();
    let delete_end_label = ctx.next_label();
    instructions.push(Instruction::LoadLocal(new_len_local));
    instructions.push(Instruction::StoreLocal(idx_local));

    instructions.push(Instruction::Label(delete_cond_label));
    instructions.push(Instruction::LoadLocal(idx_local));
    instructions.push(Instruction::LoadLocal(old_len_local));
    instructions.push(Instruction::BinaryOp(BinaryOperator::Lt));
    instructions.push(Instruction::JumpIf {
        target: delete_end_label,
    });

    push_default_for_value_type(&element_type, ctx, instructions);
    instructions.push(Instruction::LoadLocal(idx_local));
    match &element_type {
        ValueType::Struct { .. } => {
            // Struct elements use per-field slots; a blob store would be
            // invisible to `arr[i].field` reads.
            instructions.push(Instruction::StoreStructArrayElement {
                state_index,
                key_types: Vec::new(),
                field_keys: Vec::new(),
                element_type: element_type.clone(),
            });
        }
        ValueType::Array(_) => {
            instructions.push(Instruction::StoreArrayDeepCopy {
                state_index,
                key_types: vec![uint256.clone()],
            });
        }
        _ => {
            instructions.push(Instruction::StoreMappingElement {
                state_index,
                key_types: vec![uint256.clone()],
            });
        }
    }

    instructions.push(Instruction::LoadLocal(idx_local));
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::one(),
    )));
    instructions.push(Instruction::BinaryOp(BinaryOperator::Add));
    instructions.push(Instruction::StoreLocal(idx_local));
    instructions.push(Instruction::Jump {
        target: delete_cond_label,
    });
    instructions.push(Instruction::Label(delete_end_label));
}

// ============================================================================
// Section 3 — Storage Array Read to Memory (Bug-hunt #10)
// ============================================================================

/// Bug-hunt #10 — materialize a storage array into a FRESH in-memory NeoVM
/// array bound to `dst_slot`, so `T[] memory m = storageArr;` is a DEEP COPY
/// (subsequent `m[i] = v` touches only the copy, and `arr[i]` is unchanged).
/// Storage dynamic arrays keep only the length scalar in the state slot (the
/// elements live in derived `LoadMappingElement` slots), so a bare `LoadState`
/// yields an Integer — writing through it faults `SETITEM: unsupported target
/// Integer`. Mirror-image of `lower_storage_array_assign_from_memory`: read
/// each element via the same slot layout the writer used and SETITEM it into
/// the new array. Leaves nothing on the stack (stores into `dst_slot` itself).
pub(crate) fn try_copy_storage_array(
    expr: &Expression,
    dst_slot: usize,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> bool {
    if !matches!(ctx.local_type(dst_slot), Some(ValueType::Array(_))) {
        return false;
    }
    // Storage roots can be shadowed by memory locals and parameters.
    let mut root = expr;
    while let Expression::MemberAccess(_, inner, _) | Expression::ArraySubscript(_, inner, _) = root
    {
        root = inner;
    }
    if let Expression::Variable(id) = root {
        if ctx.storage_alias(&id.name).is_none()
            && (ctx.param_index_map.contains_key(&id.name) || ctx.resolve_local(&id.name).is_some())
        {
            return false;
        }
    }
    let Some(mut reference) = resolve_storage_reference(expr, ctx) else {
        return false;
    };
    if !matches!(reference.value_type, ValueType::Array(_)) {
        return false;
    }
    if !capture_storage_keys(&mut reference, ctx, instructions) {
        return true;
    }
    let value_type = reference.value_type.clone();
    if !crate::ir::emit_storage_value_load(&reference, ctx, instructions) {
        ctx.record_error("cannot read storage array value");
        return true;
    }
    emit_memory_buffer_normalization(&value_type, ctx, instructions);
    instructions.push(Instruction::StoreLocal(dst_slot));
    true
}

// ============================================================================
// Section 4 — External Dynamic Assignment (`this.f()` / `addr.f()` = value)
// ============================================================================

/// Public methods use the ABI epilogue for direct and external calls.
/// Decode their tuple and array results before indexing them on NeoVM.
pub(crate) fn has_abi_return_encoding(rhs: &Expression, ctx: &mut LoweringContext) -> bool {
    let Expression::FunctionCall(_, func, args) = rhs else {
        return false;
    };
    // Direct calls to a public Solidity method also reach its ABI
    // return epilogue. Internal/private functions still return Neo arrays.
    if let Expression::Variable(id) = func.as_ref() {
        return ctx.is_externally_callable_fn(&id.name, args.len());
    }
    let Expression::MemberAccess(_, inner, member) = func.as_ref() else {
        return false;
    };

    // Bug-hunt #21 — a low-level `addr.call/.staticcall/.delegatecall/.callcode`
    // already produces a NeoVM `[bool ok, bytes data]` Array (see
    // try_lower_low_level_address_call). It must NEVER be re-interpreted as a
    // `this.method()` ABI-return buffer: doing so ran the encoded-bytes decode
    // over the tuple and mis-read `ok` (reported ok=true for a reverting call).
    // Reject these members up front.
    if matches!(
        member.name.as_str(),
        "call" | "staticcall" | "delegatecall" | "callcode"
    ) {
        return false;
    }

    // Library namespaces can infer as Address. Their merged methods and
    // super calls return VM items directly, including tuple arrays.
    if let Some(base) = resolve_static_library_base(inner, ctx) {
        if base == "super"
            || ctx
                .selector_registry
                .internal_library_functions
                .contains_key(&base)
        {
            return false;
        }
    }

    // Shape 1 — `this.method()`.
    if matches!(inner.as_ref(), Expression::Variable(id) if id.name == "this") {
        return true;
    }

    if is_interface_extension(inner, &member.name, args, ctx)
        || is_chained_extension(inner, &member.name, args, ctx)
    {
        return false;
    }

    // Shape 2 — `IContract(addr).method()` / `IContract(other).method()`.
    // The inner is a single-arg FunctionCall whose callee resolves to a
    // contract / interface type name.
    if let Expression::FunctionCall(_, cast_func, cast_args) = inner.as_ref() {
        if cast_args.len() == 1 {
            let is_contract_type = match cast_func.as_ref() {
                Expression::Variable(id) => ctx.is_contract_type_name(&id.name),
                Expression::MemberAccess(_, _, id) => ctx.is_contract_type_name(&id.name),
                _ => false,
            };
            if is_contract_type {
                return true;
            }
        }
    }

    // Shape 3 — any other inner that type-infers to `Address`. This catches
    // stored state vars / parameters of contract/interface types that flow
    // through type inference as `Address`.
    matches!(
        infer_type_from_expression(inner.as_ref(), ctx),
        Some(ValueType::Address)
    )
}

/// Mirror wrap_external_single_array_return_value. Only arrays use the
/// offset/length ABI envelope. Neo methods return bytes and strings as
/// native byte strings, even if their prefix resembles an ABI offset.
fn dynamic_array_result(ty: &ValueType) -> bool {
    matches!(ty, ValueType::Array(_)) && abi_dynamic_decode_value_type_is_supported(ty)
}

pub(crate) fn try_lower_abi_array_assign(
    slot: usize,
    rhs: &Expression,
    dst_type: &ValueType,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> bool {
    if !dynamic_array_result(dst_type) {
        return false;
    }
    if !has_abi_return_encoding(rhs, ctx) {
        return false;
    }

    // Lower the call into a temp buffer; on failure restore the caller's
    // instruction list to avoid half-built stack frames (matches the
    // tuple-destructure branch's `pre_len`/`truncate` discipline).
    let pre_len = instructions.len();
    if !lower_expression(rhs, ctx, instructions) {
        instructions.truncate(pre_len);
        return false;
    }

    let buffer_local = ctx.allocate_local(
        "__this_dyn_abi_buf".to_string(),
        Some(ValueType::ByteArray { fixed_len: None }),
    );
    instructions.push(Instruction::StoreLocal(buffer_local));

    // Decode the top-level array into Neo items.
    emit_abi_decode_dynamic_top_level(buffer_local, dst_type, ctx, instructions);
    emit_memory_buffer_normalization(dst_type, ctx, instructions);
    instructions.push(Instruction::StoreLocal(slot));
    ctx.clear_call_data_local(slot);
    true
}

// ============================================================================
// Section 3b — Storage-reference array assignment (`m[k].a = memoryArr`,
// `s.arr = memoryArr`). Mirrors the direct state-var path above, but appends
// element indexes after the reference's existing key/field chain.
// ============================================================================

fn append_array_store_index(
    reference: &mut StorageReference,
    expr: Expression,
    uint256: &ValueType,
) {
    if reference.field_path.is_empty() {
        reference.key_expressions.push(expr);
        reference.key_types.push(uint256.clone());
    } else {
        reference.trailing_key_expressions.push(expr);
        reference.trailing_key_types.push(uint256.clone());
    }
}

fn array_value_leaf_type(mut ty: &ValueType) -> ValueType {
    while let ValueType::Array(inner) = ty {
        ty = inner.as_ref();
    }
    ty.clone()
}

/// Assign a memory array value to a storage array reached through a reference
/// (mapping value, struct field, nested array element). Returns `false` when
/// the shape is not handled so the caller can fall back to the legacy store.
pub(crate) fn lower_storage_reference_array_assign_from_memory(
    reference: &StorageReference,
    rhs: &Expression,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> bool {
    if !matches!(reference.value_type, ValueType::Array(_)) {
        return false;
    }
    if !lower_expression(rhs, ctx, instructions) {
        return false;
    }
    let value_local = ctx.allocate_local("__arr_ref_assign_src".to_string(), None);
    instructions.push(Instruction::StoreLocal(value_local));
    let mut base = reference.clone();
    if !capture_storage_keys(&mut base, ctx, instructions) {
        return false;
    }
    assign_array_local_to_storage_reference(&base, value_local, ctx, instructions)
}

fn assign_array_local_to_storage_reference(
    base: &StorageReference,
    value_local: usize,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> bool {
    let ValueType::Array(element) = base.value_type.clone() else {
        return false;
    };
    let element_type = (*element).clone();
    if let Some(dims) = crate::ir::storage_reference_fixed_array_dims(base, ctx) {
        if !dims.is_empty() {
            let leaf = array_value_leaf_type(&base.value_type);
            return assign_fixed_array_local_to_storage(
                base,
                value_local,
                &dims,
                &leaf,
                ctx,
                instructions,
            );
        }
    }
    assign_dynamic_array_local_to_storage(base, value_local, &element_type, ctx, instructions)
}

fn assign_fixed_array_local_to_storage(
    base: &StorageReference,
    value_local: usize,
    dims: &[usize],
    leaf: &ValueType,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> bool {
    let total = dims
        .iter()
        .try_fold(1usize, |acc, dim| acc.checked_mul(*dim));
    if !matches!(total, Some(1..=MAX_FIXED_ARRAY_LEAVES)) {
        return false;
    }
    let tmp_id = ctx.next_label();
    let uint256 = ValueType::Integer {
        signed: false,
        bits: 256,
    };
    let mut coord_names = Vec::with_capacity(dims.len());
    let mut coord_locals = Vec::with_capacity(dims.len());
    for level in 0..dims.len() {
        let name = format!("__arr_ref_idx_{tmp_id}_{level}");
        let local = ctx.allocate_local(name.clone(), Some(uint256.clone()));
        coord_names.push(name);
        coord_locals.push(local);
    }
    emit_assign_fixed_level(
        base,
        value_local,
        dims,
        0,
        &coord_names,
        &coord_locals,
        leaf,
        &uint256,
        ctx,
        instructions,
    )
}

#[allow(clippy::too_many_arguments)]
fn emit_assign_fixed_level(
    base: &StorageReference,
    value_local: usize,
    dims: &[usize],
    level: usize,
    coord_names: &[String],
    coord_locals: &[usize],
    leaf: &ValueType,
    uint256: &ValueType,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> bool {
    if level == dims.len() {
        instructions.push(Instruction::LoadLocal(value_local));
        for local in coord_locals {
            instructions.push(Instruction::LoadLocal(*local));
            instructions.push(Instruction::ArrayGet);
        }
        let mut cell = base.clone();
        cell.value_type = leaf.clone();
        for name in coord_names {
            append_array_store_index(
                &mut cell,
                Expression::Variable(Identifier {
                    loc: solang_parser::pt::Loc::Implicit,
                    name: name.clone(),
                }),
                uint256,
            );
        }
        if !emit_storage_store(&cell, ctx, instructions) {
            instructions.push(Instruction::Drop(ValueType::Any));
            return false;
        }
        return true;
    }
    let loop_label = ctx.next_label();
    let end_label = ctx.next_label();
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::zero(),
    )));
    instructions.push(Instruction::StoreLocal(coord_locals[level]));
    instructions.push(Instruction::Label(loop_label));
    instructions.push(Instruction::LoadLocal(coord_locals[level]));
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::from(dims[level] as u64),
    )));
    instructions.push(Instruction::BinaryOp(BinaryOperator::Lt));
    instructions.push(Instruction::JumpIf { target: end_label });
    if !emit_assign_fixed_level(
        base,
        value_local,
        dims,
        level + 1,
        coord_names,
        coord_locals,
        leaf,
        uint256,
        ctx,
        instructions,
    ) {
        return false;
    }
    instructions.push(Instruction::LoadLocal(coord_locals[level]));
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::one(),
    )));
    instructions.push(Instruction::BinaryOp(BinaryOperator::Add));
    instructions.push(Instruction::StoreLocal(coord_locals[level]));
    instructions.push(Instruction::Jump { target: loop_label });
    instructions.push(Instruction::Label(end_label));
    true
}

fn assign_dynamic_array_local_to_storage(
    base: &StorageReference,
    value_local: usize,
    element_type: &ValueType,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> bool {
    let uint256 = ValueType::Integer {
        signed: false,
        bits: 256,
    };
    let tmp_id = ctx.next_label();
    let new_len_local =
        ctx.allocate_local(format!("__arr_ref_new_len_{tmp_id}"), Some(uint256.clone()));
    instructions.push(Instruction::LoadLocal(value_local));
    instructions.push(Instruction::GetSize);
    instructions.push(Instruction::StoreLocal(new_len_local));

    let old_len_local =
        ctx.allocate_local(format!("__arr_ref_old_len_{tmp_id}"), Some(uint256.clone()));
    let is_root = base.key_expressions.is_empty()
        && base.field_path.is_empty()
        && base.trailing_key_expressions.is_empty();
    let mut len_reference = base.clone();
    len_reference.value_type = uint256.clone();
    if let Some(last) = len_reference.field_path.last_mut() {
        last.ty = uint256.clone();
    }
    if is_root {
        instructions.push(Instruction::LoadState(base.state_index));
    } else if !emit_storage_load(&len_reference, ctx, instructions) {
        return false;
    }
    instructions.push(Instruction::StoreLocal(old_len_local));

    if is_root {
        instructions.push(Instruction::LoadLocal(new_len_local));
        instructions.push(Instruction::StoreState(base.state_index));
    } else {
        instructions.push(Instruction::LoadLocal(new_len_local));
        if !emit_storage_store(&len_reference, ctx, instructions) {
            return false;
        }
    }

    let idx_name = format!("__arr_ref_idx_{tmp_id}");
    let idx_local = ctx.allocate_local(idx_name.clone(), Some(uint256.clone()));
    let elem_local = ctx.allocate_local(format!("__arr_ref_elem_{tmp_id}"), None);
    let cond_label = ctx.next_label();
    let end_label = ctx.next_label();
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::zero(),
    )));
    instructions.push(Instruction::StoreLocal(idx_local));
    instructions.push(Instruction::Label(cond_label));
    instructions.push(Instruction::LoadLocal(idx_local));
    instructions.push(Instruction::LoadLocal(new_len_local));
    instructions.push(Instruction::BinaryOp(BinaryOperator::Lt));
    instructions.push(Instruction::JumpIf { target: end_label });

    instructions.push(Instruction::LoadLocal(value_local));
    instructions.push(Instruction::LoadLocal(idx_local));
    instructions.push(Instruction::ArrayGet);
    instructions.push(Instruction::StoreLocal(elem_local));

    let mut cell = base.clone();
    cell.value_type = element_type.clone();
    append_array_store_index(
        &mut cell,
        Expression::Variable(Identifier {
            loc: solang_parser::pt::Loc::Implicit,
            name: idx_name.clone(),
        }),
        &uint256,
    );
    if matches!(element_type, ValueType::Array(_)) {
        if !assign_array_local_to_storage_reference(&cell, elem_local, ctx, instructions) {
            return false;
        }
    } else {
        instructions.push(Instruction::LoadLocal(elem_local));
        if !emit_storage_store(&cell, ctx, instructions) {
            instructions.push(Instruction::Drop(ValueType::Any));
            return false;
        }
    }

    instructions.push(Instruction::LoadLocal(idx_local));
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::one(),
    )));
    instructions.push(Instruction::BinaryOp(BinaryOperator::Add));
    instructions.push(Instruction::StoreLocal(idx_local));
    instructions.push(Instruction::Jump { target: cond_label });
    instructions.push(Instruction::Label(end_label));

    // Clear stale tail slots between new_len and old_len.
    let del_cond_label = ctx.next_label();
    let del_end_label = ctx.next_label();
    instructions.push(Instruction::LoadLocal(new_len_local));
    instructions.push(Instruction::StoreLocal(idx_local));
    instructions.push(Instruction::Label(del_cond_label));
    instructions.push(Instruction::LoadLocal(idx_local));
    instructions.push(Instruction::LoadLocal(old_len_local));
    instructions.push(Instruction::BinaryOp(BinaryOperator::Lt));
    instructions.push(Instruction::JumpIf {
        target: del_end_label,
    });

    let mut tail_cell = base.clone();
    tail_cell.value_type = element_type.clone();
    append_array_store_index(
        &mut tail_cell,
        Expression::Variable(Identifier {
            loc: solang_parser::pt::Loc::Implicit,
            name: idx_name,
        }),
        &uint256,
    );
    if matches!(element_type, ValueType::Array(_)) {
        if let Some(dims) = crate::ir::storage_reference_fixed_array_dims(&tail_cell, ctx) {
            if !dims.is_empty() {
                let leaf = array_value_leaf_type(&tail_cell.value_type);
                push_default_for_fixed_array(&dims, &leaf, ctx, instructions);
                instructions.push(Instruction::StoreLocal(elem_local));
                if !assign_array_local_to_storage_reference(
                    &tail_cell,
                    elem_local,
                    ctx,
                    instructions,
                ) {
                    return false;
                }
            } else {
                instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                    BigInt::zero(),
                )));
                instructions.push(Instruction::NewArray {
                    element_type: ValueType::Any,
                });
                instructions.push(Instruction::StoreLocal(elem_local));
                if !assign_array_local_to_storage_reference(
                    &tail_cell,
                    elem_local,
                    ctx,
                    instructions,
                ) {
                    return false;
                }
            }
        } else {
            instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                BigInt::zero(),
            )));
            instructions.push(Instruction::NewArray {
                element_type: ValueType::Any,
            });
            instructions.push(Instruction::StoreLocal(elem_local));
            if !assign_array_local_to_storage_reference(&tail_cell, elem_local, ctx, instructions) {
                return false;
            }
        }
    } else {
        push_default_for_storage_value_type(element_type, ctx, instructions);
        if !emit_storage_store(&tail_cell, ctx, instructions) {
            instructions.push(Instruction::Drop(ValueType::Any));
            return false;
        }
    }

    instructions.push(Instruction::LoadLocal(idx_local));
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::one(),
    )));
    instructions.push(Instruction::BinaryOp(BinaryOperator::Add));
    instructions.push(Instruction::StoreLocal(idx_local));
    instructions.push(Instruction::Jump {
        target: del_cond_label,
    });
    instructions.push(Instruction::Label(del_end_label));
    true
}
