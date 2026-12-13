//! Dynamic bytes and strings in selector-prefixed ABI frames. Verify each
//! offset against the preceding tail and check bounds before taking slices.
use super::*;
use Instruction::{BinaryOp, Convert, Dup, GetSize, JumpIf, LoadLocal, StoreLocal, Substr};

fn int(n: usize) -> Instruction {
    Instruction::PushLiteral(LiteralValue::int(n))
}

// Buffer positions must fit in a NeoVM item. Check the high bytes
// before converting so a wide length cannot be truncated, or survive
// as a simulator big integer where SUBSTR needs an ordinary index.
fn read_index(data: &Instruction, pos: Instruction, failed: usize, out: &mut Vec<Instruction>) {
    out.extend([
        data.clone(),
        pos.clone(),
        int(28),
        Substr,
        Convert {
            target: ConvertTarget::ByteArray,
        },
        Instruction::PushLiteral(LiteralValue::ByteArray(vec![0; 28])),
        BinaryOp(BinaryOperator::Eq),
        JumpIf { target: failed },
        data.clone(),
        pos,
        int(28),
        BinaryOp(BinaryOperator::Add),
        int(4),
        Substr,
        Convert {
            target: ConvertTarget::Buffer,
        },
        Dup,
        Instruction::ReverseItems,
        Convert {
            target: ConvertTarget::Integer,
        },
    ]);
}

/// Keep an argument slot for each validated dynamic value. The caller
/// packs all arguments in reverse order only after validation completes.
///
/// `pub(crate)` so the self-delegating `delegatecall` lowering in
/// `ir_expressions::calls::self_delegate` can reuse the exact same head/tail
/// validation as the Yul forwarding path instead of duplicating it.
pub(crate) fn decode(
    data: &Instruction,
    types: &[ValueType],
    failed: usize,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> Vec<Option<usize>> {
    use BinaryOperator::{Add, Div, Eq, Ge, Le, Mul, Sub};
    let head = 4 + types.len() * 32;
    let mut slots = vec![None; types.len()];
    let dynamic = types.iter().any(abi_value_type_is_dynamic);
    out.extend([
        data.clone(),
        GetSize,
        int(head),
        BinaryOp(if dynamic { Ge } else { Eq }),
        JumpIf { target: failed },
    ]);
    if !dynamic {
        return slots;
    }
    let id = ctx.next_label();
    let cursor = ctx.allocate_local(format!("#tail_{id}"), None);
    let size = ctx.allocate_local(format!("#length_{id}"), None);
    let padded = ctx.allocate_local(format!("#padded_{id}"), None);
    out.extend([int(head), StoreLocal(cursor)]);
    for (i, ty) in types.iter().enumerate() {
        if !abi_value_type_is_dynamic(ty) {
            continue;
        }
        let arg = ctx.allocate_local(format!("#dynamic_{id}_{i}"), None);
        slots[i] = Some(arg);
        read_index(data, int(4 + i * 32), failed, out);
        out.extend([
            LoadLocal(cursor),
            int(4),
            BinaryOp(Sub),
            BinaryOp(Eq),
            JumpIf { target: failed },
            LoadLocal(cursor),
            int(32),
            BinaryOp(Add),
            data.clone(),
            GetSize,
            BinaryOp(Le),
            JumpIf { target: failed },
        ]);
        read_index(data, LoadLocal(cursor), failed, out);
        out.extend([
            StoreLocal(size),
            LoadLocal(size),
            int(0),
            BinaryOp(Ge),
            JumpIf { target: failed },
            LoadLocal(size),
            data.clone(),
            GetSize,
            BinaryOp(Le),
            JumpIf { target: failed },
            LoadLocal(cursor),
            int(32),
            BinaryOp(Add),
            StoreLocal(cursor),
            LoadLocal(size),
            int(31),
            BinaryOp(Add),
            int(32),
            BinaryOp(Div),
            int(32),
            BinaryOp(Mul),
            StoreLocal(padded),
            LoadLocal(cursor),
            LoadLocal(padded),
            BinaryOp(Add),
            data.clone(),
            GetSize,
            BinaryOp(Le),
            JumpIf { target: failed },
            data.clone(),
            LoadLocal(cursor),
            LoadLocal(size),
            Substr,
            Convert {
                target: ConvertTarget::ByteArray,
            },
            StoreLocal(arg),
            data.clone(),
            LoadLocal(cursor),
            LoadLocal(size),
            BinaryOp(Add),
            LoadLocal(padded),
            LoadLocal(size),
            BinaryOp(Sub),
            Substr,
            Convert {
                target: ConvertTarget::Integer,
            },
            Instruction::LogicalNot,
            JumpIf { target: failed },
            LoadLocal(cursor),
            LoadLocal(padded),
            BinaryOp(Add),
            StoreLocal(cursor),
        ]);
    }
    out.extend([
        data.clone(),
        GetSize,
        LoadLocal(cursor),
        BinaryOp(Eq),
        JumpIf { target: failed },
    ]);
    slots
}
