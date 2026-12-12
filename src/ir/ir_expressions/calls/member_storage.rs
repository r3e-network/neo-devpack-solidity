use super::*;

/// Use the selected overload's body for all three call forms: x.f(y),
/// Lib.f(x, y), and f(x, y). Only a resolved storage slot can be aliased.
pub(super) fn try_inline_storage_call(
    neo_name: &str,
    receiver: Option<&Expression>,
    args: &[Expression],
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> Option<bool> {
    let body = ctx.library_storage_body(neo_name, args.len() + usize::from(receiver.is_some()))?;
    let arguments: Vec<_> = receiver.into_iter().chain(args).collect();
    if body.slot.is_some() {
        let reference = slot_view(body, &arguments, ctx)?;
        return Some(emit_storage_load(&reference, ctx, instructions));
    }
    // Resolve all pointers before emitting anything. If an argument is not
    // an lvalue we must leave the caller's stack untouched for diagnostics.
    let references = body
        .storage_indices
        .iter()
        .map(|&index| Some((index, storage_argument(arguments.get(index)?, ctx)?)))
        .collect::<Option<Vec<_>>>()?;
    let produces_value = !body.returns.is_empty();
    let ok = inline_library_storage_call(
        neo_name,
        body.clone(),
        references,
        &arguments,
        ctx,
        instructions,
    );
    Some(ok && produces_value)
}

/// Bind storage paths in the caller's evaluation order. Ordinary arguments
/// become value locals and returns jump to the inlined body's exit.
fn inline_library_storage_call(
    neo_name: &str,
    body_info: LibraryStorageBody,
    mut references: Vec<(usize, StorageReference)>,
    args: &[&Expression],
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> bool {
    // Step 1: evaluate args in the caller's scope (so `v` resolves to the
    // caller's parameter) and stash each value in a fresh temp local.
    let mut ok = true;
    let mut arg_temp_slots = Vec::with_capacity(args.len());
    for (index, arg) in args.iter().enumerate() {
        if let Some((_, reference)) = references.iter_mut().find(|(i, _)| *i == index) {
            if !capture_storage_keys(reference, ctx, instructions) {
                return false;
            }
            continue;
        }
        let param_type = body_info.value_param_types.get(index).cloned().flatten();
        let tmp = ctx.allocate_local(format!("#libarg:{index}"), param_type);
        if !lower_expression(arg, ctx, instructions) {
            ok = false;
        }
        instructions.push(Instruction::StoreLocal(tmp));
        arg_temp_slots.push((index, tmp));
    }

    // Only mark the body after evaluating arguments: f(x, f(y, z)) is
    // finite even though both calls resolve to the same helper.
    if !ctx.active_storage_helpers.insert(neo_name.to_owned()) {
        ctx.record_error(format!(
            "cannot inline recursive storage helper '{neo_name}'"
        ));
        return false;
    }

    let entry = ctx
        .forwarding
        .as_ref()
        .is_some_and(|p| p.storage_sites.is_some())
        .then(|| {
            let entry = ctx.next_label();
            instructions.push(Instruction::Label(entry));
            (entry, usize::from(ctx.local_count))
        });

    // Step 2: hide any caller-parameter names that collide with the library
    // parameter names, so the body's `v` resolves to our local, not the
    // caller's `LoadParameter(…)`.
    let hidden_params: Vec<(String, Option<usize>)> = body_info
        .param_names
        .iter()
        .chain(
            body_info
                .returns
                .iter()
                .filter_map(|(name, _)| name.as_ref()),
        )
        .filter(|name| !name.is_empty())
        .map(|name| (name.clone(), ctx.hide_param_binding(name)))
        .collect();

    ctx.enter_scope();
    // Nested helpers often reuse the same receiver name. Restore the
    // caller's binding after the inner helper finishes.
    let outer_aliases = std::mem::take(&mut ctx.storage_aliases);
    for (index, reference) in references {
        ctx.set_storage_alias(body_info.param_names[index].clone(), reference);
    }

    // Step 3: rebind each library value-parameter as a local in the inlined
    // scope, copying the value from its stashed temp.
    for (index, tmp_slot) in arg_temp_slots {
        let param_name = body_info
            .param_names
            .get(index)
            .cloned()
            .unwrap_or_default();
        if param_name.is_empty() {
            continue;
        }
        let param_type = body_info.value_param_types.get(index).cloned().flatten();
        let slot = ctx.allocate_local(param_name, param_type);
        instructions.push(Instruction::LoadLocal(tmp_slot));
        instructions.push(Instruction::StoreLocal(slot));
    }

    // Step 4: install the inline-return redirect and lower the body.
    let end_label = ctx.next_label();
    let mut result_slots = Vec::new();
    for (name, ty) in &body_info.returns {
        let slot = ctx.allocate_local(
            name.clone()
                .unwrap_or_else(|| format!("#return:{}", result_slots.len())),
            Some(ty.clone()),
        );
        if name.is_some() {
            push_default_for_value_type(ty, ctx, instructions);
            instructions.push(Instruction::StoreLocal(slot));
        }
        result_slots.push(Some(slot));
    }
    let tuple = result_slots.len() > 1;
    let ret_slot = if tuple {
        Some(ctx.allocate_local(
            "#tuple".into(),
            Some(ValueType::Array(Box::new(ValueType::Any))),
        ))
    } else {
        result_slots.first().copied().flatten()
    };
    // An explicit tuple already has array shape. A bare return (or falling
    // through) must pack the current named locals before joining that path.
    let implicit_label = if tuple { ctx.next_label() } else { end_label };
    ctx.push_inline_return(ret_slot, end_label, implicit_label);
    lower_statement(&body_info.body, ctx, instructions);
    ctx.pop_inline_return();
    ctx.active_storage_helpers.remove(neo_name);
    if let (true, Some(slot)) = (tuple, ret_slot) {
        instructions.push(Instruction::Label(implicit_label));
        let types: Vec<_> = body_info.returns.iter().map(|(_, ty)| ty.clone()).collect();
        emit_internal_tuple(&types, &result_slots, ctx, instructions);
        instructions.push(Instruction::StoreLocal(slot));
    }
    instructions.push(Instruction::Label(end_label));
    if let Some(slot) = ret_slot {
        instructions.push(Instruction::LoadLocal(slot));
    }
    if let (Some((entry, first_local)), Some(plan)) = (entry, ctx.forwarding.as_mut()) {
        plan.current_sites.push(crate::ir::StorageSite {
            entry,
            exit: end_label,
            first_local,
            result: ret_slot.is_some(),
        });
    }
    ctx.exit_scope();
    ctx.storage_aliases = outer_aliases;
    for (name, index) in hidden_params {
        ctx.restore_param_binding(name, index);
    }
    ok
}
