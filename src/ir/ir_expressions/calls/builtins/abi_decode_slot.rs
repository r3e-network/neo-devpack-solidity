//! ## ABI Decoding — Slot Reading Helpers
//!
//! Low-level helpers extracted from `abi_decode.rs` to keep the orchestration
//! module under the 800-line limit. This module reads the big-endian 32-byte
//! length/offset slots used by the EVM ABI head section and guards against
//! non-canonical high bytes.
//!
//! Functions are `pub(crate)` and re-exported from `builtins` so the dynamic
//! and static decoding modules can access them through a single namespace.

use super::*;

/// Read the (length-/offset-shaped) u256 stored at byte offset
/// `byte_offset` inside `buffer_local` (BE-encoded 32-byte slot) and
/// push it as a NeoVM `Integer`.
///
/// The runtime's `CONVERT → Integer` of a >8-byte ByteArray returns a
/// signed-LE `ByteArray`, NOT an `Integer`, to preserve precision (see
/// `convert_item` in `runtime/execution/execution_impl_part3_conversion.rs`
/// and the Task #111 history). That breaks downstream callers (SUBSTR
/// `pop_usize`) which require a real Integer.
///
/// EVM-canonical length/offset slots are bounded by `usize::MAX` in
/// practice (calldata cannot exceed a few MB on any real chain, let alone
/// 2^64 bytes), so it is safe to read only the low 8 bytes of the slot
/// and rely on the ≤8-byte fast path of `convert_item` which produces an
/// `Integer(i64)`. The high 24 bytes of every well-formed length/offset
/// slot are zero — if a malicious / corrupted payload claims a length
/// exceeding `i64::MAX`, the subsequent `SUBSTR` will fault on bounds
/// anyway.
/// Reject a non-canonical length/offset slot whose HIGH 24 bytes are nonzero.
///
/// The slot readers trust only the low 8 bytes (calldata lengths/offsets never
/// exceed a few MB), but a crafted payload could set bytes [0..24) to encode a
/// value in `[2^64, 2^192)` whose low 64 bits happen to be small and in-bounds.
/// Reading only the low 8 bytes would then silently use the truncated value and
/// decode the wrong region instead of reverting. `offset_push` pushes the byte
/// offset of the slot start; Panic(0x41) fires when any high byte is set. A
/// conformant slot always has zero high bytes, so this never faults valid input.
pub(crate) fn emit_abi_decode_slot_high_bits_guard(
    buffer_local: usize,
    offset_push: Instruction,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) {
    let ok = ctx.next_label();
    instructions.push(Instruction::LoadLocal(buffer_local));
    instructions.push(offset_push);
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::from(24u8),
    )));
    instructions.push(Instruction::Substr);
    instructions.push(Instruction::Convert {
        target: ConvertTarget::ByteArray,
    });
    instructions.push(Instruction::PushLiteral(LiteralValue::ByteArray(vec![
        0u8;
        24
    ])));
    instructions.push(Instruction::BinaryOp(BinaryOperator::Eq));
    instructions.push(Instruction::LogicalNot); // true when the high 24 bytes are NONZERO
                                                // JumpIf -> JMPIFNOT: branch to `ok` when the nonzero flag is FALSE (i.e.
                                                // the high bytes are all zero); otherwise fall through to the panic.
    instructions.push(Instruction::JumpIf { target: ok });
    emit_panic(0x41, instructions);
    instructions.push(Instruction::Label(ok));
}

/// Panic with ABI-decode error 0x41 unless `offset >= 0` and
/// `buffer.len() >= offset + width`. `offset_push` pushes the byte offset
/// (a constant literal or a runtime local).
///
/// Every slice read at a runtime-determined offset has to be bounded first:
/// without this, a crafted payload such as `uint256[]` with an offset past
/// the buffer reached `Substr` and raised a NeoVM `Fault` (or a huge length
/// word reached `NewArray` and overflowed the max stack size) instead of
/// reverting the way solc's decoder does.
pub(crate) fn emit_abi_decode_offset_range_guard(
    buffer_local: usize,
    offset_push: &[Instruction],
    width: usize,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) {
    let nonneg_ok = ctx.next_label();
    instructions.extend(offset_push.iter().cloned());
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::zero(),
    )));
    instructions.push(Instruction::BinaryOp(BinaryOperator::Lt)); // offset < 0
    instructions.push(Instruction::JumpIf {
        target: nonneg_ok,
    });
    emit_panic(0x41, instructions);
    instructions.push(Instruction::Label(nonneg_ok));

    let fits_ok = ctx.next_label();
    instructions.push(Instruction::LoadLocal(buffer_local));
    instructions.push(Instruction::GetSize);
    instructions.extend(offset_push.iter().cloned());
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::from(width as u64),
    )));
    instructions.push(Instruction::BinaryOp(BinaryOperator::Add));
    instructions.push(Instruction::BinaryOp(BinaryOperator::Lt)); // size < offset + width
    instructions.push(Instruction::JumpIf { target: fits_ok });
    emit_panic(0x41, instructions);
    instructions.push(Instruction::Label(fits_ok));
}

/// Panic with ABI-decode error 0x41 unless the length word held in
/// `length_local` is non-negative and its payload fits in the buffer:
/// `length <= (buffer.len() - (offset_local + 32)) / element_bytes`.
///
/// The caller must already have verified the 32-byte length word itself is
/// in bounds (via [`emit_abi_decode_u256_at_runtime`]), so the remaining
/// space is non-negative. Divide rather than multiply so a huge length
/// cannot overflow the comparison.
pub(crate) fn emit_abi_decode_length_guard(
    buffer_local: usize,
    offset_local: usize,
    length_local: usize,
    element_bytes: usize,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) {
    let nonneg_ok = ctx.next_label();
    instructions.push(Instruction::LoadLocal(length_local));
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::zero(),
    )));
    instructions.push(Instruction::BinaryOp(BinaryOperator::Lt)); // length < 0
    instructions.push(Instruction::JumpIf {
        target: nonneg_ok,
    });
    emit_panic(0x41, instructions);
    instructions.push(Instruction::Label(nonneg_ok));

    let fits_ok = ctx.next_label();
    instructions.push(Instruction::LoadLocal(buffer_local));
    instructions.push(Instruction::GetSize);
    instructions.push(Instruction::LoadLocal(offset_local));
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::from(32u8),
    )));
    instructions.push(Instruction::BinaryOp(BinaryOperator::Add));
    instructions.push(Instruction::BinaryOp(BinaryOperator::Sub));
    if element_bytes > 1 {
        instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
            BigInt::from(element_bytes as u64),
        )));
        instructions.push(Instruction::BinaryOp(BinaryOperator::Div));
    }
    instructions.push(Instruction::LoadLocal(length_local));
    instructions.push(Instruction::BinaryOp(BinaryOperator::Lt)); // max_len < length
    instructions.push(Instruction::JumpIf { target: fits_ok });
    emit_panic(0x41, instructions);
    instructions.push(Instruction::Label(fits_ok));
}

pub(crate) fn emit_abi_decode_u256_at(
    buffer_local: usize,
    byte_offset: usize,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) {
    emit_abi_decode_offset_range_guard(
        buffer_local,
        &[Instruction::PushLiteral(LiteralValue::Integer(
            BigInt::from(byte_offset as u64),
        ))],
        32,
        ctx,
        instructions,
    );
    emit_abi_decode_slot_high_bits_guard(
        buffer_local,
        Instruction::PushLiteral(LiteralValue::Integer(BigInt::from(byte_offset as u64))),
        ctx,
        instructions,
    );
    instructions.push(Instruction::LoadLocal(buffer_local));
    // The low 8 bytes of the 32-byte BE slot live at `byte_offset + 24`.
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::from((byte_offset + 24) as u64),
    )));
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::from(8u8),
    )));
    instructions.push(Instruction::Substr);
    instructions.push(Instruction::Convert {
        target: ConvertTarget::ByteArray,
    });
    // Reverse BE→LE so the ≤8-byte CONVERT→Integer path interprets the
    // bytes correctly.
    materialize_byte_array_buffer(ctx, instructions, true);
    instructions.push(Instruction::Convert {
        target: ConvertTarget::Integer,
    });
}

/// Validate a decoded `bool` word and convert it to a Neo `Boolean`.
///
/// Consumes an Integer pushed by [`emit_abi_decode_u256_at`] /
/// [`emit_abi_decode_u256_at_runtime`] (whose high-24-byte guard already
/// rejected oversized slots). Solidity's ABI decoder rejects any value other
/// than 0 or 1; previously `2` silently decoded as `true`.
pub(crate) fn emit_abi_decode_bool_value(
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) {
    let tmp = ctx.allocate_local("__abi_decode_bool_tmp".to_string(), None);
    let check_one = ctx.next_label();
    let ok = ctx.next_label();
    let panic = ctx.next_label();
    let done = ctx.next_label();
    instructions.push(Instruction::StoreLocal(tmp));
    let zero = Instruction::PushLiteral(LiteralValue::Integer(BigInt::zero()));
    let one = Instruction::PushLiteral(LiteralValue::Integer(BigInt::one()));
    // value == 0: Eq true, JumpIf falls through -> ok; value != 0: jump to
    // check_one to distinguish 1 from anything else.
    instructions.extend([
        Instruction::LoadLocal(tmp),
        zero,
        Instruction::BinaryOp(BinaryOperator::Eq),
        Instruction::JumpIf { target: check_one },
        Instruction::Jump { target: ok },
        Instruction::Label(check_one),
        Instruction::LoadLocal(tmp),
        one,
        Instruction::BinaryOp(BinaryOperator::Eq),
        Instruction::JumpIf { target: panic },
        Instruction::Label(ok),
        Instruction::LoadLocal(tmp),
        Instruction::Convert {
            target: ConvertTarget::Boolean,
        },
        Instruction::Jump { target: done },
        Instruction::Label(panic),
    ]);
    emit_panic(0x41, instructions);
    instructions.push(Instruction::Label(done));
}

/// Read the u256 stored at the runtime byte offset held in `offset_local`. Same low-8-bytes shortcut as [`emit_abi_decode_u256_at`].
pub(crate) fn emit_abi_decode_u256_at_runtime(
    buffer_local: usize,
    offset_local: usize,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) {
    emit_abi_decode_offset_range_guard(
        buffer_local,
        std::slice::from_ref(&Instruction::LoadLocal(offset_local)),
        32,
        ctx,
        instructions,
    );
    emit_abi_decode_slot_high_bits_guard(
        buffer_local,
        Instruction::LoadLocal(offset_local),
        ctx,
        instructions,
    );
    instructions.push(Instruction::LoadLocal(buffer_local));
    // adj_offset = offset_local + 24 (skip the 24 BE high-zero bytes).
    instructions.push(Instruction::LoadLocal(offset_local));
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::from(24u8),
    )));
    instructions.push(Instruction::BinaryOp(BinaryOperator::Add));
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::from(8u8),
    )));
    instructions.push(Instruction::Substr);
    instructions.push(Instruction::Convert {
        target: ConvertTarget::ByteArray,
    });
    materialize_byte_array_buffer(ctx, instructions, true);
    instructions.push(Instruction::Convert {
        target: ConvertTarget::Integer,
    });
}

/// Check that one byte range inside the decode buffer equals `expected`,
/// panicking with ABI-decode error 0x41 otherwise. `offset_push` pushes the
/// base byte offset (a constant slot offset or a runtime `LoadLocal`);
/// `relative` is added to it.
fn emit_abi_decode_bytes_equal_guard(
    buffer_local: usize,
    offset_push: &[Instruction],
    relative: usize,
    expected: &[u8],
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) {
    if expected.is_empty() {
        return;
    }
    emit_abi_decode_offset_range_guard(
        buffer_local,
        offset_push,
        relative + expected.len(),
        ctx,
        instructions,
    );
    let ok = ctx.next_label();
    instructions.push(Instruction::LoadLocal(buffer_local));
    instructions.extend(offset_push.iter().cloned());
    if relative > 0 {
        instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
            BigInt::from(relative as u64),
        )));
        instructions.push(Instruction::BinaryOp(BinaryOperator::Add));
    }
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::from(expected.len() as u64),
    )));
    instructions.push(Instruction::Substr);
    instructions.push(Instruction::Convert {
        target: ConvertTarget::ByteArray,
    });
    instructions.push(Instruction::PushLiteral(LiteralValue::ByteArray(
        expected.to_vec(),
    )));
    instructions.push(Instruction::BinaryOp(BinaryOperator::Eq));
    instructions.push(Instruction::LogicalNot); // true when the range differs
    instructions.push(Instruction::JumpIf { target: ok });
    emit_panic(0x41, instructions);
    instructions.push(Instruction::Label(ok));
}

/// Validate that a 32-byte ABI slot is canonical for `value_type` before its
/// low bytes are decoded. Solidity's ABI decoder rejects non-canonical slots:
/// `uintN` must have zero high bytes, `intN` must be sign-extended, `address`
/// must have zero high 12 bytes, and `bytesN` must be zero-padded on the
/// right. Truncating silently (the previous behavior) accepted crafted
/// payloads solc rejects, e.g. `abi.decode(0x…0100, (uint8))` returning 0.
///
/// `offset_push` pushes the slot's absolute byte offset in `buffer_local`.
pub(crate) fn emit_abi_decode_static_slot_canonical_guard(
    buffer_local: usize,
    offset_push: &[Instruction],
    value_type: &ValueType,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) {
    match value_type {
        ValueType::Integer { signed, bits } => {
            let bits = *bits as usize;
            if bits >= 256 || bits == 0 {
                return;
            }
            let nbytes = (bits / 8).max(1);
            let high = 32usize.saturating_sub(nbytes);
            if high == 0 {
                return;
            }
            if !*signed {
                emit_abi_decode_bytes_equal_guard(
                    buffer_local,
                    offset_push,
                    0,
                    &vec![0u8; high],
                    ctx,
                    instructions,
                );
                return;
            }
            // Signed: the sign bit is bit 7 of the payload's first byte at
            // offset `high`. If set, the `high` bytes above it must all be
            // 0xff; otherwise all 0x00.
            let positive = ctx.next_label();
            let done = ctx.next_label();
            instructions.push(Instruction::LoadLocal(buffer_local));
            instructions.extend(offset_push.iter().cloned());
            instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                BigInt::from(high as u64),
            )));
            instructions.push(Instruction::BinaryOp(BinaryOperator::Add));
            instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                BigInt::one(),
            )));
            instructions.push(Instruction::Substr);
            instructions.push(Instruction::Convert {
                target: ConvertTarget::ByteArray,
            });
            instructions.push(Instruction::Convert {
                target: ConvertTarget::Integer,
            });
            instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                BigInt::from(0x80u32),
            )));
            instructions.push(Instruction::BinaryOp(BinaryOperator::BitAnd));
            instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                BigInt::zero(),
            )));
            instructions.push(Instruction::BinaryOp(BinaryOperator::Eq));
            // `Eq` true means positive (sign bit clear); JumpIf jumps on false
            // (negative), so invert to branch to the positive arm.
            instructions.push(Instruction::LogicalNot);
            instructions.push(Instruction::JumpIf { target: positive });
            emit_abi_decode_bytes_equal_guard(
                buffer_local,
                offset_push,
                0,
                &vec![0xffu8; high],
                ctx,
                instructions,
            );
            instructions.push(Instruction::Jump { target: done });
            instructions.push(Instruction::Label(positive));
            emit_abi_decode_bytes_equal_guard(
                buffer_local,
                offset_push,
                0,
                &vec![0u8; high],
                ctx,
                instructions,
            );
            instructions.push(Instruction::Label(done));
        }
        ValueType::Address => {
            emit_abi_decode_bytes_equal_guard(
                buffer_local,
                offset_push,
                0,
                &vec![0u8; 12],
                ctx,
                instructions,
            );
        }
        ValueType::ByteArray {
            fixed_len: Some(len),
        } if *len > 0 && *len < 32 => {
            let len = *len as usize;
            emit_abi_decode_bytes_equal_guard(
                buffer_local,
                offset_push,
                len,
                &vec![0u8; 32 - len],
                ctx,
                instructions,
            );
        }
        _ => {}
    }
}
