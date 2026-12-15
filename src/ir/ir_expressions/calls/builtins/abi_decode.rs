//! ## ABI Decoding Lowering
//!
//! Lowers Solidity `abi.decode()` builtin calls into NeoVM instructions.
//! Decodes an EVM-canonical head+tail byte buffer back into typed values
//! matching the caller's declared return types.
//!
//! The helpers for slot reading, dynamic-tail decoding, and static-slot
//! decoding have been extracted into sibling modules to keep this
//! orchestration module under the 800-line limit.
//!
//! ### Dispatch flow
//!
//! 1. Direct decode → `lower_abi_decode_direct` (static-only or single-return)
//! 2. Dynamic top-level → `emit_abi_decode_dynamic_top_level` (strings, bytes, arrays)
//! 3. Per-element read → `emit_abi_decode_u256_at`, `emit_abi_decode_static_slot_at_runtime_offset`
//! 4. Value-type conversion → `abi_decode_value_types`
//!
//! ### Related
//!
//! * `abi_encode.rs` — inverse operation
//! * `abi_decode_slot.rs` / `abi_decode_dynamic.rs` / `abi_decode_static.rs`
//! * `stdlib.rs` (runtime) — the `abidecode` dispatch arm in `invoke_native_stdlib`

use super::*;

pub(crate) fn lower_abi_decode_direct(
    args: &[Expression],
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> Option<bool> {
    if args.len() != 2 {
        return None;
    }

    let entries = abi_decode_type_entries(&args[1], ctx)?;
    if entries.is_empty() {
        return None;
    }

    // Each declared decode type must be either static (single- or multi-slot,
    // mirroring the canonical ENCODE side which emits per-field 32-byte slots
    // for all-static structs) or one of the dynamic types we know how to walk
    // (string / bytes / T[] for static T). Bug #24/#25 fix: previously we only
    // accepted static-1-slot types here and fell through to
    // `StdLib.deserialize` (which is Neo-native, NOT EVM-ABI-compatible) for
    // any dynamic type, producing an opaque StackItem callers couldn't
    // `.length` / re-decode. The multi-slot extension closes the same
    // asymmetry for all-static structs: `abi.encode(S(7,9))` produces 64
    // canonical bytes, so `abi.decode(buf, (S))` must walk those slots
    // instead of handing raw ABI bytes to `StdLib.deserialize`.
    //
    // A fixed-size array declared in the decode type (`abi.decode(buf,
    // (uint256[2]))`) is static: the AST carries the bound even though
    // `ValueType::Array` collapses `T[N]` and `T[]`. Without the per-entry
    // dims it was taken for a dynamic array and read a bogus offset/length.
    let supported = entries.iter().all(|(value_type, dims)| {
        let fixed_dynamic =
            dims.as_deref().is_some_and(|dims| fixed_array_static_leaf_type_ctx(value_type, dims, ctx).is_none());
        abi_decode_static_slots_for_entry(value_type, dims.as_deref(), ctx).is_some()
            || ((dims.is_none() || fixed_dynamic)
                && abi_dynamic_decode_value_type_is_supported_ctx(value_type, ctx))
    });
    if !supported {
        return None;
    }

    // Solidity ABI-decodes an enum as its uint8 variant index and rejects a
    // value outside `0..variant_count` (solc reverts). `infer_type_from_expression`
    // represents every enum as `uint8`, so recover the variant count from the
    // declared decode-type AST and guard the decoded value.
    let enum_specs: Vec<Option<AbiEnumSpec>> = match &args[1] {
        Expression::List(_, params) => params
            .iter()
            .map(|(_, param)| {
                param
                    .as_ref()
                    .and_then(|param| abi_decode_enum_spec(&param.ty, ctx))
            })
            .collect(),
        Expression::Parenthesis(_, inner) => vec![abi_decode_enum_spec(inner, ctx)],
        other => vec![abi_decode_enum_spec(other, ctx)],
    };

    let pre_len = instructions.len();
    if !lower_expression(&args[0], ctx, instructions) {
        instructions.truncate(pre_len);
        return Some(false);
    }

    let buffer_local = ctx.allocate_local("__abi_decode_buf".to_string(), None);
    instructions.push(Instruction::StoreLocal(buffer_local));

    let any_dynamic = entries.iter().any(|(value_type, dims)| {
        let fixed_dynamic =
            dims.as_deref().is_some_and(|dims| fixed_array_static_leaf_type_ctx(value_type, dims, ctx).is_none());
        (dims.is_none() || fixed_dynamic)
            && abi_dynamic_decode_value_type_is_supported_ctx(value_type, ctx)
    });

    if !any_dynamic {
        // All declared types are static; total payload size is the SUM of
        // each type's slot count × 32 (multi-slot structs occupy one slot
        // per field, mirroring the encode side). Mismatches panic 0x41.
        let expected_bytes: usize = entries
            .iter()
            .map(|(value_type, dims)| {
                abi_decode_static_slots_for_entry(value_type, dims.as_deref(), ctx).unwrap_or(1)
                    * 32
            })
            .sum();
        let decode_ok_label = ctx.next_label();
        instructions.push(Instruction::LoadLocal(buffer_local));
        instructions.push(Instruction::GetSize);
        instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
            BigInt::from(expected_bytes as u64),
        )));
        // Only an UNDER-length buffer reverts; `abi.decode` ignores trailing
        // bytes (matches solc/ethers). Use `<` rather than `!=`.
        instructions.push(Instruction::BinaryOp(BinaryOperator::Lt));
        instructions.push(Instruction::JumpIf {
            target: decode_ok_label,
        });
        emit_panic(0x41, instructions);
        instructions.push(Instruction::Label(decode_ok_label));
    } else {
        // A dynamic tuple still has a fixed-size head section (static slots
        // inline, one offset word per dynamic member). Validate the whole
        // head up front so a truncated buffer panics before any static slot
        // slice can run past the end.
        let head_bytes: usize = entries
            .iter()
            .map(|(value_type, dims)| {
                if let Some(dims) = dims {
                    abi_decode_static_slots_for_entry(value_type, Some(dims.as_slice()), ctx)
                        .unwrap_or(1)
                } else if abi_dynamic_decode_value_type_is_supported_ctx(value_type, ctx) {
                    1
                } else {
                    abi_static_slot_count_ctx(value_type, ctx).unwrap_or(1)
                }
            })
            .sum::<usize>()
            * 32;
        emit_abi_decode_offset_range_guard(
            buffer_local,
            &[Instruction::PushLiteral(LiteralValue::Integer(
                BigInt::zero(),
            ))],
            head_bytes,
            ctx,
            instructions,
        );
    }
    // For the dynamic case the per-tail decoders bound-check every length /
    // offset read themselves.

    if entries.len() == 1 {
        let (value_type, dims) = &entries[0];
        if let Some(dims) = dims {
            if let Some(leaf) = fixed_array_static_leaf_type_ctx(value_type, dims, ctx) {
                let _ = emit_abi_decode_fixed_array_at_slot(
                    buffer_local,
                    0,
                    dims,
                    &leaf,
                    ctx,
                    instructions,
                );
            } else {
                emit_abi_decode_dynamic_fixed_array_top_level(
                    buffer_local,
                    dims,
                    value_type,
                    ctx,
                    instructions,
                );
            }
        } else if abi_dynamic_decode_value_type_is_supported_ctx(value_type, ctx) {
            emit_abi_decode_dynamic_top_level(buffer_local, value_type, ctx, instructions);
        } else {
            emit_abi_decode_static_slot(buffer_local, 0, value_type, ctx, instructions);
        }
        apply_abi_decode_enum_spec(enum_specs.first().copied().flatten(), ctx, instructions);
        return Some(true);
    }

    let tuple_local = ctx.allocate_local(
        "__abi_decode_tuple".to_string(),
        Some(ValueType::Array(Box::new(ValueType::Any))),
    );
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::from(entries.len() as u64),
    )));
    instructions.push(Instruction::NewArray {
        element_type: ValueType::Any,
    });
    instructions.push(Instruction::StoreLocal(tuple_local));

    // Track the running HEAD slot separately from the tuple index: a
    // multi-slot static member (all-static struct) consumes one head slot
    // per field, shifting every subsequent member's slot position.
    let mut head_slot = 0usize;
    for (index, (value_type, dims)) in entries.iter().enumerate() {
        instructions.push(Instruction::LoadLocal(tuple_local));
        instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
            BigInt::from(index as u64),
        )));
        if let Some(dims) = dims {
            if let Some(leaf) = fixed_array_static_leaf_type_ctx(value_type, dims, ctx) {
                let _ = emit_abi_decode_fixed_array_at_slot(
                    buffer_local,
                    head_slot,
                    dims,
                    &leaf,
                    ctx,
                    instructions,
                );
                head_slot += abi_decode_static_slots_for_entry(
                    value_type,
                    Some(dims.as_slice()),
                    ctx,
                )
                .unwrap_or(1);
            } else {
                emit_abi_decode_dynamic_fixed_array_tuple_member(
                    buffer_local,
                    head_slot,
                    dims,
                    value_type,
                    ctx,
                    instructions,
                );
                head_slot += 1;
            }
        } else if abi_dynamic_decode_value_type_is_supported_ctx(value_type, ctx) {
            // Tuple member is dynamic: head slot at index `head_slot` is a
            // u256 byte-offset (relative to the start of the encoded
            // buffer) pointing at the value's tail. Walk that offset to
            // reach the length+payload (string/bytes) or length+elements
            // (static-element array).
            emit_abi_decode_dynamic_tuple_member(
                buffer_local,
                head_slot,
                value_type,
                ctx,
                instructions,
            );
            head_slot += 1;
        } else {
            emit_abi_decode_static_slot(buffer_local, head_slot, value_type, ctx, instructions);
            head_slot += abi_static_slot_count_ctx(value_type, ctx).unwrap_or(1);
        }
        apply_abi_decode_enum_spec(enum_specs.get(index).copied().flatten(), ctx, instructions);
        instructions.push(Instruction::ArraySet);
    }

    instructions.push(Instruction::LoadLocal(tuple_local));
    Some(true)
}

/// Declared enum decode shape recovered from a decode-type AST expression.
#[derive(Clone, Copy)]
struct AbiEnumSpec {
    variants: usize,
    array_depth: usize,
}

/// Enum shape when `ty_expr` names a declared enum (`E`), an enum array
/// (`E[]`, `E[2]`) or a parenthesized variant, else `None`.
fn abi_decode_enum_spec(ty_expr: &Expression, ctx: &LoweringContext) -> Option<AbiEnumSpec> {
    match ty_expr {
        Expression::Variable(identifier) => ctx
            .enum_variant_map
            .get(&identifier.name)
            .map(|variants| AbiEnumSpec {
                variants: variants.len(),
                array_depth: 0,
            }),
        Expression::Parenthesis(_, inner) => abi_decode_enum_spec(inner, ctx),
        Expression::ArraySubscript(_, inner, _) => {
            abi_decode_enum_spec(inner, ctx).map(|spec| AbiEnumSpec {
                variants: spec.variants,
                array_depth: spec.array_depth + 1,
            })
        }
        _ => None,
    }
}

/// Apply the enum range guard for a decoded value on the stack top. Arrays
/// are validated element-by-element for one array dimension; deeper nesting
/// is left unchanged. The value stays on the stack on success.
fn apply_abi_decode_enum_spec(
    spec: Option<AbiEnumSpec>,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) {
    let Some(spec) = spec else {
        return;
    };
    match spec.array_depth {
        0 => emit_abi_decode_enum_guard(spec.variants, ctx, instructions),
        depth => emit_abi_decode_enum_array_guard_depth(spec.variants, depth, ctx, instructions),
    }
}

/// Validate every leaf element of an enum array with `depth` nested array
/// dimensions on the stack top (`leaf < variants`). On an out-of-range leaf
/// reverts with EMPTY returndata like solc; on success leaves the array on
/// the stack. Each nesting level emits its own loop over the runtime array
/// length.
pub(crate) fn emit_abi_decode_enum_array_guard_depth(
    variants: usize,
    depth: usize,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) {
    if depth == 0 {
        emit_abi_decode_enum_guard(variants, ctx, instructions);
        return;
    }
    let arr_local = ctx.allocate_local("__abi_enum_arr".to_string(), None);
    let idx_local = ctx.allocate_local("__abi_enum_idx".to_string(), None);
    let loop_start = ctx.next_label();
    let done = ctx.next_label();
    instructions.push(Instruction::StoreLocal(arr_local));
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::zero(),
    )));
    instructions.push(Instruction::StoreLocal(idx_local));
    instructions.push(Instruction::Label(loop_start));
    // while idx < arr.length
    instructions.push(Instruction::LoadLocal(idx_local));
    instructions.push(Instruction::LoadLocal(arr_local));
    instructions.push(Instruction::GetSize);
    instructions.push(Instruction::BinaryOp(BinaryOperator::Lt));
    instructions.push(Instruction::JumpIf { target: done });

    // value = arr[idx]
    instructions.push(Instruction::LoadLocal(arr_local));
    instructions.push(Instruction::LoadLocal(idx_local));
    instructions.push(Instruction::ArrayGet);
    if depth == 1 {
        // Scalar leaf: invalid (`>= variants`) reverts bare.
        let valid = ctx.next_label();
        instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
            BigInt::from(variants as u64),
        )));
        instructions.push(Instruction::BinaryOp(BinaryOperator::Ge));
        instructions.push(Instruction::JumpIf { target: valid });
        instructions.push(Instruction::PushLiteral(LiteralValue::Null));
        instructions.push(Instruction::Throw);
        instructions.push(Instruction::Label(valid));
    } else {
        // Nested array element: validate recursively, then discard the
        // preserved inner-array value.
        emit_abi_decode_enum_array_guard_depth(variants, depth - 1, ctx, instructions);
        instructions.push(Instruction::Drop(ValueType::Any));
    }

    // idx += 1
    instructions.push(Instruction::LoadLocal(idx_local));
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::one(),
    )));
    instructions.push(Instruction::BinaryOp(BinaryOperator::Add));
    instructions.push(Instruction::StoreLocal(idx_local));
    instructions.push(Instruction::Jump {
        target: loop_start,
    });
    instructions.push(Instruction::Label(done));
    instructions.push(Instruction::LoadLocal(arr_local));
}

/// Apply the declared enum range guard for a decoded struct field value on
/// the stack top (scalar or one-dimensional enum array).
pub(crate) fn emit_abi_decode_struct_enum_guard(
    spec: StructEnumField,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) {
    match spec.array_depth {
        0 => emit_abi_decode_enum_guard(spec.variants, ctx, instructions),
        depth => emit_abi_decode_enum_array_guard_depth(spec.variants, depth, ctx, instructions),
    }
}

/// Validate a decoded enum variant index on the stack top: `value < variants`.
/// Out-of-range values revert with EMPTY returndata (no Panic selector),
/// matching solc 0.8.30's rejection of invalid enum ABI values.
pub(crate) fn emit_abi_decode_enum_guard(
    variants: usize,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) {
    let ok = ctx.next_label();
    instructions.extend([
        // Preserve the decoded value: the comparison consumes its operands.
        Instruction::Dup,
        Instruction::PushLiteral(LiteralValue::Integer(BigInt::from(variants as u64))),
        // `Ge` is true for the INVALID case; JumpIf jumps when the condition
        // is false (value < variants) to `ok`, otherwise fall through to revert.
        Instruction::BinaryOp(BinaryOperator::Ge),
        Instruction::JumpIf { target: ok },
        // Bare revert (empty returndata), same as solc's enum ABI check.
        Instruction::PushLiteral(LiteralValue::Null),
        Instruction::Throw,
    ]);
    instructions.push(Instruction::Label(ok));
}

/// Number of 32-byte head slots a declared decode type occupies, honouring a
/// fixed-size array bound carried by the decode type expression.
fn abi_decode_static_slots_for_entry(
    value_type: &ValueType,
    fixed_dims: Option<&[usize]>,
    ctx: &LoweringContext,
) -> Option<usize> {
    let Some(dims) = fixed_dims else {
        return abi_static_slot_count_ctx(value_type, ctx);
    };
    if dims.is_empty() {
        return None;
    }
    let leaf = fixed_array_static_leaf_type_ctx(value_type, dims, ctx)?;
    let leaf_slots = abi_static_slot_count_ctx(&leaf, ctx)?;
    dims.iter()
        .try_fold(leaf_slots, |acc, dim| acc.checked_mul(*dim))
        .filter(|total| *total > 0)
}

/// One entry per type in the `abi.decode(buf, (T1, ...))` type argument: the
/// inferred value type plus the declared fixed-array dimensions (outermost
/// first) when the type expression is `T[N]` / `T[N][M]`.
fn abi_decode_type_entries(
    types_expr: &Expression,
    ctx: &LoweringContext,
) -> Option<Vec<(ValueType, Option<Vec<usize>>)>> {
    let entry_for_type = |ty_expr: &Expression| -> Option<(ValueType, Option<Vec<usize>>)> {
        let ty = infer_type_from_expression(ty_expr, ctx)?;
        let dims = declared_fixed_array_dims(ty_expr);
        Some((ty, dims))
    };
    match types_expr {
        Expression::List(_, params) => params
            .iter()
            .map(|(_, param)| entry_for_type(&param.as_ref()?.ty))
            .collect(),
        Expression::Parenthesis(_, inner) => entry_for_type(inner).map(|entry| vec![entry]),
        other => entry_for_type(other).map(|entry| vec![entry]),
    }
}

pub(crate) fn abi_decode_value_types(
    types_expr: &Expression,
    ctx: &LoweringContext,
) -> Option<Vec<ValueType>> {
    abi_decode_type_entries(types_expr, ctx)
        .map(|entries| entries.into_iter().map(|(ty, _)| ty).collect())
}
