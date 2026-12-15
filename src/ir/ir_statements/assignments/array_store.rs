use super::*;

pub(crate) fn lower_array_store(
    target: &Expression,
    rhs: &Expression,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) {
    // Bug-hunt #11/#13 — element write to a storage `bytes` (`data[i] = v`),
    // including through aliases (`bytes storage p = b`), mapping values
    // (`m[k][i]`), struct fields (`s.b[i]`) and array elements (`arr[k][i]`).
    // The generic fallback below would `ArraySet` a materialised copy that is
    // never written back (and faults with SETITEM on the immutable ByteString).
    // Instead resolve the receiver as a storage reference and emit a
    // read-modify-write:
    //   `data = data[0:i] ++ bytes1(v) ++ data[i+1 : len-(i+1)]`.
    if let Expression::ArraySubscript(_, array, Some(index)) = target {
        if let Some(reference) = storage_argument(array, ctx) {
            if matches!(
                reference.value_type,
                ValueType::ByteArray { fixed_len: None }
            ) {
                lower_storage_bytes_element_store(
                    &reference,
                    index,
                    rhs,
                    ctx,
                    instructions,
                );
                return;
            }
        }
    }

    if let Expression::ArraySubscript(_, array, Some(index)) = target {
        let checkpoint = instructions.len();
        // A `bytesN` element assigned from an integer-backed literal must be
        // stored as its canonical big-endian ByteArray (matching the
        // cast/param representation) — else N<32 faults / N==32 reverses when
        // the element is later ABI-encoded.
        let elem_ty = match infer_type_from_expression(array, ctx) {
            Some(ValueType::Array(e)) => Some(*e),
            _ => None,
        };
        // Bind the receiver and index once, then range-check `0 <= i < size`
        // with Panic(0x32) like solc. Without the guard an out-of-range write
        // faults inside SETITEM with empty returndata instead of the
        // EVM-canonical Panic envelope (reads already emit this guard).
        let array_local = ctx.allocate_local("__array_store_base".to_string(), None);
        let index_local = ctx.allocate_local("__array_store_index".to_string(), None);
        if lower_expression(array, ctx, instructions) {
            instructions.push(Instruction::StoreLocal(array_local));
            if lower_expression(index, ctx, instructions) {
                instructions.push(Instruction::StoreLocal(index_local));
                emit_memory_array_store_bounds_guard(array_local, index_local, ctx, instructions);
                instructions.push(Instruction::LoadLocal(array_local));
                instructions.push(Instruction::LoadLocal(index_local));
                let coerced = elem_ty
                    .as_ref()
                    .is_some_and(|et| try_lower_bytesn_literal_canonical(rhs, et, ctx, instructions));
                if coerced || lower_expression(rhs, ctx, instructions) {
                    if !coerced
                        && matches!(
                            elem_ty.as_ref(),
                            Some(
                                ValueType::ByteArray { fixed_len: None }
                                    | ValueType::String
                            )
                        )
                    {
                        emit_buffer_conversion(instructions);
                    }
                    // No Swap; Drop needed: real NeoVM MEMCPY pushes nothing.
                    instructions.push(Instruction::ArraySet);
                    return;
                }
            }
        }
        instructions.truncate(checkpoint);
    }

    load_expression(rhs, ctx, instructions);
    instructions.push(Instruction::Drop(ValueType::Any));
}

/// Range-check a memory array element write (`0 <= index < size`) with
/// Panic(0x32), matching Solidity 0.8. The guard only reads locals, so the
/// stack is unchanged for the subsequent `array index value -> SETITEM`.
fn emit_memory_array_store_bounds_guard(
    array_local: usize,
    index_local: usize,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) {
    // Guard 1: index < 0 -> Panic(0x32).
    let nonneg_ok = ctx.next_label();
    instructions.push(Instruction::LoadLocal(index_local));
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::zero(),
    )));
    instructions.push(Instruction::BinaryOp(BinaryOperator::Lt));
    instructions.push(Instruction::JumpIf { target: nonneg_ok });
    emit_panic(0x32, instructions);
    instructions.push(Instruction::Label(nonneg_ok));

    // Guard 2: index >= size(array) -> Panic(0x32).
    let fits_ok = ctx.next_label();
    instructions.push(Instruction::LoadLocal(index_local));
    instructions.push(Instruction::LoadLocal(array_local));
    instructions.push(Instruction::GetSize);
    instructions.push(Instruction::BinaryOp(BinaryOperator::Ge));
    instructions.push(Instruction::JumpIf { target: fits_ok });
    emit_panic(0x32, instructions);
    instructions.push(Instruction::Label(fits_ok));
}

/// A storage `bytes` element target prepared for a read-modify-write: the
/// captured storage reference plus locals holding the current whole value
/// (`buf`, a mutable `ByteArray`) and the validated element index (`idx`).
pub(crate) struct StorageBytesElementTarget {
    pub(crate) reference: StorageReference,
    pub(crate) buf: usize,
    pub(crate) idx: usize,
}

/// Load the storage `bytes` value behind `reference`, evaluate `index`, and
/// bounds-check `0 <= index < len` with Panic(0x32). Reference keys are
/// captured once and stored in `#slot:` locals so side-effecting key
/// expressions (e.g. `m[next()][i] = v`) run exactly once across the load and
/// the final store.
pub(crate) fn begin_storage_bytes_element_target(
    reference: &StorageReference,
    index: &Expression,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> Option<StorageBytesElementTarget> {
    let mut captured = reference.clone();
    if !capture_storage_keys(&mut captured, ctx, instructions) {
        return None;
    }
    let buf = ctx.allocate_local("__sbytes_buf".to_string(), None);
    let idx = ctx.allocate_local("__sbytes_idx".to_string(), None);

    if !emit_storage_load(&captured, ctx, instructions) {
        return None;
    }
    instructions.push(Instruction::Convert {
        target: ConvertTarget::ByteArray,
    });
    instructions.push(Instruction::StoreLocal(buf));

    if !lower_expression(index, ctx, instructions) {
        return None;
    }
    instructions.push(Instruction::StoreLocal(idx));

    // Guard 1: idx < 0 -> Panic(0x32).
    let nonneg_ok = ctx.next_label();
    instructions.push(Instruction::LoadLocal(idx));
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::zero(),
    )));
    instructions.push(Instruction::BinaryOp(BinaryOperator::Lt));
    instructions.push(Instruction::JumpIf {
        target: nonneg_ok,
    });
    emit_panic(0x32, instructions);
    instructions.push(Instruction::Label(nonneg_ok));

    // Guard 2: idx >= len -> Panic(0x32).
    let fits_ok = ctx.next_label();
    instructions.push(Instruction::LoadLocal(idx));
    instructions.push(Instruction::LoadLocal(buf));
    instructions.push(Instruction::GetSize);
    instructions.push(Instruction::BinaryOp(BinaryOperator::Ge));
    instructions.push(Instruction::JumpIf { target: fits_ok });
    emit_panic(0x32, instructions);
    instructions.push(Instruction::Label(fits_ok));

    Some(StorageBytesElementTarget {
        reference: captured,
        buf,
        idx,
    })
}

/// Splice a replacement byte into `target.buf` at `target.idx` and store the
/// result back through `target.reference`:
///   `data = data[0:i] ++ <value> ++ data[i+1 : len-(i+1)]`.
/// `emit_value` must leave exactly one 1-byte ByteString on the stack.
pub(crate) fn emit_storage_bytes_element_splice(
    target: &StorageBytesElementTarget,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
    emit_value: impl FnOnce(&mut LoweringContext, &mut Vec<Instruction>) -> bool,
) -> bool {
    let StorageBytesElementTarget { reference, buf, idx } = target;

    // head = buf[0 : idx]
    instructions.push(Instruction::LoadLocal(*buf));
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::zero(),
    )));
    instructions.push(Instruction::LoadLocal(*idx));
    instructions.push(Instruction::Substr);

    if !emit_value(ctx, instructions) {
        return false;
    }

    // head ++ v1
    instructions.push(Instruction::CallBuiltin {
        builtin: BuiltinCall::BytesConcat,
        arg_count: 2,
    });

    // tail = buf[idx+1 : len-(idx+1)]
    instructions.push(Instruction::LoadLocal(*buf));
    instructions.push(Instruction::LoadLocal(*idx));
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::one(),
    )));
    instructions.push(Instruction::BinaryOp(BinaryOperator::Add)); // start = idx+1
    instructions.push(Instruction::LoadLocal(*buf));
    instructions.push(Instruction::GetSize);
    instructions.push(Instruction::LoadLocal(*idx));
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::one(),
    )));
    instructions.push(Instruction::BinaryOp(BinaryOperator::Add));
    instructions.push(Instruction::BinaryOp(BinaryOperator::Sub)); // count = len - (idx+1)
    instructions.push(Instruction::Substr);

    // (head ++ v1) ++ tail
    instructions.push(Instruction::CallBuiltin {
        builtin: BuiltinCall::BytesConcat,
        arg_count: 2,
    });
    emit_storage_store(reference, ctx, instructions)
}

/// Read-modify-write a single byte of a storage `bytes` value behind a
/// storage reference: `data = data[0:i] ++ bytes1(v) ++ data[i+1 : len-(i+1)]`.
/// The element (Solidity type `bytes1`) is canonicalized from an integer-backed
/// literal to its big-endian byte, else lowered and coerced to a 1-byte
/// ByteString.
fn lower_storage_bytes_element_store(
    reference: &StorageReference,
    index: &Expression,
    rhs: &Expression,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) {
    let Some(target) = begin_storage_bytes_element_target(reference, index, ctx, instructions)
    else {
        return;
    };

    let ok = emit_storage_bytes_element_splice(&target, ctx, instructions, |ctx, instructions| {
        let b1 = ValueType::ByteArray { fixed_len: Some(1) };
        if try_lower_bytesn_literal_canonical(rhs, &b1, ctx, instructions) {
            return true;
        }
        if !lower_expression(rhs, ctx, instructions) {
            return false;
        }
        instructions.push(Instruction::Convert {
            target: ConvertTarget::ByteArray,
        });
        true
    });
    if !ok {
        instructions.push(Instruction::Drop(ValueType::Any));
    }
}
