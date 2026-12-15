use super::*;

pub(crate) fn lower_expression_statement(
    expr: &Expression,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> bool {
    if let Expression::Assign(_, lhs, rhs) = expr {
        lower_assignment(lhs, rhs, ctx, instructions);
    } else if let Expression::FunctionCall(_, func, args) = expr {
        if let Expression::Variable(identifier) = func.as_ref() {
            if identifier.name == "require" {
                lower_require(args, ctx, instructions);
                return false;
            }
            if identifier.name == "assert" {
                lower_assert(args, ctx, instructions);
                return false;
            }
        }
        if lower_expression(expr, ctx, instructions) {
            instructions.push(Instruction::Drop(ValueType::Any));
        }
    } else if lower_expression(expr, ctx, instructions) {
        instructions.push(Instruction::Drop(ValueType::Any));
    }
    false
}

pub(crate) fn lower_variable_definition_statement(
    decl: &solang_parser::pt::VariableDeclaration,
    init: Option<&Expression>,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> bool {
    if let Some(ident) = &decl.name {
        if ctx.is_local_in_current_scope(&ident.name) {
            ctx.record_error_with_suggestion(
                format!("local variable '{}' redeclared", ident.name),
                "use a different variable name or assign to the existing variable instead of redeclaring",
            );
        } else {
            let is_storage_reference = matches!(decl.storage, Some(PtStorageLocation::Storage(_)));
            let mut inferred_type = if is_storage_reference {
                None
            } else {
                infer_type_from_expression(&decl.ty, ctx)
            };

            // Best-effort: infer user-defined struct types for locals so that member
            // access (`tmp.field`) can be lowered correctly for memory copies.
            if !is_storage_reference && inferred_type.is_none() {
                if let Expression::Variable(type_ident) = &decl.ty {
                    inferred_type = ctx
                        .defined_struct_types
                        .iter()
                        .chain(ctx.state_types.iter())
                        .chain(ctx.param_types.iter())
                        .chain(ctx.return_types.iter())
                        .chain(ctx.local_types.values())
                        .find_map(|ty| find_named_struct_type(ty, &type_ident.name));
                }
            }

            let slot = ctx.allocate_local(ident.name.clone(), inferred_type.clone());
            if let (Some(PtStorageLocation::Memory(_)), Expression::ArraySubscript(_, _, Some(n))) =
                (&decl.storage, &decl.ty)
            {
                if let Some(LiteralValue::Integer(length)) = literal_from_expression(n) {
                    if let Some(size) = length.to_usize() {
                        ctx.fixed_memory_lengths.insert(slot, size);
                    }
                }
            }
            // The full declared shape, including every outer dimension, so a
            // later `abi.encode(arr)` can emit the static flat layout solc
            // produces rather than the dynamic offset+length wrapper.
            if let Some(dims) = declared_fixed_array_dims(&decl.ty) {
                ctx.local_fixed_dims.insert(slot, dims);
            }

            if let Expression::Variable(id) | Expression::MemberAccess(_, _, id) = &decl.ty {
                if ctx.is_address_owner(&id.name) {
                    ctx.local_address_owners.insert(slot, id.name.clone());
                }
            }

            // An internal function-pointer local (`function (…) internal … f`)
            // must dispatch through CALLA like an fp PARAMETER does — otherwise
            // a later `f(args)` hits the silent compatibility fallback that
            // drops the arguments and yields 0. Register the binding (arg count
            // + has-return parsed from the declared type) so
            // `try_lower_variable_call` emits a `CallIndirect` instead. Mirrors
            // the parameter path in `ir/build/function.rs`.
            if let Expression::Type(
                _,
                PtType::Function {
                    params, returns, ..
                },
            ) = &decl.ty
            {
                let arg_count = params.len();
                let has_return = returns
                    .as_ref()
                    .map(|(rets, _)| !rets.is_empty())
                    .unwrap_or(false);
                ctx.register_function_pointer_binding(&ident.name, arg_count, has_return);
            }

            if let Some(initializer) = init {
                if is_storage_reference {
                    if let Some(mut reference) = storage_argument(initializer, ctx) {
                        if !capture_storage_keys(&mut reference, ctx, instructions) {
                            return false;
                        }
                        ctx.set_storage_alias(ident.name.clone(), reference);
                    } else if lower_expression(initializer, ctx, instructions) {
                        instructions.push(Instruction::Drop(ValueType::Any));
                    }
                } else {
                    match parse_low_level_call_data(initializer, ctx) {
                        Ok(Some((method_name, encode_args))) => {
                            bind_call_data(
                                slot,
                                method_name,
                                initializer,
                                &encode_args,
                                ctx,
                                instructions,
                            );
                        }
                        Ok(None) => {
                            if try_copy_storage_array(initializer, slot, ctx, instructions) {
                                ctx.clear_call_data_local(slot);
                                return false;
                            }
                            let decoded = if let Some(dst_type) = inferred_type.as_ref() {
                                try_lower_abi_array_assign(
                                    slot,
                                    initializer,
                                    dst_type,
                                    ctx,
                                    instructions,
                                )
                            } else {
                                false
                            };
                            // Canonicalize an integer-backed `bytesN` literal to
                            // its big-endian ByteArray when binding to a `bytesN`
                            // local, so the stored value matches the cast/param
                            // representation and downstream consumers (abi.encode,
                            // struct/array slots, indexing) behave.
                            let mut handled = false;
                            if !decoded {
                                if let Some(ty) = inferred_type.as_ref() {
                                    if try_lower_bytesn_literal_canonical(
                                        initializer,
                                        ty,
                                        ctx,
                                        instructions,
                                    ) {
                                        handled = true;
                                    }
                                }
                                if !handled && lower_expression(initializer, ctx, instructions) {
                                    if matches!(decl.storage, Some(PtStorageLocation::Memory(_))) {
                                        if let Some(ty) = inferred_type.as_ref() {
                                            materialize_calldata(ty, ctx, instructions);
                                            // A memory `bytes`/`string` must hold a
                                            // mutable Buffer so element writes
                                            // (`x[i] = v`, `bytes(s)[i] = v`) work.
                                            // Convert→Buffer keeps an existing Buffer's
                                            // identity (preserving memory aliasing) and
                                            // copies an immutable ByteString (literal,
                                            // storage load, abi.decode result) into a
                                            // fresh mutable Buffer.
                                            if matches!(
                                                ty,
                                                ValueType::ByteArray { fixed_len: None }
                                                    | ValueType::String
                                            ) {
                                                emit_buffer_conversion(instructions);
                                            }
                                        }
                                    }
                                    handled = true;
                                }
                            }
                            if handled {
                                if let Some(owner) = selector_owner(initializer, ctx) {
                                    ctx.selector_owners.insert(slot, owner);
                                }
                                instructions.push(Instruction::StoreLocal(slot));
                                ctx.clear_call_data_local(slot);
                                if let Some(payload) = literal_payload(initializer, ctx) {
                                    ctx.literal_payloads.insert(slot, payload);
                                }
                            }
                        }
                        Err(message) => {
                            ctx.record_error(message);
                            ctx.clear_call_data_local(slot);
                        }
                    }
                }
            } else if !is_storage_reference {
                // Task #49 fix: `T[N] memory a;` (no initializer) must allocate a real
                // StackItem::Array of length N with zero-initialized elements. Without
                // this, push_default_for_value_type(Array) emits NEWARRAY 0 which fails
                // at runtime (SETITEM "unsupported target Integer(0)", SIZE "unsupported
                // type"). Mirrors the `new T[N]` path in lower_new_array_allocation.
                if let Expression::ArraySubscript(_, array_type_expr, Some(length_expr)) = &decl.ty
                {
                    lower_new_array_allocation(
                        array_type_expr.as_ref(),
                        length_expr.as_ref(),
                        ctx,
                        instructions,
                    );
                } else if let Some(value_type) = inferred_type.as_ref() {
                    push_default_for_value_type(value_type, ctx, instructions);
                } else {
                    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                        BigInt::from(0u8),
                    )));
                }
                instructions.push(Instruction::StoreLocal(slot));
                ctx.clear_call_data_local(slot);
            }
        }
    } else {
        ctx.record_error_with_suggestion(
            "variable declaration missing identifier",
            "every variable declaration must have a name: e.g. uint256 myVar = 0",
        );
    }
    false
}

pub(crate) fn lower_emit_statement(
    call: &Expression,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> bool {
    lower_emit(call, ctx, instructions);
    false
}

pub(crate) fn lower_assembly_statement(
    block: &solang_parser::pt::YulBlock,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> bool {
    // Task #99 — narrow yul support: lower mstore/mload/return + let/:= and a
    // handful of arithmetic opcodes into NeoVM IR. Specialized handlers
    // (e.g., extsload/exttload from the param-name sniffer) still take
    // precedence when they recognise the enclosing function shape.
    if lower_special_assembly(ctx, instructions) {
        return false;
    }

    // Attempt to lower the yul block. If any statement is unsupported, we
    // fall back to the legacy no-op compatibility warning so contracts that
    // use more exotic yul (for/switch/sload/sstore/...) continue to compile.
    if lower_yul_block(block, ctx, instructions) {
        return false;
    }

    // Compatibility mode: preserve compilation for contracts that use
    // inline assembly by treating unrecognized assembly blocks as no-ops.
    let detail = crate::ir::ir_statements::assembly::no_op_detail(
        block,
        ctx.yul_unsupported.take().as_deref(),
    );
    ctx.record_warning_with_suggestion(
        format!("inline assembly block compiled as no-op in '{}': the block contains unsupported Yul and will be skipped at runtime.{detail}", ctx.function_name),
        "replace inline assembly with equivalent Solidity code, or use Neo-specific \
         builtins for low-level operations",
    );
    false
}
