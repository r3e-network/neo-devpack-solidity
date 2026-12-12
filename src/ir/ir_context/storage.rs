use super::*;

/// A storage pointer captures its indexes at the binding site. Replaying
/// the original expression on every access repeats side effects and lets
/// a helper's parameter accidentally shadow a caller's key.
pub(crate) fn capture_storage_keys(
    reference: &mut StorageReference,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> bool {
    let keys = reference
        .key_expressions
        .iter_mut()
        .zip(&reference.key_types)
        .chain(
            reference
                .trailing_key_expressions
                .iter_mut()
                .zip(&reference.trailing_key_types),
        );
    for (expr, ty) in keys {
        if matches!(expr, Expression::Variable(id) if id.name.starts_with("#slot:")) {
            continue;
        }
        if !try_lower_bytesn_literal_canonical(expr, ty, ctx, instructions)
            && !lower_expression(expr, ctx, instructions)
        {
            ctx.record_error("could not evaluate storage pointer index");
            return false;
        }
        let name = format!("#slot:{}", ctx.next_label());
        let slot = ctx.allocate_local(name.clone(), Some(ty.clone()));
        instructions.push(Instruction::StoreLocal(slot));
        *expr = Expression::Variable(Identifier {
            loc: solang_parser::pt::Loc::Implicit,
            name,
        });
    }
    true
}

pub(crate) fn resolve_storage_reference(
    expression: &Expression,
    ctx: &LoweringContext,
) -> Option<StorageReference> {
    if let Some(mapping) = resolve_mapping_access(expression, ctx) {
        return Some(mapping.to_storage_reference());
    }
    if let Expression::FunctionCall(_, func, args) = expression {
        if let Some(view) = resolve_slot_call(func, args, ctx) {
            return Some(view);
        }
    }

    match expression {
        Expression::FunctionCall(_, func, args) => {
            let Expression::Variable(id) = func.as_ref() else {
                return None;
            };
            let name = resolve_library_call(&id.name, None, args, ctx)?;
            let projection = ctx.storage_pointer_returning_fns.get(&name)?;
            // The root is resolved in the callee, even if the caller has
            // a local with the same name. Only keys belong to the caller.
            let state_index = *ctx.state_index_map.get(&projection.root)?;
            let mut base =
                StorageReference::root(state_index, ctx.state_type(state_index)?.clone());
            let mut keys = args.iter();
            for step in &projection.steps {
                match step {
                    StorageStep::Index => base.select_index(keys.next()?)?,
                    StorageStep::Field(name) => {
                        let field = find_struct_field(&base.value_type, name)?;
                        base.select_field(field.key, field.ty.clone());
                    }
                }
            }
            Some(base)
        }
        Expression::Variable(identifier) => {
            if let Some(alias) = ctx.storage_alias(&identifier.name).cloned() {
                return Some(alias);
            }

            // Treat struct-typed state variables as storage references so that:
            // - field accesses (`stateStruct.field`) load from storage slots; and
            // - whole-struct assignments (`stateStruct = StructName({...})`) can be lowered
            //   into per-field stores.
            //
            // Task #117: also recognize Array- and Mapping-typed state variables as
            // storage reference bases so that `T[] storage a = arr;` can register a
            // symbolic handle to `arr`. Subsequent `a[idx] = v` / `a[idx]` reads then
            // walk the `ArraySubscript` branch below and land on the same
            // `StoreMappingElement` / `LoadMappingElement` path that `arr[idx] = v`
            // uses — the storage pointer aliases the backing slot instead of
            // copying the array contents.
            let state_index = *ctx.state_index_map.get(&identifier.name)?;
            let state_type = ctx.state_type(state_index)?;
            if matches!(
                state_type,
                ValueType::Struct { .. } | ValueType::Array(_) | ValueType::Mapping { .. }
            ) {
                Some(StorageReference::root(state_index, state_type.clone()))
            } else {
                None
            }
        }
        Expression::MemberAccess(_, inner, member) => {
            let mut base = resolve_storage_reference(inner, ctx)?;
            let field = find_struct_field(&base.value_type, &member.name)?;
            base.select_field(field.key, field.ty.clone());
            Some(base)
        }
        Expression::ArraySubscript(_, inner, Some(index_expr)) => {
            // Task #82: `slots[k].balances[a]` and similar nested-mapping-in-struct chains.
            // The inner must already resolve into a struct field (or nested mapping) whose
            // current value_type is a mapping or array. Extend the trailing-key chain.
            //
            // Task #117: when the base has no field_path yet (e.g. a storage-pointer
            // alias to a top-level array or mapping, `T[] storage a = arr; a[idx]`),
            // the index belongs in the PRIMARY key chain — it is semantically the
            // same slot key that a direct `arr[idx]` access produces. Putting it in
            // `trailing_key_expressions` would only be honoured by the
            // `StoreStructFieldMappingElement` branch, which never fires without a
            // field_path, so the index would be silently dropped.
            let mut base = resolve_storage_reference(inner, ctx)?;
            base.select_index(index_expr)?;
            Some(base)
        }
        _ => None,
    }
}

pub(crate) fn emit_storage_load(
    reference: &StorageReference,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> bool {
    let tmp_id = ctx.next_label();
    if let Some(inner) = reference.unwrapped_slot() {
        let slot = ctx.allocate_local(
            format!("#view:{tmp_id}"),
            Some(reference.value_type.clone()),
        );
        instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
            BigInt::one(),
        )));
        instructions.push(Instruction::NewArray {
            element_type: ValueType::Any,
        });
        instructions.push(Instruction::StoreLocal(slot));
        instructions.push(Instruction::LoadLocal(slot));
        instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
            BigInt::zero(),
        )));
        if !emit_storage_load(&inner, ctx, instructions) {
            return false;
        }
        instructions.push(Instruction::ArraySet);
        instructions.push(Instruction::LoadLocal(slot));
        return true;
    }
    if reference.key_types.is_empty()
        && reference.field_path.is_empty()
        && matches!(
            reference.value_type,
            ValueType::String | ValueType::ByteArray { fixed_len: None }
        )
    {
        instructions.push(Instruction::LoadState(reference.state_index));
        return true;
    }

    // Evaluate mapping/array keys left-to-right (Solidity semantics) and store them so we can
    // push them in the stack order required by the storage slot hashing routine.
    let mut key_locals: Vec<usize> = Vec::new();
    for (index, expr) in reference.key_expressions.iter().enumerate() {
        let key_ty = reference.key_types.get(index).cloned();
        let local = ctx.allocate_local(format!("__storage_key_{tmp_id}_{index}"), key_ty.clone());
        // Canonicalize an integer-backed bytesN literal key to its full-width
        // big-endian ByteString so it hashes to the SAME storage slot as a
        // runtime bytesN key of the same value. Without this, `m[0x..01]` pushes
        // an Integer that serializes to a short little-endian ByteString and
        // keccaks to a DIFFERENT slot than a `bytes32` param key, silently
        // reading/writing the wrong entry on a real node (the simulator masks
        // it). Address keys are not integer-backed, so they are unaffected.
        let canon = key_ty
            .as_ref()
            .is_some_and(|ty| try_lower_bytesn_literal_canonical(expr, ty, ctx, instructions));
        if !canon && !lower_expression(expr, ctx, instructions) {
            return false;
        }
        instructions.push(Instruction::StoreLocal(local));
        key_locals.push(local);
    }

    // Task #82: evaluate trailing (inner-mapping) keys also left-to-right.
    let mut trailing_locals: Vec<usize> = Vec::new();
    for (index, expr) in reference.trailing_key_expressions.iter().enumerate() {
        let trail_ty = reference.trailing_key_types.get(index).cloned();
        let local = ctx.allocate_local(
            format!("__storage_trail_{tmp_id}_{index}"),
            trail_ty.clone(),
        );
        // Same bytesN-literal-key canonicalization as the outer keys above, so an
        // inner-mapping literal bytesN key hashes to the runtime key's slot.
        let canon = trail_ty
            .as_ref()
            .is_some_and(|ty| try_lower_bytesn_literal_canonical(expr, ty, ctx, instructions));
        if !canon && !lower_expression(expr, ctx, instructions) {
            return false;
        }
        instructions.push(Instruction::StoreLocal(local));
        trailing_locals.push(local);
    }

    let push_keys_for_slot = |instructions: &mut Vec<Instruction>| {
        // The bytecode emission expects keys in reverse order (deepest key first), with the
        // outer-most key closest to the top of the stack when the base slot is pushed.
        for local in key_locals.iter().rev() {
            instructions.push(Instruction::LoadLocal(*local));
        }
    };
    let push_trailing_keys_for_slot = |instructions: &mut Vec<Instruction>| {
        for local in trailing_locals.iter().rev() {
            instructions.push(Instruction::LoadLocal(*local));
        }
    };

    // Structs occupy separate field slots even after a field subscript.
    // after_keys preserves each field's place in the combined key path.
    if matches!(reference.value_type, ValueType::Struct { .. }) {
        push_trailing_keys_for_slot(instructions);
        push_keys_for_slot(instructions);
        let mut key_types = reference.key_types.clone();
        key_types.extend_from_slice(&reference.trailing_key_types);
        instructions.push(Instruction::LoadStructField {
            state_index: reference.state_index,
            key_types,
            field_keys: reference.field_keys(),
            field_type: reference.value_type.clone(),
        });
        return true;
    }

    // Task #82: nested mapping inside struct field — `slots[k].balances[a]`.
    if !reference.trailing_key_expressions.is_empty() && !reference.field_path.is_empty() {
        let field_keys = reference.field_keys();
        push_trailing_keys_for_slot(instructions);
        push_keys_for_slot(instructions);
        instructions.push(Instruction::LoadStructFieldMappingElement {
            state_index: reference.state_index,
            key_types: reference.key_types.clone(),
            field_keys,
            trailing_key_types: reference.trailing_key_types.clone(),
            value_type: reference.value_type.clone(),
        });
        return true;
    }

    if let Some(field) = reference.field_path.last() {
        let field_keys = reference.field_keys();
        push_keys_for_slot(instructions);
        instructions.push(Instruction::LoadStructField {
            state_index: reference.state_index,
            key_types: reference.key_types.clone(),
            field_keys,
            field_type: field.ty.clone(),
        });
        return true;
    }

    push_keys_for_slot(instructions);
    instructions.push(Instruction::LoadMappingElement {
        state_index: reference.state_index,
        key_types: reference.key_types.clone(),
    });
    true
}

pub(crate) fn emit_storage_store(
    reference: &StorageReference,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> bool {
    let tmp_id = ctx.next_label();
    if let Some(inner) = reference.unwrapped_slot() {
        instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
            BigInt::zero(),
        )));
        instructions.push(Instruction::ArrayGet);
        return emit_storage_store(&inner, ctx, instructions);
    }
    if reference.key_types.is_empty()
        && reference.field_path.is_empty()
        && matches!(
            reference.value_type,
            ValueType::String | ValueType::ByteArray { fixed_len: None }
        )
    {
        instructions.push(Instruction::StoreState(reference.state_index));
        return true;
    }

    // Evaluate mapping/array keys left-to-right and store them in locals so we can re-push them
    // in the correct order for slot hashing.
    let mut key_locals: Vec<usize> = Vec::new();
    for (index, expr) in reference.key_expressions.iter().enumerate() {
        let key_ty = reference.key_types.get(index).cloned();
        let local = ctx.allocate_local(format!("__storage_key_{tmp_id}_{index}"), key_ty.clone());
        // Canonicalize an integer-backed bytesN literal key to its full-width
        // big-endian ByteString so it hashes to the SAME storage slot as a
        // runtime bytesN key of the same value. Without this, `m[0x..01]` pushes
        // an Integer that serializes to a short little-endian ByteString and
        // keccaks to a DIFFERENT slot than a `bytes32` param key, silently
        // reading/writing the wrong entry on a real node (the simulator masks
        // it). Address keys are not integer-backed, so they are unaffected.
        let canon = key_ty
            .as_ref()
            .is_some_and(|ty| try_lower_bytesn_literal_canonical(expr, ty, ctx, instructions));
        if !canon && !lower_expression(expr, ctx, instructions) {
            return false;
        }
        instructions.push(Instruction::StoreLocal(local));
        key_locals.push(local);
    }

    // Task #82: evaluate trailing (inner-mapping) keys also left-to-right.
    let mut trailing_locals: Vec<usize> = Vec::new();
    for (index, expr) in reference.trailing_key_expressions.iter().enumerate() {
        let trail_ty = reference.trailing_key_types.get(index).cloned();
        let local = ctx.allocate_local(
            format!("__storage_trail_{tmp_id}_{index}"),
            trail_ty.clone(),
        );
        // Same bytesN-literal-key canonicalization as the outer keys above, so an
        // inner-mapping literal bytesN key hashes to the runtime key's slot.
        let canon = trail_ty
            .as_ref()
            .is_some_and(|ty| try_lower_bytesn_literal_canonical(expr, ty, ctx, instructions));
        if !canon && !lower_expression(expr, ctx, instructions) {
            return false;
        }
        instructions.push(Instruction::StoreLocal(local));
        trailing_locals.push(local);
    }

    let push_keys_for_slot = |instructions: &mut Vec<Instruction>| {
        for local in key_locals.iter().rev() {
            instructions.push(Instruction::LoadLocal(*local));
        }
    };
    let push_trailing_keys_for_slot = |instructions: &mut Vec<Instruction>| {
        for local in trailing_locals.iter().rev() {
            instructions.push(Instruction::LoadLocal(*local));
        }
    };

    // Structs occupy separate field slots even after a field subscript.
    // after_keys preserves each field's place in the combined key path.
    if matches!(reference.value_type, ValueType::Struct { .. }) {
        push_trailing_keys_for_slot(instructions);
        push_keys_for_slot(instructions);
        let mut key_types = reference.key_types.clone();
        key_types.extend_from_slice(&reference.trailing_key_types);
        instructions.push(Instruction::StoreStructField {
            state_index: reference.state_index,
            key_types,
            field_keys: reference.field_keys(),
            field_type: reference.value_type.clone(),
        });
        return true;
    }

    // Task #82: nested mapping inside struct field — `slots[k].balances[a] = v`.
    if !reference.trailing_key_expressions.is_empty() && !reference.field_path.is_empty() {
        let field_keys = reference.field_keys();
        push_trailing_keys_for_slot(instructions);
        push_keys_for_slot(instructions);
        instructions.push(Instruction::StoreStructFieldMappingElement {
            state_index: reference.state_index,
            key_types: reference.key_types.clone(),
            field_keys,
            trailing_key_types: reference.trailing_key_types.clone(),
        });
        return true;
    }

    if let Some(field) = reference.field_path.last() {
        let field_keys = reference.field_keys();
        push_keys_for_slot(instructions);
        instructions.push(Instruction::StoreStructField {
            state_index: reference.state_index,
            key_types: reference.key_types.clone(),
            field_keys,
            field_type: field.ty.clone(),
        });
        return true;
    }

    push_keys_for_slot(instructions);
    instructions.push(Instruction::StoreMappingElement {
        state_index: reference.state_index,
        key_types: reference.key_types.clone(),
    });
    true
}

pub(crate) fn resolve_mapping_access<'a>(
    expression: &'a Expression,
    ctx: &LoweringContext,
) -> Option<MappingAccess<'a>> {
    let mut keys: Vec<&'a Expression> = Vec::new();
    let mut current = expression;

    loop {
        match current {
            Expression::ArraySubscript(_, inner, maybe_index) => {
                let index_expr = maybe_index.as_ref()?.as_ref();
                keys.insert(0, index_expr);
                current = inner;
            }
            Expression::Variable(identifier) => {
                // A bare variable without subscript keys is NOT a mapping access;
                // it should be handled as a plain state-variable load so that
                // `emit_load_state` (with proper null-coercion) is used.
                if keys.is_empty() {
                    return None;
                }

                if ctx.storage_alias(&identifier.name).is_some() {
                    return None;
                }
                let state_index = *ctx.state_index_map.get(&identifier.name)?;
                let mut current_type = ctx.state_type(state_index)?.clone();
                let mut key_types = Vec::with_capacity(keys.len());

                for _key_expr in &keys {
                    match current_type {
                        ValueType::Mapping { ref key, ref value } => {
                            key_types.push((**key).clone());
                            current_type = (**value).clone();
                        }
                        ValueType::Array(ref element) => {
                            // Storage arrays are lowered like mappings keyed by uint256 index.
                            key_types.push(ValueType::Integer {
                                signed: false,
                                bits: 256,
                            });
                            current_type = (**element).clone();
                        }
                        _ => return None,
                    }
                }

                return Some(MappingAccess {
                    state_index,
                    key_expressions: keys,
                    key_types,
                    value_type: current_type,
                });
            }
            _ => return None,
        }
    }
}
