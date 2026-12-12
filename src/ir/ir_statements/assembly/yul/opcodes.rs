use super::*;

/// Emit `exp(base, exponent)` — exponentiation mod 2^256. Uses the same
/// square-and-multiply ladder as Solidity `**` (`lower_power_expression`),
/// inlined here so yul `exp(...)` lowers to native NeoVM ops without
/// depending on the high-level expression path.
pub(crate) fn lower_yul_exp(
    base_expr: &solang_parser::pt::YulExpression,
    exp_expr: &solang_parser::pt::YulExpression,
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> bool {
    let tmp = ctx.next_label();
    let base_local = ctx.allocate_local(format!("__yul_exp_base_{tmp}"), None);
    let exp_local = ctx.allocate_local(format!("__yul_exp_exp_{tmp}"), None);
    let result_local = ctx.allocate_local(format!("__yul_exp_result_{tmp}"), None);

    if !lower_yul_expression(base_expr, state, ctx, instructions) {
        return false;
    }
    instructions.push(Instruction::StoreLocal(base_local));
    if !lower_yul_expression(exp_expr, state, ctx, instructions) {
        return false;
    }
    instructions.push(Instruction::StoreLocal(exp_local));
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::one(),
    )));
    instructions.push(Instruction::StoreLocal(result_local));

    let loop_label = ctx.next_label();
    let end_label = ctx.next_label();
    let skip_mul = ctx.next_label();
    let after_square = ctx.next_label();

    instructions.push(Instruction::Label(loop_label));
    instructions.push(Instruction::LoadLocal(exp_local));
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::zero(),
    )));
    instructions.push(Instruction::BinaryOp(BinaryOperator::Ne));
    instructions.push(Instruction::JumpIf { target: end_label });

    // if exp & 1: result *= base (mod 2^256)
    instructions.push(Instruction::LoadLocal(exp_local));
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::one(),
    )));
    instructions.push(Instruction::BinaryOp(BinaryOperator::BitAnd));
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::zero(),
    )));
    instructions.push(Instruction::BinaryOp(BinaryOperator::Ne));
    instructions.push(Instruction::JumpIf { target: skip_mul });
    instructions.push(Instruction::LoadLocal(result_local));
    instructions.push(Instruction::LoadLocal(base_local));
    emit_u256_unchecked_mul_ir(ctx, instructions);
    instructions.push(Instruction::StoreLocal(result_local));

    instructions.push(Instruction::Label(skip_mul));
    // if exp > 1: base = base * base (mod 2^256)
    instructions.push(Instruction::LoadLocal(exp_local));
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::one(),
    )));
    instructions.push(Instruction::BinaryOp(BinaryOperator::Gt));
    instructions.push(Instruction::JumpIf {
        target: after_square,
    });
    instructions.push(Instruction::LoadLocal(base_local));
    instructions.push(Instruction::LoadLocal(base_local));
    emit_u256_unchecked_mul_ir(ctx, instructions);
    instructions.push(Instruction::StoreLocal(base_local));

    instructions.push(Instruction::Label(after_square));
    // exp >>= 1 (logical; exp is non-negative so Shr == logical Shr here)
    instructions.push(Instruction::LoadLocal(exp_local));
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::one(),
    )));
    instructions.push(Instruction::BinaryOp(BinaryOperator::Shr));
    instructions.push(Instruction::StoreLocal(exp_local));
    instructions.push(Instruction::Jump { target: loop_label });

    instructions.push(Instruction::Label(end_label));
    instructions.push(Instruction::LoadLocal(result_local));
    let _ = state;
    true
}

/// Emit `addmod(a, b, m)` — `(a + b) mod m` with full 257-bit intermediate.
/// Reuses `emit_u256_addmod_ir` (the same ladder high-level Solidity `addmod`
/// uses); the caller guarantees `m != 0` (EVM addmod by zero yields 0, so
/// callers guard).
pub(crate) fn lower_yul_addmod(
    a_expr: &solang_parser::pt::YulExpression,
    b_expr: &solang_parser::pt::YulExpression,
    m_expr: &solang_parser::pt::YulExpression,
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> bool {
    let tmp = ctx.next_label();
    let a_local = ctx.allocate_local(format!("__yul_addmod_a_{tmp}"), None);
    let b_local = ctx.allocate_local(format!("__yul_addmod_b_{tmp}"), None);
    let m_local = ctx.allocate_local(format!("__yul_addmod_m_{tmp}"), None);
    let result_local = ctx.allocate_local(format!("__yul_addmod_r_{tmp}"), None);

    if !lower_yul_expression(a_expr, state, ctx, instructions) {
        return false;
    }
    instructions.push(Instruction::StoreLocal(a_local));
    if !lower_yul_expression(b_expr, state, ctx, instructions) {
        return false;
    }
    instructions.push(Instruction::StoreLocal(b_local));
    if !lower_yul_expression(m_expr, state, ctx, instructions) {
        return false;
    }
    instructions.push(Instruction::StoreLocal(m_local));

    // EVM addmod(a, b, 0) == 0.
    let nonzero = ctx.next_label();
    let done = ctx.next_label();
    instructions.push(Instruction::LoadLocal(m_local));
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::zero(),
    )));
    instructions.push(Instruction::BinaryOp(BinaryOperator::Eq));
    instructions.push(Instruction::JumpIf { target: nonzero });
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::zero(),
    )));
    instructions.push(Instruction::Jump { target: done });

    instructions.push(Instruction::Label(nonzero));
    emit_u256_addmod_ir(ctx, instructions, a_local, b_local, m_local);
    instructions.push(Instruction::StoreLocal(result_local));
    instructions.push(Instruction::LoadLocal(result_local));
    instructions.push(Instruction::Label(done));
    let _ = state;
    true
}

/// Emit `mulmod(a, b, m)` — `(a * b) mod m` with full 512-bit intermediate.
/// Keep operands on the stack until the shared wide arithmetic routine
/// consumes them. Nested calls cannot overwrite arguments of the outer
/// operation, and unrolled blocks need no per-multiplication locals.
pub(crate) fn lower_yul_mulmod(
    a_expr: &solang_parser::pt::YulExpression,
    b_expr: &solang_parser::pt::YulExpression,
    m_expr: &solang_parser::pt::YulExpression,
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> bool {
    for operand in [a_expr, b_expr, m_expr] {
        if !lower_yul_expression(operand, state, ctx, instructions) {
            return false;
        }
    }
    let zero = ctx.next_label();
    let done = ctx.next_label();
    instructions.extend([Instruction::Dup, Instruction::JumpIf { target: zero }]);
    instructions.push(Instruction::CallFunction {
        name: MULMOD_HELPER.to_owned(),
        arg_count: 3,
    });
    instructions.extend([
        Instruction::Jump { target: done },
        Instruction::Label(zero),
        Instruction::Drop(ValueType::Any),
        Instruction::Drop(ValueType::Any),
        Instruction::Drop(ValueType::Any),
        Instruction::PushLiteral(LiteralValue::Integer(BigInt::zero())),
        Instruction::Label(done),
    ]);
    true
}

/// Emit `signextend(byte_index, value)` — sign-extend the low `8*(byte_index+1)`
/// bits of `value` to 256 bits. EVM signextend(b, x) treats x as a signed
/// integer of width `8*(b+1)` and widens to 256 bits; `b >= 31` is a no-op.
pub(crate) fn lower_yul_signextend(
    byte_index_expr: &solang_parser::pt::YulExpression,
    value_expr: &solang_parser::pt::YulExpression,
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> bool {
    let tmp = ctx.next_label();
    let b_local = ctx.allocate_local(format!("__yul_se_b_{tmp}"), None);
    let x_local = ctx.allocate_local(format!("__yul_se_x_{tmp}"), None);

    if !lower_yul_expression(byte_index_expr, state, ctx, instructions) {
        return false;
    }
    instructions.push(Instruction::StoreLocal(b_local));
    if !lower_yul_expression(value_expr, state, ctx, instructions) {
        return false;
    }
    instructions.push(Instruction::StoreLocal(x_local));

    // b >= 31 -> no-op (value already 256 bits).
    let extend = ctx.next_label();
    let done = ctx.next_label();
    instructions.push(Instruction::LoadLocal(b_local));
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::from(31u32),
    )));
    instructions.push(Instruction::BinaryOp(BinaryOperator::Lt));
    instructions.push(Instruction::JumpIf { target: extend });
    instructions.push(Instruction::LoadLocal(x_local));
    instructions.push(Instruction::Jump { target: done });

    // bit_width = 8 * (b + 1); sign_bit = 1 << (bit_width - 1); mask = sign_bit - 1
    // result = (x & mask) - (x & sign_bit)   (two's-complement sign extension)
    instructions.push(Instruction::Label(extend));
    // bit_width = 8*(b+1)
    instructions.push(Instruction::LoadLocal(b_local));
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::one(),
    )));
    instructions.push(Instruction::BinaryOp(BinaryOperator::Add));
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::from(8u32),
    )));
    instructions.push(Instruction::BinaryOp(BinaryOperator::Mul));
    let bw_local = ctx.allocate_local(format!("__yul_se_bw_{tmp}"), None);
    instructions.push(Instruction::StoreLocal(bw_local));
    // sign_bit = 1 << (bw - 1)
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::one(),
    )));
    instructions.push(Instruction::LoadLocal(bw_local));
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::one(),
    )));
    instructions.push(Instruction::BinaryOp(BinaryOperator::Sub));
    instructions.push(Instruction::BinaryOp(BinaryOperator::Shl));
    let sign_local = ctx.allocate_local(format!("__yul_se_sign_{tmp}"), None);
    instructions.push(Instruction::StoreLocal(sign_local));
    // mask = sign_bit - 1
    instructions.push(Instruction::LoadLocal(sign_local));
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::one(),
    )));
    instructions.push(Instruction::BinaryOp(BinaryOperator::Sub));
    let mask_local = ctx.allocate_local(format!("__yul_se_mask_{tmp}"), None);
    instructions.push(Instruction::StoreLocal(mask_local));
    // result = (x & mask) - (x & sign_bit)
    instructions.push(Instruction::LoadLocal(x_local));
    instructions.push(Instruction::LoadLocal(mask_local));
    instructions.push(Instruction::BinaryOp(BinaryOperator::BitAnd));
    instructions.push(Instruction::LoadLocal(x_local));
    instructions.push(Instruction::LoadLocal(sign_local));
    instructions.push(Instruction::BinaryOp(BinaryOperator::BitAnd));
    instructions.push(Instruction::BinaryOp(BinaryOperator::Sub));
    instructions.push(Instruction::Label(done));
    let _ = state;
    true
}

/// Emit `mcopy(dst, src, len)` — copy `len` bytes from `__yul_memory[src..]` to
/// `__yul_memory[dst..]`. NeoVM MEMCPY already does exactly this with a Buffer
/// destination; yul memory is a Buffer, so this is a direct MEMCPY.
pub(crate) fn lower_yul_mcopy(
    dst_expr: &solang_parser::pt::YulExpression,
    src_expr: &solang_parser::pt::YulExpression,
    len_expr: &solang_parser::pt::YulExpression,
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> bool {
    let mem_local = state.ensure_memory(ctx);
    let tmp = ctx.next_label();
    let dst_local = ctx.allocate_local(format!("__yul_mcopy_dst_{tmp}"), None);
    let src_local = ctx.allocate_local(format!("__yul_mcopy_src_{tmp}"), None);
    let len_local = ctx.allocate_local(format!("__yul_mcopy_len_{tmp}"), None);

    if !lower_yul_expression(dst_expr, state, ctx, instructions) {
        return false;
    }
    instructions.push(Instruction::StoreLocal(dst_local));
    if !lower_yul_expression(src_expr, state, ctx, instructions) {
        return false;
    }
    instructions.push(Instruction::StoreLocal(src_local));
    if !lower_yul_expression(len_expr, state, ctx, instructions) {
        return false;
    }
    instructions.push(Instruction::StoreLocal(len_local));

    // MEMCPY(mem, dst, mem, src, len) — src is the same Buffer.
    instructions.push(Instruction::LoadLocal(mem_local));
    instructions.push(Instruction::LoadLocal(dst_local));
    instructions.push(Instruction::LoadLocal(mem_local));
    instructions.push(Instruction::LoadLocal(src_local));
    instructions.push(Instruction::LoadLocal(len_local));
    instructions.push(Instruction::MemCpy);
    let _ = state;
    true
}

/// Emit `mstore(offset, value)` — copy the 32 big-endian bytes of `value`
/// into `__yul_memory[offset .. offset+32]`.
pub(crate) fn lower_yul_mstore(
    offset_expr: &solang_parser::pt::YulExpression,
    value_expr: &solang_parser::pt::YulExpression,
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> bool {
    let mem_local = state.ensure_memory(ctx);

    // Fixed bytes and Yul string literals are left aligned in memory.
    // Copy them in source order, including trailing zeros. Reversing them
    // through the integer path would change the hash of overlapping writes.
    use solang_parser::pt::YulExpression as Expr;
    let literal = match value_expr {
        Expr::HexStringLiteral(part, _) => decode_hex_segments(std::slice::from_ref(part)),
        Expr::StringLiteral(part, _) => Some(string_literal_bytes(std::slice::from_ref(part))),
        _ => None,
    };
    let fixed = match value_expr {
        Expr::Variable(id) if !state.yul_locals.contains_key(&id.name) => matches!(
            ctx.variable_type(&id.name),
            Some(ValueType::ByteArray {
                fixed_len: Some(32)
            })
        ),
        _ => false,
    };
    if literal.is_some() || fixed {
        instructions.push(Instruction::LoadLocal(mem_local));
        if !lower_yul_expression(offset_expr, state, ctx, instructions) {
            return false;
        }
        if let Some(mut bytes) = literal {
            if bytes.len() > 32 {
                return false;
            }
            bytes.resize(32, 0);
            instructions.push(Instruction::PushLiteral(LiteralValue::ByteArray(bytes)));
        } else if !lower_yul_expression(value_expr, state, ctx, instructions) {
            return false;
        }
        instructions.extend([
            Instruction::PushLiteral(LiteralValue::Integer(BigInt::zero())),
            Instruction::PushLiteral(LiteralValue::Integer(32.into())),
            Instruction::MemCpy,
        ]);
        return true;
    }

    // Evaluate value first and stash it in a local so BE-encoding can work
    // without juggling offset on the stack at the same time.
    if !lower_yul_expression(value_expr, state, ctx, instructions) {
        return false;
    }
    let tmp_id = ctx.next_label();
    let value_local = ctx.allocate_local(format!("__yul_mstore_value_{tmp_id}"), None);
    instructions.push(Instruction::StoreLocal(value_local));

    // Evaluate offset into its own local (kept as a NeoVM integer).
    if !lower_yul_expression(offset_expr, state, ctx, instructions) {
        return false;
    }
    let offset_local = ctx.allocate_local(format!("__yul_mstore_offset_{tmp_id}"), None);
    instructions.push(Instruction::StoreLocal(offset_local));

    // Build the 32-byte BE encoding of `value` in a scratch buffer. Mirror
    // the well-worn `coerce_to_fixed_bytes(32, reverse=true)` recipe used by
    // bytesN(..) casts: LE bytes from Convert→ByteArray, MEMCPY into a
    // fresh 32-byte zero buffer at offset 0, then REVERSEITEMS in place.
    instructions.push(Instruction::LoadLocal(value_local));
    instructions.push(Instruction::Convert {
        target: ConvertTarget::ByteArray,
    });
    let src_local = ctx.allocate_local(format!("__yul_mstore_src_{tmp_id}"), None);
    instructions.push(Instruction::StoreLocal(src_local));

    let scratch_local = ctx.allocate_local(format!("__yul_mstore_scratch_{tmp_id}"), None);
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::from(32u64),
    )));
    instructions.push(Instruction::NewBuffer);
    instructions.push(Instruction::StoreLocal(scratch_local));

    // count = min(src.len(), 32)
    let size_local = ctx.allocate_local(format!("__yul_mstore_size_{tmp_id}"), None);
    let count_local = ctx.allocate_local(format!("__yul_mstore_count_{tmp_id}"), None);
    instructions.push(Instruction::LoadLocal(src_local));
    instructions.push(Instruction::GetSize);
    instructions.push(Instruction::StoreLocal(size_local));

    let ge_label = ctx.next_label();
    let end_label = ctx.next_label();
    instructions.push(Instruction::LoadLocal(size_local));
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::from(32u64),
    )));
    instructions.push(Instruction::BinaryOp(BinaryOperator::Lt));
    instructions.push(Instruction::JumpIf { target: ge_label });
    instructions.push(Instruction::LoadLocal(size_local));
    instructions.push(Instruction::StoreLocal(count_local));
    instructions.push(Instruction::Jump { target: end_label });
    instructions.push(Instruction::Label(ge_label));
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::from(32u64),
    )));
    instructions.push(Instruction::StoreLocal(count_local));
    instructions.push(Instruction::Label(end_label));

    // Copy LE bytes into scratch[0 .. count].
    instructions.push(Instruction::LoadLocal(scratch_local));
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::zero(),
    )));
    instructions.push(Instruction::LoadLocal(src_local));
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::zero(),
    )));
    instructions.push(Instruction::LoadLocal(count_local));
    instructions.push(Instruction::MemCpy);
    // Real NeoVM MEMCPY: Pop 5, Push 0. Load scratch explicitly.
    instructions.push(Instruction::LoadLocal(scratch_local));
    instructions.push(Instruction::ReverseItems);

    // Copy scratch → __yul_memory[offset .. offset+32].
    instructions.push(Instruction::LoadLocal(mem_local));
    instructions.push(Instruction::LoadLocal(offset_local));
    instructions.push(Instruction::LoadLocal(scratch_local));
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::zero(),
    )));
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::from(32u64),
    )));
    instructions.push(Instruction::MemCpy);
    // Real NeoVM MEMCPY: Pop 5, Push 0. Nothing to discard.
    true
}

/// Emit `mload(offset)` — read 32 bytes from `__yul_memory[offset..offset+32]`,
/// decoded as a big-endian uint256.
pub(crate) fn lower_yul_mload(
    offset_expr: &solang_parser::pt::YulExpression,
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> bool {
    let mem_local = state.ensure_memory(ctx);

    // SUBSTR wants [bytes, index, count] — push in that order.
    instructions.push(Instruction::LoadLocal(mem_local));
    if !lower_yul_expression(offset_expr, state, ctx, instructions) {
        return false;
    }
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::from(32u64),
    )));
    instructions.push(Instruction::Substr);

    // CONVERT→ByteArray yields an immutable ByteString (0x28), which
    // REVERSEITEMS rejects. Canonicalize the slice to bytes first, then
    // materialize it as a mutable Buffer before reversing into LE.
    instructions.push(Instruction::Convert {
        target: ConvertTarget::ByteArray,
    });
    crate::ir::materialize_byte_array_buffer(ctx, instructions, true);
    instructions.push(Instruction::Convert {
        target: ConvertTarget::Integer,
    });
    true
}

/// Emit `return(offset, length)` — terminate the function with the memory
/// slice as its return value. When the enclosing function's declared single
/// return type is an integer, re-interpret the slice as BE-packed uint so
/// the main-frame RET emits the expected 32-byte value; otherwise hand the
/// raw buffer to RET.
pub(crate) fn lower_yul_return(
    offset_expr: &solang_parser::pt::YulExpression,
    length_expr: &solang_parser::pt::YulExpression,
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> bool {
    let mem_local = state.ensure_memory(ctx);

    instructions.push(Instruction::LoadLocal(mem_local));
    if !lower_yul_expression(offset_expr, state, ctx, instructions) {
        return false;
    }
    if !lower_yul_expression(length_expr, state, ctx, instructions) {
        return false;
    }
    instructions.push(Instruction::Substr);

    // Decide the canonical return shape. If the function is declared
    // `returns (uintN)` / `returns (intN)` / `returns (bool)` (single
    // scalar), re-interpret the BE-packed slice as an integer so the
    // main-frame RET emits the spec-matching 32-byte value. Otherwise
    // leave the raw buffer.
    let return_types = ctx.return_types();
    let want_integer = return_types.len() == 1
        && matches!(
            return_types[0],
            ValueType::Integer { .. } | ValueType::Boolean
        );

    if want_integer {
        // CONVERT→ByteArray yields an immutable ByteString (0x28), which
        // REVERSEITEMS rejects. Materialize the BE slice as a mutable Buffer,
        // reverse it into LE, then convert to the integer expected by RET.
        instructions.push(Instruction::Convert {
            target: ConvertTarget::ByteArray,
        });
        crate::ir::materialize_byte_array_buffer(ctx, instructions, true);
        instructions.push(Instruction::Convert {
            target: ConvertTarget::Integer,
        });
    }

    instructions.push(Instruction::Return);
    true
}

/// Emit `tstore(slot, value)` using the invocation-wide static map.
/// Stack shape for NeoVM SETITEM (0xD0): bottom → top = [collection, key, value].
/// After the op, the map has been mutated in place and the stack is empty.
pub(crate) fn lower_yul_tstore(
    slot_expr: &solang_parser::pt::YulExpression,
    value_expr: &solang_parser::pt::YulExpression,
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> bool {
    // Push [map, slot, value] in the order SETITEM expects.
    instructions.push(Instruction::LoadTransientMap);
    if !lower_yul_expression(slot_expr, state, ctx, instructions) {
        return false;
    }
    if !lower_yul_expression(value_expr, state, ctx, instructions) {
        return false;
    }
    instructions.push(Instruction::ArraySet); // SETITEM 0xD0 — also works on Maps.
    true
}

/// Emit `tload(slot)` — read the value stored under `slot` in the transient
/// map, or `0` if the slot was never tstore'd in this invocation. Uses
/// HASKEY to branch so that missing keys fall through to PUSH0 instead of
/// raising `PICKITEM: key not found`.
///
/// Generated shape (pseudocode):
///     if HAS_KEY(map, slot) { push(map_slot); } else { push(0); }
pub(crate) fn lower_yul_tload(
    slot_expr: &solang_parser::pt::YulExpression,
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> bool {
    // Stash the slot in a local so we can use it twice (once for HASKEY,
    // once for PICKITEM) without re-evaluating the expression.
    let tmp_id = ctx.next_label();
    let slot_local = ctx.allocate_local(format!("__yul_tload_slot_{tmp_id}"), None);
    if !lower_yul_expression(slot_expr, state, ctx, instructions) {
        return false;
    }
    instructions.push(Instruction::StoreLocal(slot_local));

    // HASKEY pops [collection, key] and pushes Boolean. NeoVM JMPIFNOT_L
    // branches on falsy, so we jump to the "push 0" arm when the key is
    // absent. IR's JumpIf has the same "jump when false" semantic
    // (see lower_yul_mstore above for the pattern).
    let missing_label = ctx.next_label();
    let end_label = ctx.next_label();

    instructions.push(Instruction::LoadTransientMap);
    instructions.push(Instruction::LoadLocal(slot_local));
    instructions.push(Instruction::HasKey);
    instructions.push(Instruction::JumpIf {
        target: missing_label,
    });

    // key present → push map[slot]
    instructions.push(Instruction::LoadTransientMap);
    instructions.push(Instruction::LoadLocal(slot_local));
    instructions.push(Instruction::ArrayGet); // PICKITEM 0xCE — works on Maps.
    instructions.push(Instruction::Jump { target: end_label });

    // key absent → push 0 (EIP-1153 default for unset transient slot)
    instructions.push(Instruction::Label(missing_label));
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::zero(),
    )));

    instructions.push(Instruction::Label(end_label));
    true
}

/// Task #184 — emit `returndatacopy(dst, src, len)`.
///
/// EVM semantics: copy `len` bytes from the last-call returndata buffer
/// (starting at offset `src`) into yul memory at offset `dst`. If
/// `src + len > returndatasize()`, the contract MUST revert with
/// `Panic(0x32)` (read past returndatasize). When `len == 0`, the opcode
/// is a strict no-op regardless of `src`/`dst`.
///
/// Task #184 surface: the minimal harness (`batch76_zz4`) exercises the
/// "no preceding external call" case where `returndatasize() == 0`, so the
/// bounds check always fires on any non-zero-length read. We still
/// implement the full `MemCpy` path so a follow-up task can populate
/// `__yul_returndata` after external calls without revisiting this lower.
///
/// Generated shape (pseudocode):
/// ```text
///   // 1. Evaluate & stash args.
///   let dst = <dst_expr>;
///   let src = <src_expr>;
///   let len = <len_expr>;
///
///   // 2. Zero-length fast path (EVM spec: no-op even if src >= rdsize).
///   if len != 0 {
///     // 3. Bounds check: src + len > returndatasize() → revert.
///     if src + len > __yul_returndata.size() {
///       throw "returndata: read past returndatasize";
///     }
///
///     // 4. Copy.
///     MEMCPY(__yul_memory, dst, __yul_returndata, src, len);
///   }
/// ```
///
/// Diagnostic shape on the bounds-check fault: the exception message is
/// `THROW: returndata: read past returndatasize`, which contains the
/// `"returndata"` substring the `batch76_zz4` harness accepts as a clean
/// underflow marker (see `tests/fuzz_tests/batches_66_80.rs`).
pub(crate) fn lower_yul_returndatacopy(
    dst_expr: &solang_parser::pt::YulExpression,
    src_expr: &solang_parser::pt::YulExpression,
    len_expr: &solang_parser::pt::YulExpression,
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> bool {
    let mem_local = state.ensure_memory(ctx);
    let rd_local = state.ensure_returndata(ctx);

    // Evaluate dst, src, len in that order (yul's left-to-right semantic) and
    // stash each in its own local so the bounds check and MEMCPY can reference
    // them multiple times without re-evaluating (which would double any side
    // effects in the source expressions).
    let tmp_id = ctx.next_label();

    if !lower_yul_expression(dst_expr, state, ctx, instructions) {
        return false;
    }
    let dst_local = ctx.allocate_local(format!("__yul_rdc_dst_{tmp_id}"), None);
    instructions.push(Instruction::StoreLocal(dst_local));

    if !lower_yul_expression(src_expr, state, ctx, instructions) {
        return false;
    }
    let src_local = ctx.allocate_local(format!("__yul_rdc_src_{tmp_id}"), None);
    instructions.push(Instruction::StoreLocal(src_local));

    if !lower_yul_expression(len_expr, state, ctx, instructions) {
        return false;
    }
    let len_local = ctx.allocate_local(format!("__yul_rdc_len_{tmp_id}"), None);
    instructions.push(Instruction::StoreLocal(len_local));

    let skip_label = ctx.next_label(); // target for len == 0 fast path
    let ok_label = ctx.next_label(); // target for (src+len) <= rdsize branch

    // Fast path: if `len == 0`, skip the whole copy (including the bounds
    // check — EVM spec treats zero-length returndatacopy as a no-op even
    // when returndatasize() is 0).
    //
    //   LoadLocal(len); Push(0); BinaryOp(Ne) → Boolean(len != 0)
    //   JumpIf(skip_label)   — IR JumpIf = JMPIFNOT: branches when falsy,
    //                          i.e. when (len != 0) is false, i.e. len == 0.
    instructions.push(Instruction::LoadLocal(len_local));
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::zero(),
    )));
    instructions.push(Instruction::BinaryOp(BinaryOperator::Ne));
    instructions.push(Instruction::JumpIf { target: skip_label });

    // Bounds check: compute (src + len) and compare with returndatasize.
    //
    //   Push (src + len)
    //   Push rdsize
    //   Compute (src + len) <= rdsize  ⇒  push Boolean
    //   JumpIf(ok_label) — branches when falsy, so we fall through to the
    //   "throw" arm when (src + len) > rdsize.
    instructions.push(Instruction::LoadLocal(src_local));
    instructions.push(Instruction::LoadLocal(len_local));
    instructions.push(Instruction::BinaryOp(BinaryOperator::Add));

    instructions.push(Instruction::LoadLocal(rd_local));
    instructions.push(Instruction::GetSize);

    instructions.push(Instruction::BinaryOp(BinaryOperator::Le));
    instructions.push(Instruction::JumpIf { target: ok_label });

    // Fault arm: push a descriptive error message and THROW. The runtime's
    // `execute_flow_exceptions` UTF-8-lossies the payload into the exception
    // message with a `THROW: ` prefix, producing `THROW: returndata: read
    // past returndatasize`. The `"returndata"` substring matches the
    // `batch76_zz4` harness's `clean_underflow` acceptance set.
    instructions.push(Instruction::PushLiteral(LiteralValue::String(
        b"returndata: read past returndatasize".to_vec(),
    )));
    instructions.push(Instruction::Throw);

    // OK arm: execute the copy.
    //
    //   MemCpy stack order (bottom → top): [dst, dst_offset, src, src_offset, count]
    //   → copy src[src_offset .. src_offset+count] into dst[dst_offset .. dst_offset+count]
    //   → leaves dst on the stack; we `Drop` it because the buffer was
    //     already stored via the `__yul_memory` local.
    instructions.push(Instruction::Label(ok_label));
    instructions.push(Instruction::LoadLocal(mem_local));
    instructions.push(Instruction::LoadLocal(dst_local));
    instructions.push(Instruction::LoadLocal(rd_local));
    instructions.push(Instruction::LoadLocal(src_local));
    instructions.push(Instruction::LoadLocal(len_local));
    instructions.push(Instruction::MemCpy);
    // Real NeoVM MEMCPY: Pop 5, Push 0. Nothing to discard.

    // Skip target: zero-length fast path and end of the non-fault path meet
    // here. The `ok_label` arm falls through to `skip_label`; both paths
    // continue with the next yul statement.
    instructions.push(Instruction::Label(skip_label));
    true
}

/// Task #201 — lower a yul environment/block/tx accessor to the matching Neo N3
/// syscall or native call. Mirrors the high-level lowerings in
/// `src/ir/ir_expressions/member_access/runtime_values.rs` so yul and Solidity
/// stay consistent. The value is left on the NeoVM stack.
pub(crate) fn lower_yul_env_call(
    call: &solang_parser::pt::YulFunctionCall,
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> bool {
    let name = call.id.name.as_str();
    // All env accessors are nullary except blockhash(uint) / balance(addr) /
    // extcodesize(addr) / extcodecopy(addr, dst, len) / extcodehash(addr).
    let expected = match name {
        "blockhash" | "balance" | "extcodesize" | "extcodehash" => 1,
        "extcodecopy" => 3,
        _ => 0,
    };
    if call.arguments.len() != expected {
        return false;
    }
    // Lower any arguments first (in declaration order).
    for arg in &call.arguments {
        if !lower_yul_expression(arg, state, ctx, instructions) {
            return false;
        }
    }
    match name {
        "number" => instructions.push(Instruction::LoadRuntimeValue(RuntimeValue::BlockNumber)),
        "timestamp" => {
            instructions.push(Instruction::LoadRuntimeValue(RuntimeValue::BlockTimestamp))
        }
        "origin" => instructions.push(Instruction::LoadRuntimeValue(RuntimeValue::TxOrigin)),
        "gas" => instructions.push(Instruction::CallBuiltin {
            builtin: BuiltinCall::Syscall("System.Runtime.GasLeft".to_string()),
            arg_count: 0,
        }),
        "gasprice" | "basefee" | "blobbasefee" => instructions.push(Instruction::CallBuiltin {
            builtin: BuiltinCall::NativeCall {
                contract: NativeContract::Policy,
                method: "getFeePerByte".to_string(),
            },
            arg_count: 0,
        }),
        "gaslimit" => instructions.push(Instruction::CallBuiltin {
            builtin: BuiltinCall::NativeCall {
                contract: NativeContract::Policy,
                method: "getExecFeeFactor".to_string(),
            },
            arg_count: 0,
        }),
        "chainid" => instructions.push(Instruction::CallBuiltin {
            builtin: BuiltinCall::Syscall("System.Runtime.GetNetwork".to_string()),
            arg_count: 0,
        }),
        "coinbase" => {
            // dBFT has no PoW miner; return address(0) (20 zero bytes).
            instructions.push(Instruction::PushLiteral(LiteralValue::ByteArray(vec![
                0u8;
                20
            ])));
        }
        "difficulty" | "prevrandao" => instructions.push(Instruction::CallBuiltin {
            builtin: BuiltinCall::Syscall("System.Runtime.GetRandom".to_string()),
            arg_count: 0,
        }),
        "blockhash" => {
            // Ledger.getBlock(n).hash with null-guard → bytes32(0).
            instructions.push(Instruction::CallBuiltin {
                builtin: BuiltinCall::NativeCall {
                    contract: NativeContract::Ledger,
                    method: "getBlock".to_string(),
                },
                arg_count: 1,
            });
            let notnull = ctx.next_label();
            let end = ctx.next_label();
            instructions.push(Instruction::Dup);
            instructions.push(Instruction::PushLiteral(LiteralValue::Null));
            instructions.push(Instruction::BinaryOp(BinaryOperator::Eq));
            instructions.push(Instruction::JumpIf { target: notnull });
            instructions.push(Instruction::Drop(ValueType::Any));
            instructions.push(Instruction::PushLiteral(LiteralValue::ByteArray(vec![
                0u8;
                32
            ])));
            instructions.push(Instruction::Jump { target: end });
            instructions.push(Instruction::Label(notnull));
            instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                BigInt::zero(),
            )));
            instructions.push(Instruction::ArrayGet);
            instructions.push(Instruction::Label(end));
        }
        "selfbalance" => {
            // selfbalance() = address(this).balance. Neo has no `address(this)`
            // intrinsic that yields the executing contract's own hash directly,
            // but GetContractScriptHash via ContractManagement is overkill.
            // The simplest conformant lowering: push the contract's own script
            // hash (GetCallingScriptHash is wrong for self; use the entry
            // script hash which IS the executing contract at top-level calls,
            // and the calling script hash for internal calls — but for
            // selfbalance the contract is always the current context).
            // Neo N3 exposes the current contract hash via
            // `System.Runtime.GetExecutingScriptHash`.
            instructions.push(Instruction::CallBuiltin {
                builtin: BuiltinCall::Syscall("System.Runtime.GetExecutingScriptHash".to_string()),
                arg_count: 0,
            });
            instructions.push(Instruction::CallBuiltin {
                builtin: BuiltinCall::NativeCall {
                    contract: NativeContract::Gas,
                    method: "balanceOf".to_string(),
                },
                arg_count: 1,
            });
        }
        "balance" => instructions.push(Instruction::CallBuiltin {
            builtin: BuiltinCall::NativeCall {
                contract: NativeContract::Gas,
                method: "balanceOf".to_string(),
            },
            arg_count: 1,
        }),
        "extcodesize" => {
            // Neo has no EVM bytecode; approximate contract existence via
            // ContractManagement.isContract(addr) → 0/1 length.
            instructions.push(Instruction::CallBuiltin {
                builtin: BuiltinCall::NativeCall {
                    contract: NativeContract::ContractManagement,
                    method: "isContract".to_string(),
                },
                arg_count: 1,
            });
        }
        "extcodehash" => {
            // No EVM code hash on Neo; return bytes32(0).
            instructions.push(Instruction::Drop(ValueType::Any));
            instructions.push(Instruction::PushLiteral(LiteralValue::ByteArray(vec![
                0u8;
                32
            ])));
        }
        "extcodecopy" => {
            // extcodecopy(addr, dst, len): no EVM code; zero-fill memory[dst..].
            // Stack: [addr, dst, len]. Drop addr, NewBuffer(len), MEMCPY.
            let tmp = ctx.next_label();
            let dst_local = ctx.allocate_local(format!("__yul_extcc_dst_{tmp}"), None);
            let len_local = ctx.allocate_local(format!("__yul_extcc_len_{tmp}"), None);
            let zero_local = ctx.allocate_local(format!("__yul_extcc_zero_{tmp}"), None);
            let mem_local = state.ensure_memory(ctx);
            // Stack: [addr, dst, len] — stash len then dst, drop addr.
            instructions.push(Instruction::StoreLocal(len_local));
            instructions.push(Instruction::StoreLocal(dst_local));
            instructions.push(Instruction::Drop(ValueType::Any));
            instructions.push(Instruction::LoadLocal(len_local));
            instructions.push(Instruction::NewBuffer);
            instructions.push(Instruction::StoreLocal(zero_local));
            instructions.push(Instruction::LoadLocal(mem_local));
            instructions.push(Instruction::LoadLocal(dst_local));
            instructions.push(Instruction::LoadLocal(zero_local));
            instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                BigInt::zero(),
            )));
            instructions.push(Instruction::LoadLocal(len_local));
            instructions.push(Instruction::MemCpy);
            // extcodecopy returns nothing; push a dummy 0 for statement-form Drop.
            instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                BigInt::zero(),
            )));
        }
        _ => return false,
    }
    let _ = state; // state is used via ensure_memory in extcodecopy arm
    true
}
