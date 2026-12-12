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
    let pointer = *arguments.get(body.storage_index)?;
    if body.slot.is_some() {
        let reference = slot_view(body, pointer, arguments.get(1).copied(), ctx)?;
        return Some(emit_storage_load(&reference, ctx, instructions));
    }
    let reference = storage_argument(pointer, ctx)?;
    let produces_value = body.return_type.is_some();
    let ok = inline_library_storage_call(
        neo_name,
        body.clone(),
        reference,
        &arguments,
        ctx,
        instructions,
    );
    Some(ok && produces_value)
}

/// Inline a helper accepting a storage reference. Bind the pointer as an alias to
/// `receiver`, the remaining params as locals populated from call-site args,
/// then lowers the body in place. Any `return expr;` inside the body is
/// redirected via `inline_return_stack` to the synthesised `__ret` local.
fn inline_library_storage_call(
    neo_name: &str,
    body_info: LibraryStorageBody,
    mut receiver: StorageReference,
    args: &[&Expression],
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> bool {
    // Step 1: evaluate args in the caller's scope (so `v` resolves to the
    // caller's parameter) and stash each value in a fresh temp local.
    let mut ok = true;
    let mut arg_temp_slots = Vec::with_capacity(args.len());
    for (index, arg) in args.iter().enumerate() {
        if index == body_info.storage_index {
            if !capture_storage_keys(&mut receiver, ctx, instructions) {
                return false;
            }
            continue;
        }
        let param_type = body_info.value_param_types.get(index).cloned().flatten();
        let tmp = ctx.allocate_local(format!("__libarg_{index}"), param_type);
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

    // Step 2: hide any caller-parameter names that collide with the library
    // parameter names, so the body's `v` resolves to our local, not the
    // caller's `LoadParameter(…)`.
    let hidden_params: Vec<(String, Option<usize>)> = body_info
        .param_names
        .iter()
        .chain(body_info.return_name.iter())
        .filter(|name| !name.is_empty())
        .map(|name| (name.clone(), ctx.hide_param_binding(name)))
        .collect();

    ctx.enter_scope();
    let recv_name = body_info.param_names[body_info.storage_index].clone();
    // Nested helpers often reuse the same receiver name. Restore the
    // caller's binding after the inner helper finishes.
    let outer_aliases = std::mem::take(&mut ctx.storage_aliases);
    ctx.set_storage_alias(recv_name, receiver);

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
    let ret_slot = if let Some(ty) = &body_info.return_type {
        let name = body_info.return_name.as_deref().unwrap_or("#return");
        let slot = ctx.allocate_local(name.to_owned(), Some(ty.clone()));
        if body_info.return_name.is_some() {
            push_default_for_value_type(ty, ctx, instructions);
            instructions.push(Instruction::StoreLocal(slot));
        }
        Some(slot)
    } else {
        None
    };
    let end_label = ctx.next_label();
    ctx.push_inline_return(ret_slot, end_label);

    lower_statement(&body_info.body, ctx, instructions);

    ctx.pop_inline_return();
    ctx.active_storage_helpers.remove(neo_name);
    instructions.push(Instruction::Label(end_label));
    if let Some(slot) = ret_slot {
        instructions.push(Instruction::LoadLocal(slot));
    }
    ctx.exit_scope();
    ctx.storage_aliases = outer_aliases;
    for (name, index) in hidden_params {
        ctx.restore_param_binding(name, index);
    }
    ok
}
