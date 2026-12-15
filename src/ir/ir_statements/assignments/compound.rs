use super::*;

/// Dispatch compound-assignment arithmetic (`x <op>= y`, `x++`, `--x`, `x <<= y`)
/// through the SAME overflow-guard / width-truncation ladder as regular binary
/// expressions, so `x <op>= y` is byte-for-byte identical to `x = x <op> y`.
/// Both operands are already on the stack as `[.., lhs_value, rhs_value]`.
///
/// The ladder's gate predicates only need the *result type*, which for a
/// compound op is the LHS's type, so `lhs` is passed as both type operands
/// (`rhs` adapts to `lhs` in Solidity; passing `lhs` twice cannot be misread as
/// a both-literal constant-fold since an l-value location is never a literal).
/// This previously emitted only the uint256/int256 guards, silently skipping the
/// narrow-width overflow check so `uint8 x; x += 1` / `x++` overflowed instead of
/// reverting Panic(0x11), and narrow `unchecked`/`<<=` results were not truncated.
pub(crate) fn emit_compound_binary_op_for_lhs(
    lhs: &Expression,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
    op: BinaryOperator,
) {
    // `true`: route `unchecked` uint256 compound ops through the software limb
    // routines so operands >= 2^255 wrap mod 2^256 instead of faulting on a
    // native 33-byte intermediate. The historical `false` workaround existed
    // because the OLD widen+truncate path left a 32-byte Buffer that broke an
    // l-value reused as an integer index (`for (...; i++) a[i]`); the limb
    // routines now produce a canonical Integer/two's-complement value, so that
    // concern no longer applies.
    emit_arith_with_overflow_ladder(lhs, lhs, ctx, instructions, op, true);
}

/// Compound-assignment on a `bytesN` l-value (`r |= x`, `r &= x`, `r ^= x`,
/// `r <<= k`, `r >>= k`).
///
/// NeoVM's native `AND`/`OR`/`XOR`/`SHL`/`SHR` read a `bytesN` ByteString as a
/// LITTLE-endian integer, but Solidity `bytesN` values are BIG-endian face
/// values (and `bytesN(uint)` / `uintN(bytesN)` casts already canonicalize to
/// that big-endian `ByteArray` form). A bare compound op therefore combined
/// byte-mismatched representations and stored a byte-reversed result — the
/// long-tracked "bytesN bitwise compound-assign stores byte-reversed" gap.
///
/// Fix: treat the compound as `lhs = bytesN(uintN(lhs) <op> rhs)` by routing
/// through the SAME face-value path the plain binary `bytesN` bitwise/shift
/// lowering uses (see `lower_binary_expr` in
/// `src/ir/ir_expressions/dispatch/binary.rs`): reverse the big-endian
/// `bytesN` into the little-endian integer `uintN(bytesN)` recovers, apply the
/// operator with full uint256 semantics (so `<<`/`>>` wrap / shift-logical
/// correctly and narrow widths truncate), then re-encode the result as an
/// N-byte big-endian `bytesN` via the `bytesN(uint)` cast helper.
///
/// The operands are already on the stack as `[.., lhs_value, rhs_value]`.
/// Returns `true` when `lhs` is a `bytesN` l-value and the compound was
/// lowered through this face-value path, `false` otherwise.
pub(crate) fn try_lower_bytesn_compound_assignment(
    lhs: &Expression,
    _rhs: &Expression,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
    op: BinaryOperator,
) -> bool {
    // Only the bitwise / shift operators have the byte-order hazard; Add/Sub/
    // Mul/Div/Mod on `bytesN` are not valid Solidity and never reach here.
    if !matches!(
        op,
        BinaryOperator::BitAnd
            | BinaryOperator::BitOr
            | BinaryOperator::BitXor
            | BinaryOperator::Shl
            | BinaryOperator::Shr
    ) {
        return false;
    }

    let n = match infer_type_from_expression(lhs, ctx) {
        Some(ValueType::ByteArray { fixed_len: Some(n) }) => n,
        _ => return false,
    };

    // Shifts keep the face-value integer form throughout (the native SHL/SHR
    // read a little-endian integer, so no bytes round-trip is needed). The
    // bitwise ops below canonicalize both sides to big-endian bytes instead.
    if matches!(op, BinaryOperator::Shl | BinaryOperator::Shr) {
        // Stack: [.., lhs_value, rhs_value]. Stash the shift amount, recover
        // the lhs face-value integer, then re-load the shift and run the
        // shared ladder (it owns `emit_u256_shl_ir` /
        // `emit_u256_logical_shr_ir`).
        let tmp_id = ctx.next_label();
        let rhs_local = ctx.allocate_local(format!("__bytesn_shift_rhs_{tmp_id}"), None);
        instructions.push(Instruction::StoreLocal(rhs_local)); // [.., lhs]
        instructions.push(Instruction::Convert {
            target: ConvertTarget::ByteArray,
        });
        materialize_byte_array_buffer(&mut *ctx, instructions, true);
        instructions.push(Instruction::Convert {
            target: ConvertTarget::Integer,
        });
        if n < 32 {
            emit_truncate_narrow_unsigned(instructions, n * 8);
        }
        instructions.push(Instruction::LoadLocal(rhs_local)); // [.., face:int, shift]
                                                              // `emit_arith_with_overflow_ladder` owns `<<`/`>>` via
                                                              // `emit_u256_shl_ir` / `emit_u256_logical_shr_ir` ONLY when it can
                                                              // prove a uint256/int256 operand; a `bytesN` lhs infers as
                                                              // `ByteArray`, so the ladder would fall through to a bare native
                                                              // SHL/SHR (which byte-reverses / faults). Call the soft-shift
                                                              // emitters directly — they implement the full Solidity wrap /
                                                              // logical semantics mod 2^256.
        match op {
            BinaryOperator::Shl => emit_u256_shl_ir(ctx, instructions),
            _ => emit_u256_logical_shr_ir(ctx, instructions),
        }
        if n < 32 {
            emit_truncate_narrow_unsigned(instructions, n * 8);
        }
        // `bytesN(uint)` re-encode.
        instructions.push(Instruction::Convert {
            target: ConvertTarget::ByteArray,
        });
        coerce_to_fixed_bytes(n as usize, true, ctx, instructions);
        return true;
    }

    // Bitwise ops: keep the lhs as a face-value INTEGER and canonicalize the
    // rhs to the SAME integer form, then apply the native AND/OR/XOR (which
    // are exact on integers) and re-encode once via `bytesN(uint)`. This
    // mirrors the plain binary `lower_bytesn_bitwise_const` strategy (operands
    // agree on representation) without routing through the uint256 ladder
    // (whose type gates never fire for a `ByteArray` lhs).
    // Stack: [.., lhs_value, rhs_value]. Stash the rhs, recover the lhs
    // face-value integer, then canonicalize the rhs to its integer face value.
    let tmp_id = ctx.next_label();
    let rhs_local = ctx.allocate_local(format!("__bytesn_compound_rhs_{tmp_id}"), None);
    instructions.push(Instruction::StoreLocal(rhs_local)); // [.., lhs]
    instructions.push(Instruction::Convert {
        target: ConvertTarget::ByteArray,
    });
    materialize_byte_array_buffer(&mut *ctx, instructions, true);
    instructions.push(Instruction::Convert {
        target: ConvertTarget::Integer,
    });
    if n < 32 {
        emit_truncate_narrow_unsigned(instructions, n * 8);
    }
    // Canonicalize the rhs to its integer face value. A `bytesN` rhs is
    // ALWAYS big-endian at runtime (a `bytesN(..)` cast canonicalizes through
    // `coerce_to_fixed_bytes`; a state load / param / local holds big-endian
    // bytes) — including an integer-backed hex literal / `bytesN` constant,
    // which `try_lower_bytesn_literal_canonical` already canonicalized to its
    // big-endian `ByteArray` at the binding site. So every rhs needs the same
    // reverse→CONVERT the lhs used to recover the integer face value.
    instructions.push(Instruction::LoadLocal(rhs_local));
    instructions.push(Instruction::Convert {
        target: ConvertTarget::ByteArray,
    });
    materialize_byte_array_buffer(&mut *ctx, instructions, true);
    instructions.push(Instruction::Convert {
        target: ConvertTarget::Integer,
    });
    // `bytesN(uint)` rhs must also be truncated to N bytes (a narrow rhs may
    // carry high garbage from the reverse→CONVERT).
    if n < 32 {
        emit_truncate_narrow_unsigned(instructions, n * 8);
    }
    // Stack: [.., lhs_face:int, rhs_face:int]. Native AND/OR/XOR are exact.
    instructions.push(Instruction::BinaryOp(op));
    // `bytesN(uint)` re-encode: little-endian integer → big-endian N-byte
    // ByteString (REVERSE inside `coerce_to_fixed_bytes`).
    instructions.push(Instruction::Convert {
        target: ConvertTarget::ByteArray,
    });
    coerce_to_fixed_bytes(n as usize, true, ctx, instructions);
    true
}

/// Task #118: lower the RHS of a compound assignment. Older runtime shims
/// treated MEMCPY as returning a destination buffer and needed stack cleanup
/// here; real NeoVM MEMCPY pushes no value, so the lowered RHS is already the
/// canonical result.
pub(crate) fn lower_compound_rhs(
    lhs: &Expression,
    rhs: &Expression,
    op: BinaryOperator,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> bool {
    // For a bitwise compound on a `bytesN` l-value (`v |= 0x80`,
    // `b[i] ^= 0xff`), an integer-backed hex literal RHS must be emitted in its
    // canonical big-endian `bytesN` form — the bitwise branch of
    // `try_lower_bytesn_compound_assignment` assumes both operands are
    // big-endian ByteStrings. Without this an inline hex literal lowered as a
    // little-endian Integer and the operation silently produced the wrong byte
    // (e.g. `bytes1(0x02) |= 0x80` stayed 0x02). Shifts keep the RHS as the
    // integer shift amount.
    if matches!(
        op,
        BinaryOperator::BitAnd | BinaryOperator::BitOr | BinaryOperator::BitXor
    ) {
        if let Some(by_ty @ ValueType::ByteArray { fixed_len: Some(_) }) =
            infer_type_from_expression(lhs, ctx)
        {
            if try_lower_bytesn_literal_canonical(rhs, &by_ty, ctx, instructions) {
                return true;
            }
        }
    }
    if !lower_expression(rhs, ctx, instructions) {
        return false;
    }
    // No Swap; Drop needed: real NeoVM MEMCPY pushes nothing.
    true
}

pub(crate) fn lower_compound_assignment(
    lhs: &Expression,
    rhs: &Expression,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
    op: BinaryOperator,
) -> bool {
    // Solidity compound assignment semantics:
    // - Evaluate the LHS location once (including any array/mapping index expressions).
    // - Compute `lhs_value op rhs_value`.
    // - Store the result back to the same LHS.
    // - The expression result is the stored value (so statement lowering can safely DROP it).

    // Storage `bytes` element (`b[i] op= rhs` / `m[k][i] op= rhs`) must not
    // fall through to the memory-array branch below: that ArraySet writes to a
    // materialised immutable ByteString copy and faults. Read-modify-write the
    // byte in place through the storage reference instead.
    if let Expression::ArraySubscript(_, array, Some(index)) = lhs {
        if let Some(reference) = storage_argument(array, ctx) {
            if matches!(
                reference.value_type,
                ValueType::ByteArray { fixed_len: None }
            ) {
                return lower_storage_bytes_compound_element(
                    &reference,
                    lhs,
                    index,
                    rhs,
                    ctx,
                    instructions,
                    op,
                );
            }
        }
    }

    // `b.push() op= rhs` on storage `bytes`: zero-arg `.push()` yields a
    // reference to a fresh 0x00 byte. Compute the compound result of
    // `0x00 op rhs`, append it as the new byte, and leave that result on the
    // stack as the assignment expression value.
    if let Some(reference) = resolve_bytes_push_reference(lhs, ctx) {
        return lower_bytes_push_compound_assignment(
            &reference,
            rhs,
            ctx,
            instructions,
            op,
        );
    }

    if let Some(mapping) = resolve_mapping_access(lhs, ctx) {
        if !ctx.ensure_state_writable(mapping.state_index) {
            return false;
        }

        // Evaluate keys left-to-right (Solidity semantics) and store them so we can reuse them
        // for both the load and the store without re-evaluating side effects.
        let tmp_id = ctx.next_label();
        let mut key_locals: Vec<usize> = Vec::new();
        for (index, key_expr) in mapping.key_expressions.iter().enumerate() {
            let local = ctx.allocate_local(
                format!("__compound_key_{tmp_id}_{index}"),
                mapping.key_types.get(index).cloned(),
            );
            if !lower_expression(key_expr, ctx, instructions) {
                ctx.record_error_with_suggestion(
                    "failed to lower mapping key in compound assignment",
                    "ensure the mapping key expression is a supported type (integer, string, bytes, or address)",
                );
                return false;
            }
            instructions.push(Instruction::StoreLocal(local));
            key_locals.push(local);
        }

        // Load current value (keys must be pushed in reverse order for slot hashing).
        for local in key_locals.iter().rev() {
            instructions.push(Instruction::LoadLocal(*local));
        }
        instructions.push(Instruction::LoadMappingElement {
            state_index: mapping.state_index,
            key_types: mapping.key_types.clone(),
        });

        // Evaluate RHS after LHS value (left-to-right semantics for `lhs op rhs`).
        if !lower_compound_rhs(lhs, rhs, op, ctx, instructions) {
            return false;
        }

        if try_lower_bytesn_compound_assignment(lhs, rhs, ctx, instructions, op) {
            // bytesN compound handled by the face-value path.
        } else {
            emit_compound_binary_op_for_lhs(lhs, ctx, instructions, op);
        }

        // Store result while preserving it as the expression value.
        let result_local = ctx.allocate_local(format!("__compound_value_{tmp_id}"), None);
        instructions.push(Instruction::StoreLocal(result_local));

        instructions.push(Instruction::LoadLocal(result_local));
        for local in key_locals.iter().rev() {
            instructions.push(Instruction::LoadLocal(*local));
        }
        instructions.push(Instruction::StoreMappingElement {
            state_index: mapping.state_index,
            key_types: mapping.key_types.clone(),
        });

        instructions.push(Instruction::LoadLocal(result_local));
        return true;
    }

    let resolved_reference = match resolve_storage_reference(lhs, ctx) {
        Some(reference) => Some(reference),
        None => lower_push_lvalue_reference(lhs, ctx, instructions),
    };
    if let Some(mut reference) = resolved_reference {
        if !ctx.ensure_state_writable(reference.state_index) {
            return false;
        }

        // A transparent slot or indexed alias can have keys without a field
        // path. Bind them once for both operations, including trailing indexes.
        if !reference.trailing_key_expressions.is_empty()
            || (reference.field_path.is_empty() && !reference.key_expressions.is_empty())
        {
            if !capture_storage_keys(&mut reference, ctx, instructions) {
                return false;
            }
            let tmp_id = ctx.next_label();
            let result_local = ctx.allocate_local(format!("__compound_value_{tmp_id}"), None);
            if !emit_storage_load(&reference, ctx, instructions) {
                return false;
            }
            if !lower_compound_rhs(lhs, rhs, op, ctx, instructions) {
                return false;
            }
            if try_lower_bytesn_compound_assignment(lhs, rhs, ctx, instructions, op) {
                // bytesN compound handled by the face-value path.
            } else {
                emit_compound_binary_op_for_lhs(lhs, ctx, instructions, op);
            }
            instructions.push(Instruction::StoreLocal(result_local));
            instructions.push(Instruction::LoadLocal(result_local));
            if !emit_storage_store(&reference, ctx, instructions) {
                return false;
            }
            instructions.push(Instruction::LoadLocal(result_local));
            return true;
        }

        if let Some(field) = reference.field_path.last() {
            let field_keys = reference.field_keys();
            let tmp_id = ctx.next_label();
            let mut key_locals: Vec<usize> = Vec::new();

            for (index, key_expr) in reference.key_expressions.iter().enumerate() {
                let local = ctx.allocate_local(
                    format!("__compound_key_{tmp_id}_{index}"),
                    reference.key_types.get(index).cloned(),
                );
                if !lower_expression(key_expr, ctx, instructions) {
                    ctx.record_error("failed to lower storage key in compound assignment");
                    return false;
                }
                instructions.push(Instruction::StoreLocal(local));
                key_locals.push(local);
            }

            let push_keys_for_slot = |instructions: &mut Vec<Instruction>| {
                for local in key_locals.iter().rev() {
                    instructions.push(Instruction::LoadLocal(*local));
                }
            };

            // Load current field value.
            push_keys_for_slot(instructions);
            instructions.push(Instruction::LoadStructField {
                state_index: reference.state_index,
                key_types: reference.key_types.clone(),
                field_keys: field_keys.clone(),
                field_type: field.ty.clone(),
            });

            // Evaluate RHS after LHS value (left-to-right semantics for `lhs op rhs`).
            if !lower_compound_rhs(lhs, rhs, op, ctx, instructions) {
                return false;
            }

            if try_lower_bytesn_compound_assignment(lhs, rhs, ctx, instructions, op) {
                // bytesN compound handled by the face-value path.
            } else {
                emit_compound_binary_op_for_lhs(lhs, ctx, instructions, op);
            }

            // Store result while preserving it as the expression value.
            let result_local = ctx.allocate_local(format!("__compound_value_{tmp_id}"), None);
            instructions.push(Instruction::StoreLocal(result_local));

            instructions.push(Instruction::LoadLocal(result_local));
            push_keys_for_slot(instructions);
            instructions.push(Instruction::StoreStructField {
                state_index: reference.state_index,
                key_types: reference.key_types.clone(),
                field_keys,
                field_type: field.ty.clone(),
            });

            instructions.push(Instruction::LoadLocal(result_local));
            return true;
        }
    }

    if let Expression::ArraySubscript(_, array, Some(index)) = lhs {
        // Memory array element compound assignment: `arr[i] op= rhs`.
        // Preserve evaluation order and avoid evaluating `array` / `index` twice.
        let tmp_id = ctx.next_label();
        let array_local = ctx.allocate_local(format!("__compound_arr_{tmp_id}"), None);
        let index_local = ctx.allocate_local(format!("__compound_idx_{tmp_id}"), None);

        if !lower_expression(array, ctx, instructions) {
            return false;
        }
        instructions.push(Instruction::StoreLocal(array_local));

        if !lower_expression(index, ctx, instructions) {
            return false;
        }
        instructions.push(Instruction::StoreLocal(index_local));

        // Load current element.
        instructions.push(Instruction::LoadLocal(array_local));
        instructions.push(Instruction::LoadLocal(index_local));
        instructions.push(Instruction::ArrayGet);

        if !lower_compound_rhs(lhs, rhs, op, ctx, instructions) {
            return false;
        }

        if try_lower_bytesn_compound_assignment(lhs, rhs, ctx, instructions, op) {
            // bytesN compound handled by the face-value path.
        } else {
            emit_compound_binary_op_for_lhs(lhs, ctx, instructions, op);
        }

        // Store and return the updated value.
        let result_local = ctx.allocate_local(format!("__compound_value_{tmp_id}"), None);
        instructions.push(Instruction::StoreLocal(result_local));

        instructions.push(Instruction::LoadLocal(array_local));
        instructions.push(Instruction::LoadLocal(index_local));
        instructions.push(Instruction::LoadLocal(result_local));
        instructions.push(Instruction::ArraySet);

        instructions.push(Instruction::LoadLocal(result_local));
        return true;
    }

    if let Some((field_index, _)) = memory_field_target(lhs, ctx, instructions) {
        let slot = ctx.allocate_local("__compound_field_value".into(), None);
        let index = Instruction::PushLiteral(LiteralValue::int(field_index));
        instructions.extend([Instruction::Dup, index.clone(), Instruction::ArrayGet]);
        if !lower_compound_rhs(lhs, rhs, op, ctx, instructions) {
            return false;
        }
        if !try_lower_bytesn_compound_assignment(lhs, rhs, ctx, instructions, op) {
            emit_compound_binary_op_for_lhs(lhs, ctx, instructions, op);
        }
        instructions.extend([
            Instruction::StoreLocal(slot),
            index,
            Instruction::LoadLocal(slot),
            Instruction::ArraySet,
            Instruction::LoadLocal(slot),
        ]);
        return true;
    }

    if let Expression::Variable(identifier) = lhs {
        let store_instr = if let Some(local) = ctx.resolve_local(&identifier.name) {
            Instruction::StoreLocal(local)
        } else if let Some(param_index) = ctx.param_index_map.get(&identifier.name).copied() {
            // Task #156 — compound-assign on a function parameter (`a += 1;`).
            // Same rationale as the plain-assign path: `ensure_local` below
            // would silently divert writes to a shadow local that reads never
            // see (reads check `param_index_map` first). Emit `StoreParameter`
            // to update the caller-visible slot.
            Instruction::StoreParameter(param_index)
        } else if let Some(state_index) = ctx.state_index_map.get(&identifier.name).copied() {
            if !ctx.ensure_state_writable(state_index) {
                return false;
            }
            Instruction::StoreState(state_index)
        } else {
            let local = ctx.ensure_local(&identifier.name);
            Instruction::StoreLocal(local)
        };

        let tmp_id = ctx.next_label();
        let result_local = ctx.allocate_local(format!("__compound_value_{tmp_id}"), None);

        // Evaluate lhs then rhs (left-to-right) so BinaryOp sees [lhs, rhs].
        if !lower_expression(lhs, ctx, instructions) {
            return false;
        }
        if !lower_compound_rhs(lhs, rhs, op, ctx, instructions) {
            return false;
        }

        if try_lower_bytesn_compound_assignment(lhs, rhs, ctx, instructions, op) {
            // bytesN compound handled by the face-value path.
        } else {
            emit_compound_binary_op_for_lhs(lhs, ctx, instructions, op);
        }
        instructions.push(Instruction::StoreLocal(result_local));

        instructions.push(Instruction::LoadLocal(result_local));
        instructions.push(store_instr);

        instructions.push(Instruction::LoadLocal(result_local));
        return true;
    }

    // Compatibility fallback: preserve side effects and produce a placeholder result.
    let mut success = true;
    if lower_expression(lhs, ctx, instructions) {
        instructions.push(Instruction::Drop(ValueType::Any));
    } else {
        success = false;
    }
    if lower_expression(rhs, ctx, instructions) {
        instructions.push(Instruction::Drop(ValueType::Any));
    } else {
        success = false;
    }
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::zero(),
    )));
    success
}


/// `b[i] op= rhs` on a storage `bytes` value (direct state var, alias,
/// mapping value, struct field or array element): capture the reference keys
/// and index once, bounds-check with Panic(0x32), load the current byte,
/// evaluate `rhs`, apply the bytes1 compound operator, and splice the result
/// back through `emit_storage_store`.
/// `b.push() op= rhs` on storage `bytes`: append `0x00 op rhs` as the new
/// byte and leave that new byte as the expression result.
fn lower_bytes_push_compound_assignment(
    reference: &StorageReference,
    rhs: &Expression,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
    op: BinaryOperator,
) -> bool {
    if !ctx.ensure_state_writable(reference.state_index) {
        return false;
    }
    let mut captured = reference.clone();
    if !capture_storage_keys(&mut captured, ctx, instructions) {
        return false;
    }

    let zero = || LiteralValue::ByteArray(vec![0u8]);
    match op {
        BinaryOperator::BitAnd => {
            if !lower_expression(rhs, ctx, instructions) {
                return false;
            }
            instructions.push(Instruction::Drop(ValueType::Any));
            instructions.push(Instruction::PushLiteral(zero()));
        }
        BinaryOperator::BitOr | BinaryOperator::BitXor => {
            if !lower_bytes_push_argument(rhs, ctx, instructions) {
                return false;
            }
        }
        BinaryOperator::Shl | BinaryOperator::Shr => {
            if !lower_expression(rhs, ctx, instructions) {
                return false;
            }
            instructions.push(Instruction::Drop(ValueType::Any));
            instructions.push(Instruction::PushLiteral(zero()));
        }
        _ => {
            // Solidity does not define arithmetic operators on bytes1; keep
            // evaluation side effects and treat the result as the zero byte.
            if !lower_expression(rhs, ctx, instructions) {
                return false;
            }
            instructions.push(Instruction::Drop(ValueType::Any));
            instructions.push(Instruction::PushLiteral(zero()));
        }
    }

    let result_local = ctx.allocate_local("__bytes_push_compound_result".to_string(), None);
    instructions.push(Instruction::StoreLocal(result_local));
    let ok = emit_storage_reference_bytes_append(
        &captured,
        ctx,
        instructions,
        |_ctx, instructions| {
            instructions.push(Instruction::LoadLocal(result_local));
            true
        },
    );
    if !ok {
        return false;
    }
    instructions.push(Instruction::LoadLocal(result_local));
    true
}

fn lower_storage_bytes_compound_element(
    reference: &StorageReference,
    lhs: &Expression,
    index: &Expression,
    rhs: &Expression,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
    op: BinaryOperator,
) -> bool {
    let Some(target) = begin_storage_bytes_element_target(reference, index, ctx, instructions)
    else {
        return false;
    };

    // Current element as a 1-byte big-endian ByteString (`bytes1` face value).
    instructions.push(Instruction::LoadLocal(target.buf));
    instructions.push(Instruction::LoadLocal(target.idx));
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::one(),
    )));
    instructions.push(Instruction::Substr);
    instructions.push(Instruction::Convert {
        target: ConvertTarget::ByteArray,
    });

    if !lower_compound_rhs(lhs, rhs, op, ctx, instructions) {
        return false;
    }

    if !try_lower_bytesn_compound_assignment(lhs, rhs, ctx, instructions, op) {
        emit_compound_binary_op_for_lhs(lhs, ctx, instructions, op);
    }

    let result_local = ctx.allocate_local("__sbytes_compound_result".to_string(), None);
    instructions.push(Instruction::StoreLocal(result_local));

    let ok = emit_storage_bytes_element_splice(&target, ctx, instructions, |_ctx, instructions| {
        instructions.push(Instruction::LoadLocal(result_local));
        true
    });
    if !ok {
        return false;
    }

    instructions.push(Instruction::LoadLocal(result_local));
    true
}
