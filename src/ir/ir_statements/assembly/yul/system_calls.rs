//! STATICCALL adapters for scratch memory and Solidity bytes buffers.
use super::*;
use arrays::{args, number};
use solang_parser::pt::YulExpression;
use Instruction::{
    ArrayGet, BinaryOp, Dup, GetSize, Jump, JumpIf, Label, LoadLocal, LoadReturnData, StoreLocal,
    StoreReturnData, Swap,
};

fn int(value: usize) -> Instruction {
    Instruction::PushLiteral(LiteralValue::int(value))
}

pub(super) fn lower(
    input: &[YulExpression],
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> Option<()> {
    let [gas, address, src, size, dest, capacity] = input else {
        return None;
    };
    if !matches!(args(gas, "gas"), Some([])) {
        return None;
    }
    let target = match address {
        YulExpression::HexNumberLiteral(_, value, _) if history_address_literal(value) => {
            SystemTarget::History
        }
        YulExpression::Variable(id) if !state.yul_locals.contains_key(&id.name) => {
            constant_system_target(&id.name, ctx)?
        }
        _ => SystemTarget::Precompile(
            [2u16, 3, 4, 5, 256]
                .into_iter()
                .find(|&i| number(address, u64::from(i)))?,
        ),
    };
    if !matches!(
        target,
        SystemTarget::History | SystemTarget::Precompile(2..=5 | 256)
    ) {
        return None;
    }
    // A free pointer at 0x80 followed by six 32-byte MODEXP words
    // needs 320 bytes. P256VERIFY uses five words and an output word.
    state.wide_scratch |= matches!(target, SystemTarget::Precompile(5 | 256));
    let id = ctx.next_label();
    // Yul evaluates arguments right-to-left. Evaluate both locations
    // exactly once, even for zero capacity or a rejected request.
    let mut slot = |name: &str| ctx.allocate_local(format!("__system_call_{name}_{id}"), None);
    let cap = slot("capacity");
    let dst = slot("output");
    let to = slot("dest");
    let len = slot("size");
    let input = slot("input");
    let from = slot("src");
    let success = slot("ok");
    if !lower_yul_expression(capacity, state, ctx, out) {
        return None;
    }
    out.push(StoreLocal(cap));
    if !buffers::location(dest, true, state, ctx, out) {
        return None;
    }
    out.extend([StoreLocal(to), StoreLocal(dst)]);
    if !lower_yul_expression(size, state, ctx, out) {
        return None;
    }
    out.push(StoreLocal(len));
    if !buffers::location(src, false, state, ctx, out) {
        return None;
    }
    out.extend([StoreLocal(from), StoreLocal(input)]);

    let invalid = ctx.next_label();
    let result = ctx.next_label();
    let width = match target {
        SystemTarget::History => Some(32),
        SystemTarget::Precompile(256) => Some(160),
        _ => None,
    };
    if let Some(n) = width {
        out.extend([
            LoadLocal(len),
            int(n),
            BinaryOp(BinaryOperator::Eq),
            JumpIf { target: invalid },
        ]);
    }
    // Copy the input before writing any output, including overlapping
    // identity calls. Empty ranges must not dereference their offsets.
    let nonempty = ctx.next_label();
    let ready = ctx.next_label();
    out.extend([
        LoadLocal(len),
        int(0),
        BinaryOp(BinaryOperator::Eq),
        JumpIf { target: nonempty },
        int(0),
        Instruction::NewBuffer,
        Jump { target: ready },
        Label(nonempty),
        LoadLocal(input),
        LoadLocal(from),
        LoadLocal(len),
        Instruction::Substr,
        Label(ready),
    ]);
    match target {
        SystemTarget::History => {
            emit_history_word(invalid, ctx, out);
            out.push(int(1));
        }
        SystemTarget::Precompile(5) => {
            // The modular exponentiation helper returns (ok, data).
            out.extend([
                Instruction::CallFunction {
                    name: MODEXP.into(),
                    arg_count: 1,
                },
                Dup,
                int(1),
                ArrayGet,
                Swap,
                int(0),
                ArrayGet,
            ]);
        }
        SystemTarget::Precompile(index) => {
            emit_byte_precompile(index, out)?;
            out.push(int(1));
        }
    }
    if width.is_some() {
        out.extend([
            Jump { target: result },
            Label(invalid),
            Instruction::PushLiteral(LiteralValue::ByteArray(Vec::new())),
            // P256VERIFY succeeds with empty data for malformed inputs.
            int(usize::from(target != SystemTarget::History)),
            Label(result),
        ]);
    }
    let copy = ctx.next_label();
    let done = ctx.next_label();
    out.extend([
        StoreLocal(success),
        StoreReturnData,
        LoadReturnData,
        GetSize,
        JumpIf { target: done },
        LoadLocal(cap),
        JumpIf { target: done },
        LoadLocal(dst),
        LoadLocal(to),
        LoadReturnData,
        int(0),
        LoadLocal(cap),
        Dup,
        LoadReturnData,
        GetSize,
    ]);
    emit_u256_unsigned_compare(out, BinaryOperator::Gt);
    out.extend([
        JumpIf { target: copy },
        Instruction::Drop(ValueType::Any),
        LoadReturnData,
        GetSize,
        Label(copy),
        Instruction::MemCpy,
        Label(done),
        LoadLocal(success),
    ]);
    Some(())
}
