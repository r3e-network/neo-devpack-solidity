use super::*;

pub(crate) fn try_lower_expression_assignments(
    expr: &Expression,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> Option<bool> {
    match expr {
        Expression::AssignAdd(_, lhs, rhs) => Some(lower_compound_assignment(
            lhs,
            rhs,
            ctx,
            instructions,
            BinaryOperator::Add,
        )),
        Expression::AssignSubtract(_, lhs, rhs) => Some(lower_compound_assignment(
            lhs,
            rhs,
            ctx,
            instructions,
            BinaryOperator::Sub,
        )),
        Expression::AssignShiftLeft(_, lhs, rhs) => Some(lower_compound_assignment(
            lhs,
            rhs,
            ctx,
            instructions,
            BinaryOperator::Shl,
        )),
        Expression::AssignShiftRight(_, lhs, rhs) => Some(lower_compound_assignment(
            lhs,
            rhs,
            ctx,
            instructions,
            BinaryOperator::Shr,
        )),
        Expression::AssignAnd(_, lhs, rhs) => Some(lower_compound_assignment(
            lhs,
            rhs,
            ctx,
            instructions,
            BinaryOperator::BitAnd,
        )),
        Expression::AssignOr(_, lhs, rhs) => Some(lower_compound_assignment(
            lhs,
            rhs,
            ctx,
            instructions,
            BinaryOperator::BitOr,
        )),
        Expression::AssignXor(_, lhs, rhs) => Some(lower_compound_assignment(
            lhs,
            rhs,
            ctx,
            instructions,
            BinaryOperator::BitXor,
        )),
        Expression::AssignMultiply(_, lhs, rhs) => Some(lower_compound_assignment(
            lhs,
            rhs,
            ctx,
            instructions,
            BinaryOperator::Mul,
        )),
        Expression::AssignDivide(_, lhs, rhs) => Some(lower_compound_assignment(
            lhs,
            rhs,
            ctx,
            instructions,
            BinaryOperator::Div,
        )),
        Expression::AssignModulo(_, lhs, rhs) => Some(lower_compound_assignment(
            lhs,
            rhs,
            ctx,
            instructions,
            BinaryOperator::Mod,
        )),
        Expression::Assign(_, lhs, rhs) => {
            // An assignment used as an expression yields the assigned
            // value. Statement lowering calls lower_assignment directly.
            // Never re-evaluate an indexed lvalue or its RHS for the result.
            if matches!(lhs.as_ref(), Expression::Variable(_)) {
                lower_assignment(lhs, rhs, ctx, instructions);
                return Some(lower_expression(lhs, ctx, instructions));
            }
            if matches!(lhs.as_ref(), Expression::List(..)) {
                ctx.record_error("tuple assignment cannot be used as a value");
                return Some(false);
            }
            let ty = infer_type_from_expression(lhs, ctx);
            if !ty
                .as_ref()
                .is_some_and(|t| try_lower_bytesn_literal_canonical(rhs, t, ctx, instructions))
                && !lower_expression(rhs, ctx, instructions)
            {
                return Some(false);
            }
            let name = format!("#assignment:{}", ctx.next_label());
            let saved = ctx.allocate_local(name.clone(), ty);
            instructions.push(Instruction::StoreLocal(saved));
            let value = Expression::Variable(Identifier {
                loc: solang_parser::pt::Loc::Implicit,
                name,
            });
            lower_assignment(lhs, &value, ctx, instructions);
            instructions.push(Instruction::LoadLocal(saved));
            Some(true)
        }
        Expression::PostIncrement(_, inner) => {
            Some(lower_post_inc_dec(inner, ctx, instructions, true))
        }
        Expression::PostDecrement(_, inner) => {
            Some(lower_post_inc_dec(inner, ctx, instructions, false))
        }
        Expression::PreIncrement(_, inner) => {
            Some(lower_pre_inc_dec(inner, ctx, instructions, true))
        }
        Expression::PreDecrement(_, inner) => {
            Some(lower_pre_inc_dec(inner, ctx, instructions, false))
        }
        Expression::Delete(_, target) => Some(lower_delete(target, ctx, instructions)),
        _ => None,
    }
}

pub(crate) fn lower_delete(
    target: &Expression,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> bool {
    // Storage delete: reset to the storage-default value.
    if let Some(reference) = resolve_storage_reference(target, ctx) {
        if !ctx.ensure_state_writable(reference.state_index) {
            return false;
        }

        // Solidity allows `delete` on mappings, but it cannot clear all keys; treat as a no-op.
        if matches!(reference.value_type, ValueType::Mapping { .. }) {
            instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                BigInt::zero(),
            )));
            return true;
        }

        // Whole-array delete (`delete arr;` / `delete m[k];` where the value
        // is an array). Solidity requires every element to be reset to its
        // default — writing only the base (length) slot leaves the per-index
        // slots `keccak256(serialize(i) || base)` fully readable. For
        // fixed-size `T[N]` arrays the bounds guard uses the compile-time
        // constant N (never the base slot), so without the element-clearing
        // loop every `arr[i]` read returns the pre-delete value.
        if matches!(reference.value_type, ValueType::Array(_)) {
            if let Some(dims) = storage_reference_fixed_array_dims(&reference, ctx) {
                if lower_delete_storage_fixed_array(&reference, &dims, ctx, instructions) {
                    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                        BigInt::zero(),
                    )));
                    return true;
                }
            }
            if reference.field_path.is_empty()
                && reference.trailing_key_expressions.is_empty()
                && lower_delete_storage_array(&reference, ctx, instructions)
            {
                instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                    BigInt::zero(),
                )));
                return true;
            }
        }

        push_default_for_storage_value_type(&reference.value_type, ctx, instructions);
        if !emit_storage_store(&reference, ctx, instructions) {
            instructions.push(Instruction::Drop(ValueType::Any));
        }

        // `delete` is a statement-only expression in Solidity; return a placeholder value so
        // expression statements can safely DROP it without underflowing.
        instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
            BigInt::zero(),
        )));
        return true;
    }

    // Local/state variable delete.
    if let Expression::Variable(identifier) = target {
        if let Some(local_index) = ctx.resolve_local(&identifier.name) {
            let fixed_dims = ctx.local_fixed_dims.get(&local_index).cloned();
            if let Some(value_type) = ctx.local_type(local_index).cloned() {
                if let (Some(dims), ValueType::Array(inner)) = (fixed_dims, &value_type) {
                    // A fixed-size local array keeps its compile-time length:
                    // `delete a` zeroes each element in place, matching solc.
                    // Storing the default `NEWARRAY 0` made every later
                    // `a[i]` / `a.length` fault or read the wrong length.
                    let leaf = strip_array_wrappers(inner);
                    push_default_for_fixed_array(&dims, &leaf, ctx, instructions);
                } else {
                    push_default_for_value_type(&value_type, ctx, instructions);
                }
            } else {
                instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                    BigInt::zero(),
                )));
            }
            ctx.clear_call_data_local(local_index);
            instructions.push(Instruction::StoreLocal(local_index));
            instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                BigInt::zero(),
            )));
            return true;
        }

        if let Some(state_index) = ctx.state_index_map.get(&identifier.name).copied() {
            if !ctx.ensure_state_writable(state_index) {
                return false;
            }

            if let Some(state_type) = ctx.state_type(state_index).cloned() {
                if matches!(state_type, ValueType::Mapping { .. }) {
                    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                        BigInt::zero(),
                    )));
                    return true;
                }

                if matches!(state_type, ValueType::Struct { .. }) {
                    let reference = StorageReference {
                        transparent: false,
                        state_index,
                        key_expressions: Vec::new(),
                        key_types: Vec::new(),
                        value_type: state_type.clone(),
                        field_path: Vec::new(),
                        trailing_key_expressions: Vec::new(),
                        trailing_key_types: Vec::new(),
                    };

                    push_default_for_storage_value_type(&reference.value_type, ctx, instructions);
                    if !emit_storage_store(&reference, ctx, instructions) {
                        instructions.push(Instruction::Drop(ValueType::Any));
                    }
                    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                        BigInt::zero(),
                    )));
                    return true;
                }

                push_default_for_storage_value_type(&state_type, ctx, instructions);
                instructions.push(Instruction::StoreState(state_index));
                instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                    BigInt::zero(),
                )));
                return true;
            }
        }
    }

    // Storage `bytes` element delete: `delete b[i]` / `delete m[k][i]` /
    // `delete s.b[i]` zeroes that byte in place (bounds-checked Panic(0x32)).
    // Must precede the memory-array branch: the receiver is `bytes` (not
    // `ValueType::Array`), so without this it fell to the no-op fallback.
    if let Expression::ArraySubscript(_, array, Some(index)) = target {
        if let Some(reference) = storage_argument(array, ctx) {
            if matches!(
                reference.value_type,
                ValueType::ByteArray { fixed_len: None }
            ) {
                if let Some(element_target) =
                    begin_storage_bytes_element_target(&reference, index, ctx, instructions)
                {
                    let ok = emit_storage_bytes_element_splice(
                        &element_target,
                        ctx,
                        instructions,
                        |_ctx, instructions| {
                            instructions.push(Instruction::PushLiteral(
                                LiteralValue::ByteArray(vec![0u8]),
                            ));
                            true
                        },
                    );
                    if ok {
                        instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                            BigInt::zero(),
                        )));
                        return true;
                    }
                }
                instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                    BigInt::zero(),
                )));
                return true;
            }
        }
    }

    // Memory array element delete: `delete arr[i]`.
    if let Expression::ArraySubscript(_, array, Some(index)) = target {
        if let Some(ValueType::Array(element_type)) = infer_type_from_expression(array, ctx) {
            let element_dims = remaining_fixed_array_dims(array, ctx);
            let tmp_id = ctx.next_label();
            let array_local = ctx.allocate_local(format!("__delete_arr_{tmp_id}"), None);
            let index_local = ctx.allocate_local(format!("__delete_idx_{tmp_id}"), None);

            if !lower_expression(array, ctx, instructions) {
                return false;
            }
            instructions.push(Instruction::StoreLocal(array_local));

            if !lower_expression(index, ctx, instructions) {
                return false;
            }
            instructions.push(Instruction::StoreLocal(index_local));

            instructions.push(Instruction::LoadLocal(array_local));
            instructions.push(Instruction::LoadLocal(index_local));
            if let (Some(dims), ValueType::Array(inner)) =
                (element_dims, element_type.as_ref())
            {
                // Deleting an element that is itself a fixed-size array
                // (`delete a[0]` on `uint256[2][2]`) must zero the inner
                // elements in place, not replace the slot with an empty array.
                let leaf = strip_array_wrappers(inner);
                push_default_for_fixed_array(&dims, &leaf, ctx, instructions);
            } else {
                push_default_for_value_type(element_type.as_ref(), ctx, instructions);
            }
            instructions.push(Instruction::ArraySet);
            instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                BigInt::zero(),
            )));
            return true;
        }
    }

    // Memory struct field delete: `delete tmp.field`.
    if let Expression::MemberAccess(_, inner, member) = target {
        if let Expression::Variable(base) = inner.as_ref() {
            if let Some(local_index) = ctx.resolve_local(&base.name) {
                if let Some(ValueType::Struct { name, fields }) =
                    infer_type_from_expression(inner, ctx)
                {
                    if let Some((field_index, field)) = fields
                        .iter()
                        .enumerate()
                        .find(|(_, field)| field.name == member.name)
                    {
                        instructions.push(Instruction::LoadLocal(local_index));
                        instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                            BigInt::from(field_index as u64),
                        )));
                        let fixed_dims = ctx.struct_field_fixed_dims(&name, &field.name);
                        if let (Some(dims), ValueType::Array(inner)) =
                            (fixed_dims, &field.ty)
                        {
                            // `delete s.b` for a `T[N] b` field resets every
                            // element but keeps the declared length.
                            let leaf = strip_array_wrappers(inner);
                            push_default_for_fixed_array(&dims, &leaf, ctx, instructions);
                        } else {
                            push_default_for_value_type(&field.ty, ctx, instructions);
                        }
                        instructions.push(Instruction::ArraySet);
                        instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                            BigInt::zero(),
                        )));
                        return true;
                    }
                }
            }
        }
    }

    // Compatibility fallback for unsupported `delete` shapes:
    // preserve control flow by treating as a no-op.
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::zero(),
    )));
    true
}

/// Strip every `ValueType::Array` wrapper, returning the element leaf type.
/// `ValueType::Array` collapses `T[N]` and `T[]`, so fixed bounds live in the
/// lowering context and the leaf is all that remains in the value type.
fn strip_array_wrappers(mut ty: &ValueType) -> ValueType {
    while let ValueType::Array(inner) = ty {
        ty = inner.as_ref();
    }
    ty.clone()
}

/// Declared fixed-array dimensions of the value denoted by `expr`, outermost
/// first. Returns `None` when the shape is not statically known.
fn memory_fixed_array_dims(
    expr: &Expression,
    ctx: &LoweringContext,
) -> Option<Vec<usize>> {
    match expr {
        Expression::Variable(identifier) => ctx
            .fixed_array_dims_for_name(&identifier.name)
            .map(<[usize]>::to_vec),
        // `a[i]` drops the outermost dimension of `a`.
        Expression::ArraySubscript(_, inner, _) => remaining_fixed_array_dims(inner, ctx),
        Expression::MemberAccess(_, inner, member) => {
            let ValueType::Struct { name, .. } = infer_type_from_expression(inner, ctx)? else {
                return None;
            };
            ctx.struct_field_fixed_dims(&name, &member.name)
        }
        Expression::Parenthesis(_, inner) => memory_fixed_array_dims(inner, ctx),
        _ => None,
    }
}

/// Fixed-array dimensions remaining after one subscript on `expr` (the dims of
/// `expr[i]`). `None` when the result is a scalar or dynamic array.
fn remaining_fixed_array_dims(
    expr: &Expression,
    ctx: &LoweringContext,
) -> Option<Vec<usize>> {
    let dims = memory_fixed_array_dims(expr, ctx)?;
    if dims.len() > 1 {
        Some(dims[1..].to_vec())
    } else {
        None
    }
}

/// Declared fixed-array dimensions (outermost first) of the array value a
/// resolved storage reference currently denotes. `ValueType::Array` collapses
/// `T[N]` and `T[]`, so the bounds come from declaration metadata:
///   * field-path references read the owning struct's field metadata (minus
///     any trailing subscripts into the field's own array layers);
///   * root/mapping references walk the declared state type string together
///     with the consumed key chain, peeling mappings and array layers until
///     the remaining type string is a fixed-size array type.
/// Returns `None` for dynamic arrays and shapes whose declaration metadata is
/// not available (callers keep the legacy path).
pub(crate) fn storage_reference_fixed_array_dims(
    reference: &StorageReference,
    ctx: &LoweringContext,
) -> Option<Vec<usize>> {
    if !matches!(reference.value_type, ValueType::Array(_)) {
        return None;
    }
    if !reference.field_path.is_empty() {
        let mut current = ctx.state_type(reference.state_index)?.clone();
        let mut consumed_keys = 0usize;
        let mut last_field_dims = None;
        for field in &reference.field_path {
            if field.key.after_keys > reference.key_expressions.len() {
                return None;
            }
            while consumed_keys < field.key.after_keys {
                current = match current {
                    ValueType::Mapping { value, .. } => *value,
                    ValueType::Array(element) => *element,
                    _ => return None,
                };
                consumed_keys += 1;
            }
            let ValueType::Struct { name, fields } = &current else {
                return None;
            };
            let struct_field = fields
                .iter()
                .find(|candidate| candidate.key == field.key.key)?;
            last_field_dims = ctx.struct_field_fixed_dims(name, &struct_field.name);
            current = struct_field.ty.clone();
        }
        while consumed_keys < reference.key_expressions.len() {
            current = match current {
                ValueType::Mapping { value, .. } => *value,
                ValueType::Array(element) => *element,
                _ => return None,
            };
            consumed_keys += 1;
        }
        let dims = last_field_dims?;
        let trailing = reference.trailing_key_expressions.len();
        if trailing == 0 {
            return Some(dims);
        }
        if trailing >= dims.len() || !matches!(current, ValueType::Array(_)) {
            return None;
        }
        return Some(dims[trailing..].to_vec());
    }

    let mut current = ctx.state_type(reference.state_index)?.clone();
    let mut type_str = ctx.state_metadata(reference.state_index)?.ty.trim().to_string();
    for _ in 0..reference.key_expressions.len() {
        match current {
            ValueType::Mapping { value, .. } => {
                type_str = mapping_value_type_str(&type_str)?;
                current = *value;
            }
            ValueType::Array(element) => {
                type_str = strip_outer_array_type_layer(&type_str)?;
                current = *element;
            }
            _ => return None,
        }
    }
    if !matches!(current, ValueType::Array(_)) {
        return None;
    }
    let (dims, _) = parse_fixed_array_dim_string_with_leaf(&type_str)?;
    Some(dims)
}

fn strip_outer_array_type_layer(ty: &str) -> Option<String> {
    let trimmed = ty.trim_end();
    if !trimmed.ends_with(']') {
        return None;
    }
    let open = trimmed.rfind('[')?;
    Some(trimmed[..open].trim_end().to_string())
}

/// Evaluate a reference's subscript expressions once into locals and replace
/// them with variable loads, so a per-element clear loop reuses the values
/// without repeating side effects.
fn capture_delete_key_locals(
    expressions: &mut Vec<Expression>,
    types: &[ValueType],
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> bool {
    let tmp_id = ctx.next_label();
    for (index, expr) in expressions.iter_mut().enumerate() {
        let key_ty = types.get(index).cloned();
        let canonical = key_ty.as_ref().is_some_and(|ty| {
            try_lower_bytesn_literal_canonical(expr, ty, ctx, instructions)
        });
        if !canonical && !lower_expression(expr, ctx, instructions) {
            return false;
        }
        let name = format!("__delete_fixed_key_{tmp_id}_{index}");
        let local = ctx.allocate_local(name.clone(), key_ty);
        instructions.push(Instruction::StoreLocal(local));
        *expr = Expression::Variable(Identifier {
            loc: solang_parser::pt::Loc::Implicit,
            name,
        });
    }
    true
}

/// Clear every leaf cell of a fixed-size storage array denoted by
/// `reference`. Storage fixed arrays keep elements at chained hashed slots
/// `keccak256(serialize(index_i) || slot)` with no length slot, so each
/// coordinate tuple is materialised as a concrete reference and stored with
/// the same per-element path the normal write lowering produces (including
/// struct-field and nested-array shapes).
fn lower_delete_storage_fixed_array(
    reference: &StorageReference,
    dims: &[usize],
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> bool {
    if dims.is_empty() {
        return false;
    }
    let total = dims
        .iter()
        .try_fold(1usize, |acc, dim| acc.checked_mul(*dim));
    if !matches!(total, Some(1..=MAX_FIXED_ARRAY_LEAVES)) {
        return false;
    }
    let leaf = strip_array_wrappers(&reference.value_type);
    if matches!(leaf, ValueType::Mapping { .. } | ValueType::Any) {
        return false;
    }
    let mut base = reference.clone();
    if !capture_delete_key_locals(
        &mut base.key_expressions,
        &base.key_types,
        ctx,
        instructions,
    ) {
        return false;
    }
    if !capture_delete_key_locals(
        &mut base.trailing_key_expressions,
        &base.trailing_key_types,
        ctx,
        instructions,
    ) {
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
        let name = format!("__delete_fixed_idx_{tmp_id}_{level}");
        let local = ctx.allocate_local(name.clone(), Some(uint256.clone()));
        coord_names.push(name);
        coord_locals.push(local);
    }
    let field_path_empty = base.field_path.is_empty();
    emit_delete_fixed_array_level(
        &base,
        dims,
        0,
        &coord_names,
        &coord_locals,
        field_path_empty,
        &leaf,
        &uint256,
        ctx,
        instructions,
    )
}

#[allow(clippy::too_many_arguments)]
fn emit_delete_fixed_array_level(
    base: &StorageReference,
    dims: &[usize],
    level: usize,
    coord_names: &[String],
    coord_locals: &[usize],
    field_path_empty: bool,
    leaf: &ValueType,
    uint256: &ValueType,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> bool {
    if level == dims.len() {
        let mut cell = base.clone();
        cell.value_type = leaf.clone();
        for name in coord_names {
            let expr = Expression::Variable(Identifier {
                loc: solang_parser::pt::Loc::Implicit,
                name: name.clone(),
            });
            if field_path_empty {
                cell.key_expressions.push(expr);
                cell.key_types.push(uint256.clone());
            } else {
                cell.trailing_key_expressions.push(expr);
                cell.trailing_key_types.push(uint256.clone());
            }
        }
        push_default_for_storage_value_type(&cell.value_type, ctx, instructions);
        if !emit_storage_store(&cell, ctx, instructions) {
            instructions.push(Instruction::Drop(ValueType::Any));
            return false;
        }
        return true;
    }
    let loop_label = ctx.next_label();
    let end_label = ctx.next_label();
    // Reset this level's counter on every entry so nested loops restart
    // their inner coordinates for each outer step.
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
    if !emit_delete_fixed_array_level(
        base,
        dims,
        level + 1,
        coord_names,
        coord_locals,
        field_path_empty,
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

/// Lower `delete arr;` for a storage-backed array (top-level state variable
/// or `m[k]` mapping value) by clearing every element slot, mirroring the
/// shrink loop in `lower_storage_array_assign_from_memory`
/// (src/ir/statements/assignments/lower_assignment.rs):
///
///   * fixed-size `T[N]` state arrays — the bound is the compile-time `N`
///     parsed from the declared type string (same parse as Task #199's
///     `StorageArrayBound::FixedSizeKnown`); these arrays have no length
///     slot, so no base-slot write is needed (or possible).
///   * dynamic `T[]` arrays — the old length is read from the base slot
///     BEFORE it is zeroed, each element slot is reset to the element
///     default, then the base (length) slot is set to 0.
///
/// Returns `false` (without emitting the clear loop) for element types whose
/// defaults are not directly storable via a raw `Storage.Put` (structs,
/// mappings, `Any`); the caller then falls back to the legacy base-slot-only
/// write so behaviour for those shapes is unchanged.
pub(crate) fn lower_delete_storage_array(
    reference: &StorageReference,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> bool {
    let element_type = match &reference.value_type {
        ValueType::Array(element) => (**element).clone(),
        _ => return false,
    };
    // Mapping/Any element defaults are `Null` — a raw Put would fault on real
    // Neo N3 — so leave those on the legacy base-slot-only path. Struct elements
    // ARE cleared (below) via `StoreStructArrayElement` so the per-field slots a
    // `push` wrote are actually zeroed; without it `delete ps` left every
    // `ps[i].field` readable (length-0 array but live field slots), because
    // `ps[i].field` reads through `LoadStructField` and skips the array bounds
    // guard.
    if matches!(element_type, ValueType::Mapping { .. } | ValueType::Any) {
        return false;
    }

    let uint256 = ValueType::Integer {
        signed: false,
        bits: 256,
    };
    let tmp_id = ctx.next_label();

    // Evaluate any outer mapping/array keys once (left-to-right, Solidity
    // order) so the per-element loop can re-push them without re-running
    // side effects.
    let mut key_locals: Vec<usize> = Vec::new();
    for (index, expr) in reference.key_expressions.iter().enumerate() {
        let local = ctx.allocate_local(
            format!("__delete_sarr_key_{tmp_id}_{index}"),
            reference.key_types.get(index).cloned(),
        );
        if !lower_expression(expr, ctx, instructions) {
            return false;
        }
        instructions.push(Instruction::StoreLocal(local));
        key_locals.push(local);
    }

    // Bound: compile-time N for a fixed-size `T[N]` state array (only
    // detectable on the direct state-variable shape — the declared type
    // string ends with `[N]`), otherwise the dynamic length read from the
    // base slot. The read MUST happen before the base slot is zeroed.
    let is_fixed_size = reference.key_expressions.is_empty()
        && ctx
            .state_metadata(reference.state_index)
            .map(|meta| meta.ty.clone())
            .and_then(|ty| extract_fixed_array_bound_at_depth(&ty, 0))
            .is_some();
    let len_local =
        ctx.allocate_local(format!("__delete_sarr_len_{tmp_id}"), Some(uint256.clone()));
    if is_fixed_size {
        let bound = ctx
            .state_metadata(reference.state_index)
            .map(|meta| meta.ty.clone())
            .and_then(|ty| extract_fixed_array_bound_at_depth(&ty, 0))
            .unwrap_or(0);
        instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
            BigInt::from(bound),
        )));
    } else if reference.key_expressions.is_empty() {
        // Dynamic state-var array: length lives at LoadState(state_index).
        instructions.push(Instruction::LoadState(reference.state_index));
    } else {
        // Mapping-of-dynamic-array: length lives at the mapping head slot.
        for local in key_locals.iter().rev() {
            instructions.push(Instruction::LoadLocal(*local));
        }
        instructions.push(Instruction::LoadMappingElement {
            state_index: reference.state_index,
            key_types: reference.key_types.clone(),
        });
    }
    instructions.push(Instruction::StoreLocal(len_local));

    // Clear loop: for (i = 0; i < len; i++) { arr[i] = default; }
    let mut element_key_types = reference.key_types.clone();
    element_key_types.push(uint256.clone());
    let cond_label = ctx.next_label();
    let end_label = ctx.next_label();
    let idx_local =
        ctx.allocate_local(format!("__delete_sarr_idx_{tmp_id}"), Some(uint256.clone()));
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::zero(),
    )));
    instructions.push(Instruction::StoreLocal(idx_local));

    instructions.push(Instruction::Label(cond_label));
    instructions.push(Instruction::LoadLocal(idx_local));
    instructions.push(Instruction::LoadLocal(len_local));
    instructions.push(Instruction::BinaryOp(BinaryOperator::Lt));
    // IR JumpIf branches when the condition is FALSE: exit once idx >= len.
    instructions.push(Instruction::JumpIf { target: end_label });

    push_default_for_value_type(&element_type, ctx, instructions);
    // Keys are pushed deepest-first (the bytecode slot-hash helper expects
    // the outermost key on top once the base slot is pushed).
    instructions.push(Instruction::LoadLocal(idx_local));
    for local in key_locals.iter().rev() {
        instructions.push(Instruction::LoadLocal(*local));
    }
    if matches!(element_type, ValueType::Struct { .. }) {
        // Struct elements use the per-field layout `push` wrote (the array index
        // is consumed by the instruction, so `key_types` is the OUTER keys only
        // and `field_keys` is empty — matching the push path in
        // `storage_reference.rs` / `state_var.rs`).
        instructions.push(Instruction::StoreStructArrayElement {
            state_index: reference.state_index,
            key_types: reference.key_types.clone(),
            field_keys: Vec::new(),
            element_type: element_type.clone(),
        });
    } else if matches!(element_type, ValueType::Array(_)) {
        instructions.push(Instruction::StoreArrayDeepCopy {
            state_index: reference.state_index,
            key_types: element_key_types.clone(),
        });
    } else {
        instructions.push(Instruction::StoreMappingElement {
            state_index: reference.state_index,
            key_types: element_key_types.clone(),
        });
    }

    instructions.push(Instruction::LoadLocal(idx_local));
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::one(),
    )));
    instructions.push(Instruction::BinaryOp(BinaryOperator::Add));
    instructions.push(Instruction::StoreLocal(idx_local));
    instructions.push(Instruction::Jump { target: cond_label });
    instructions.push(Instruction::Label(end_label));

    // Dynamic arrays: zero the base (length) slot. Fixed-size arrays have no
    // length slot — leave the never-read base slot untouched.
    if !is_fixed_size {
        instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
            BigInt::zero(),
        )));
        for local in key_locals.iter().rev() {
            instructions.push(Instruction::LoadLocal(*local));
        }
        instructions.push(Instruction::StoreMappingElement {
            state_index: reference.state_index,
            key_types: reference.key_types.clone(),
        });
    }

    true
}
