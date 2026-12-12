use super::*;

mod environment;
pub(crate) use environment::*;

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
    emit_u256_unchecked_mul_ir(instructions);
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
    emit_u256_unchecked_mul_ir(instructions);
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

/// Solidity bytes32 is a big-endian byte string at the ABI boundary.
/// Arithmetic instructions instead consume signed NeoVM integers. Reverse
/// a private slice so using an argument as a word cannot mutate the caller.
pub(super) fn numeric_operand(
    expr: &solang_parser::pt::YulExpression,
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> bool {
    if !lower_yul_expression(expr, state, ctx, out) {
        return false;
    }
    let ty = solidity_operand_type(expr, state, ctx);
    if let Some(ValueType::ByteArray {
        fixed_len: Some(width),
    }) = ty
    {
        let bytes = ctx.next_label();
        let done = ctx.next_label();
        out.extend([
            Instruction::Dup,
            Instruction::IsType {
                target: ConvertTarget::Integer,
            },
            Instruction::JumpIf { target: bytes },
            Instruction::Jump { target: done },
            Instruction::Label(bytes),
        ]);
        // A Solidity bytesN is left-aligned in the 256-bit stack word.
        // Pad short selectors on the right before bitwise operations.
        if width < 32 {
            out.extend([
                Instruction::PushLiteral(LiteralValue::ByteArray(vec![0; 32 - usize::from(width)])),
                Instruction::CallBuiltin {
                    builtin: BuiltinCall::BytesConcat,
                    arg_count: 2,
                },
                Instruction::Convert {
                    target: ConvertTarget::Buffer,
                },
            ]);
        } else {
            out.extend([
                Instruction::PushLiteral(LiteralValue::int(0)),
                Instruction::PushLiteral(LiteralValue::int(32)),
                Instruction::Substr,
            ]);
        }
        reverse_word(out);
        out.push(Instruction::Label(done));
    }
    true
}

/// Yul modular arithmetic returns zero for a zero modulus.
pub(crate) fn lower_yul_modular(
    helper: &str,
    operands: &[solang_parser::pt::YulExpression],
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> bool {
    if operands.len() != 3 {
        return false;
    }
    for operand in operands {
        if !numeric_operand(operand, state, ctx, instructions) {
            return false;
        }
    }
    let zero = ctx.next_label();
    let done = ctx.next_label();
    instructions.extend([Instruction::Dup, Instruction::JumpIf { target: zero }]);
    instructions.push(Instruction::CallFunction {
        name: helper.to_owned(),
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

/// Operands are already evaluated, with the divisor at the top. Every Yul
/// division returns zero for a zero divisor. Solidity's checked panic belongs
/// only to the high-level operators.
pub(super) fn emit_yul_division(name: &str, ctx: &mut LoweringContext, out: &mut Vec<Instruction>) {
    use Instruction::{BinaryOp, Drop, Dup, Jump, JumpIf, Label, PushLiteral};
    let zero = ctx.next_label();
    let done = ctx.next_label();
    let op = if name.ends_with("mod") {
        BinaryOperator::Mod
    } else {
        BinaryOperator::Div
    };
    out.extend([Dup, JumpIf { target: zero }]);
    if name.starts_with('s') {
        if op == BinaryOperator::Div {
            // MIN / -1 must wrap to MIN. NeoVM cannot materialize +2^255
            // even as an intermediate value, so bypass DIV for this pair.
            let divide = ctx.next_label();
            let min = -(BigInt::one() << 255usize);
            out.extend([
                Dup,
                PushLiteral(LiteralValue::int(-1)),
                BinaryOp(BinaryOperator::Eq),
                JumpIf { target: divide },
                Drop(ValueType::Any),
                Dup,
                PushLiteral(LiteralValue::Integer(min)),
                BinaryOp(BinaryOperator::Eq),
                Instruction::LogicalNot,
                JumpIf { target: done },
                PushLiteral(LiteralValue::int(-1)),
                Label(divide),
            ]);
        }
        out.push(BinaryOp(op));
    } else {
        emit_u256_arithmetic(ctx, out, op);
    }
    out.extend([
        Jump { target: done },
        Label(zero),
        Drop(ValueType::Any),
        Drop(ValueType::Any),
        PushLiteral(LiteralValue::int(0)),
        Label(done),
    ]);
}

/// Extend the low 8*(index+1) bits of a 256-bit word. No shift may
/// materialize the positive integer 2^255 on NeoVM.
pub(crate) fn lower_yul_signextend(
    byte_index_expr: &solang_parser::pt::YulExpression,
    value_expr: &solang_parser::pt::YulExpression,
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> bool {
    use Instruction::{BinaryOp, Dup, JumpIf, Label, LoadLocal, PushLiteral, StoreLocal};
    if let Some(index) = small_literal(byte_index_expr) {
        if !numeric_operand(value_expr, state, ctx, out) {
            return false;
        }
        if index < 31 {
            // ((x & low_bits) ^ sign) - sign
            let sign = BigInt::one() << (8 * index + 7);
            out.extend([
                PushLiteral(LiteralValue::Integer((&sign << 1usize) - 1)),
                BinaryOp(BinaryOperator::BitAnd),
                PushLiteral(LiteralValue::Integer(sign.clone())),
                BinaryOp(BinaryOperator::BitXor),
                PushLiteral(LiteralValue::Integer(sign)),
                BinaryOp(BinaryOperator::Sub),
            ]);
        }
        return true;
    }
    if !numeric_operand(byte_index_expr, state, ctx, out) {
        return false;
    }
    let done = ctx.next_label();
    let index = ctx.allocate_local(format!("__yul_se_index_{done}"), None);
    out.push(StoreLocal(index));
    if !numeric_operand(value_expr, state, ctx, out) {
        return false;
    }
    // Keep x on the stack when the unsigned index is 31 or larger.
    out.extend([LoadLocal(index), PushLiteral(LiteralValue::int(31))]);
    emit_u256_unsigned_compare(out, BinaryOperator::Lt);
    out.extend([
        JumpIf { target: done },
        PushLiteral(LiteralValue::int(1)),
        LoadLocal(index),
        PushLiteral(LiteralValue::int(8)),
        BinaryOp(BinaryOperator::Mul),
        PushLiteral(LiteralValue::int(7)),
        BinaryOp(BinaryOperator::Add),
        BinaryOp(BinaryOperator::Shl),
        Dup,
        StoreLocal(index),
        PushLiteral(LiteralValue::int(2)),
        BinaryOp(BinaryOperator::Mul),
        PushLiteral(LiteralValue::int(1)),
        BinaryOp(BinaryOperator::Sub),
        BinaryOp(BinaryOperator::BitAnd),
        LoadLocal(index),
        BinaryOp(BinaryOperator::BitXor),
        LoadLocal(index),
        BinaryOp(BinaryOperator::Sub),
        Label(done),
    ]);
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
    if !buffers::location(dst_expr, true, state, ctx, instructions)
        || !buffers::location(src_expr, false, state, ctx, instructions)
        || !lower_yul_expression(len_expr, state, ctx, instructions)
    {
        return false;
    }
    instructions.push(Instruction::MemCpy);
    true
}

pub(super) fn literal_word(value_expr: &solang_parser::pt::YulExpression) -> Option<Vec<u8>> {
    use solang_parser::pt::YulExpression as Expr;
    match value_expr {
        Expr::HexStringLiteral(part, _) => decode_hex_segments(std::slice::from_ref(part)),
        Expr::StringLiteral(part, _) => Some(string_literal_bytes(std::slice::from_ref(part))),
        _ => None,
    }
}

/// Encode a Yul value as the same big-endian word for memory and log topics.
pub(super) fn encode_word(
    value_expr: &solang_parser::pt::YulExpression,
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> bool {
    use Instruction::{BinaryOp, Convert, Dup, JumpIf, Label};
    let int = |n: u32| Instruction::PushLiteral(LiteralValue::Integer(n.into()));
    let literal = literal_word(value_expr);
    let ty = solidity_operand_type(value_expr, state, ctx);
    let width = match ty {
        Some(ValueType::ByteArray { fixed_len }) => fixed_len,
        _ => None,
    };
    if let Some(mut bytes) = literal {
        if bytes.len() > 32 {
            return false;
        }
        bytes.resize(32, 0);
        out.push(Instruction::PushLiteral(LiteralValue::ByteArray(bytes)));
    } else {
        if !lower_yul_expression(value_expr, state, ctx, out) {
            return false;
        }
        // Fixed bytes are left-aligned. Integers need big-endian encoding.
        if width != Some(32) {
            if ty == Some(ValueType::Address) {
                out.push(Convert {
                    target: ConvertTarget::ByteArray,
                });
            } else if width.is_none() {
                // A negative NeoVM integer has a minimal signed LE encoding.
                // Extend it with ones before reversing it into the EVM word.
                let positive = ctx.next_label();
                out.extend([
                    Dup,
                    int(0),
                    BinaryOp(BinaryOperator::Lt),
                    JumpIf { target: positive },
                    Convert {
                        target: ConvertTarget::ByteArray,
                    },
                    Instruction::PushLiteral(LiteralValue::ByteArray(vec![255; 32])),
                    Instruction::CallBuiltin {
                        builtin: BuiltinCall::BytesConcat,
                        arg_count: 2,
                    },
                    Label(positive),
                    Convert {
                        target: ConvertTarget::ByteArray,
                    },
                ]);
            }
            coerce_to_fixed_bytes(32, width.is_none(), ctx, out);
        }
    }
    true
}

/// Encode the source word once, then copy it into the same address space
/// used by mload. Typed memory buffers do not contain a length prefix.
pub(crate) fn lower_yul_mstore(
    offset_expr: &solang_parser::pt::YulExpression,
    value_expr: &solang_parser::pt::YulExpression,
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> bool {
    use Instruction::{BinaryOp, Drop, Dup, GetSize, JumpIf, Label, LoadLocal, MemCpy, StoreLocal};
    let int = |n: u32| Instruction::PushLiteral(LiteralValue::Integer(n.into()));
    if !encode_word(value_expr, state, ctx, out) {
        return false;
    }
    let id = ctx.next_label();
    let word = ctx.allocate_local(format!("__mstore_word_{id}"), None);
    out.push(StoreLocal(word));
    let Some((base, index)) = buffers::payload(offset_expr, state, ctx) else {
        out.push(LoadLocal(state.ensure_memory(ctx)));
        if !lower_yul_expression(offset_expr, state, ctx, out) {
            return false;
        }
        out.extend([LoadLocal(word), int(0), int(32), MemCpy]);
        return true;
    };
    if !buffers::writable(base, state, ctx, out) {
        return false;
    }
    let dst = ctx.allocate_local(format!("__mstore_dst_{id}"), None);
    let pos = ctx.allocate_local(format!("__mstore_pos_{id}"), None);
    out.push(StoreLocal(dst));
    if !index.emit(state, ctx, out) {
        return false;
    }
    // The last word can extend into ABI padding. Copy only visible bytes.
    let copy = ctx.next_label();
    let end = ctx.next_label();
    out.extend([
        StoreLocal(pos),
        LoadLocal(pos),
        LoadLocal(dst),
        GetSize,
        BinaryOp(BinaryOperator::Lt),
        JumpIf { target: end },
        LoadLocal(dst),
        LoadLocal(pos),
        LoadLocal(word),
        int(0),
        LoadLocal(dst),
        GetSize,
        LoadLocal(pos),
        BinaryOp(BinaryOperator::Sub),
        Dup,
        int(32),
        BinaryOp(BinaryOperator::Gt),
        JumpIf { target: copy },
        Drop(ValueType::Any),
        int(32),
        Label(copy),
        MemCpy,
        Label(end),
    ]);
    true
}

pub(super) fn reverse_word(out: &mut Vec<Instruction>) {
    out.extend([
        Instruction::Dup,
        Instruction::ReverseItems,
        Instruction::Convert {
            target: ConvertTarget::Integer,
        },
    ]);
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

    // SUBSTR has already made a private buffer. Reverse that slice in
    // place without allocating and copying a second word.
    reverse_word(instructions);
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
        // Assembly can return an arbitrary slice even from a bool/uint
        // method. Only one complete word represents a scalar. Keep other
        // lengths as bytes so callers can inspect the exact returndata.
        instructions.push(Instruction::Convert {
            target: ConvertTarget::ByteArray,
        });
        let dynamic = !matches!(
            length_expr,
            solang_parser::pt::YulExpression::NumberLiteral(..)
                | solang_parser::pt::YulExpression::HexNumberLiteral(..)
        );
        if dynamic || arrays::number(length_expr, 32) {
            let done = ctx.next_label();
            if dynamic {
                instructions.extend([
                    Instruction::Dup,
                    Instruction::GetSize,
                    Instruction::PushLiteral(LiteralValue::int(32)),
                    Instruction::BinaryOp(BinaryOperator::Eq),
                    Instruction::JumpIf { target: done },
                ]);
            }
            crate::ir::materialize_byte_array_buffer(ctx, instructions, true);
            instructions.push(Instruction::Convert {
                target: ConvertTarget::Integer,
            });
            if dynamic {
                instructions.push(Instruction::Label(done));
            }
        }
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
    use Instruction::{BinaryOp, JumpIf, Label, LoadLocal, StoreLocal};

    let skip = ctx.next_label();
    let ok = ctx.next_label();
    state.copies_return_data = true;
    let dst = ctx.allocate_local(format!("__rd_dst_{skip}"), None);
    let pos = ctx.allocate_local(format!("__rd_pos_{skip}"), None);
    let src = ctx.allocate_local(format!("__rd_src_{skip}"), None);
    let len = ctx.allocate_local(format!("__rd_len_{skip}"), None);
    if !buffers::location(dst_expr, true, state, ctx, instructions) {
        return false;
    }
    instructions.extend([StoreLocal(pos), StoreLocal(dst)]);
    if !lower_yul_expression(src_expr, state, ctx, instructions) {
        return false;
    }
    instructions.push(StoreLocal(src));
    if !lower_yul_expression(len_expr, state, ctx, instructions) {
        return false;
    }
    // JumpIf branches on false. Only the out-of-range case throws.
    instructions.extend([
        StoreLocal(len),
        LoadLocal(len),
        JumpIf { target: skip },
        LoadLocal(src),
        LoadLocal(len),
        BinaryOp(BinaryOperator::Add),
        Instruction::LoadReturnData,
        Instruction::GetSize,
        BinaryOp(BinaryOperator::Gt),
        JumpIf { target: ok },
        Instruction::PushLiteral(LiteralValue::String(
            b"returndata: read past returndatasize".to_vec(),
        )),
        Instruction::Throw,
        Label(ok),
        LoadLocal(dst),
        LoadLocal(pos),
        Instruction::LoadReturnData,
        LoadLocal(src),
        LoadLocal(len),
        Instruction::MemCpy,
        Label(skip),
    ]);
    true
}
