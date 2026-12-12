//! Storage layouts used by word-oriented inline assembly.
use super::arrays::{args, number, store, variable};
use super::*;
use solang_parser::pt::{YulExpression as Expr, YulStatement as Stmt};
use Instruction::{BinaryOp, LoadLocal, PushLiteral, StoreLocal};

fn reference(
    base: &Expr,
    state: &YulLoweringState,
    ctx: &LoweringContext,
) -> Option<StorageReference> {
    let Expr::SuffixAccess(_, root, suffix) = base else {
        return None;
    };
    let Expr::Variable(id) = root.as_ref() else {
        return None;
    };
    if suffix.name != "slot" || state.yul_locals.contains_key(&id.name) {
        return None;
    }
    storage_argument(&Expression::Variable(id.clone()), ctx)
}

// An opaque Neo key can only be consumed by sload or sstore. In particular
// the expression cannot inspect the two scratch words or expose the hash.
fn word(expr: &Expr, slot: &str) -> bool {
    match expr {
        Expr::Variable(id) => id.name != slot,
        Expr::NumberLiteral(..) | Expr::HexNumberLiteral(..) | Expr::BoolLiteral(..) => true,
        Expr::FunctionCall(call) => match call.id.name.as_str() {
            "sload" => matches!(call.arguments.as_slice(), [key] if variable(key) == Some(slot)),
            "and" | "or" | "xor" | "not" | "shl" | "shr" | "sar" | "signextend" | "add" | "sub"
            | "mul" | "eq" | "iszero" => call.arguments.iter().all(|e| word(e, slot)),
            _ => false,
        },
        _ => false,
    }
}

/// Recognize the final mapping lookup as a unit. Solidity hashes two
/// 32-byte words, whereas typed Neo accesses hash a serialized key and
/// an opaque root. Use the same StorageSlot IR as a typed reference.
pub(super) fn mapping_tail(
    body: &[Stmt],
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> Option<bool> {
    let [prefix @ .., first, second, Stmt::VariableDeclaration(_, names, Some(hash)), access] =
        body
    else {
        return None;
    };
    let [id] = names.as_slice() else { return None };
    let slot = id.id.name.as_str();
    let (at, key) = store(first)?;
    let (next, root) = store(second)?;
    let [start, len] = args(hash, "keccak256")? else {
        return None;
    };
    if !number(at, 0) || !number(next, 32) || !number(start, 0) || !number(len, 64) {
        return None;
    }
    match access {
        Stmt::FunctionCall(call)
            if call.id.name == "sstore"
                && matches!(call.arguments.as_slice(),[dst,value] if variable(dst)==Some(slot) && word(value,slot)) =>
            {}
        Stmt::Assign(_, targets, value)
            if matches!(targets.as_slice(),[dst] if variable(dst)!=Some(slot))
                && matches!(args(value, "sload"), Some([k]) if variable(k)==Some(slot)) => {}
        _ => return None,
    }
    let r = reference(root, state, ctx)?;
    let ValueType::Mapping { key: ty, value } = &r.value_type else {
        return None;
    };
    if !matches!(**ty, ValueType::Integer { .. })
        || !matches!(**value, ValueType::Integer { bits: 256, .. })
    {
        return None;
    }
    Some(functions::scope(
        prefix,
        state,
        ctx,
        out,
        |state, ctx, out| {
            if reference(root, state, ctx).is_none()
                || state.yul_locals.contains_key(slot)
                || !lower_yul_expression(key, state, ctx, out)
            {
                return false;
            }
            for index in r
                .key_expressions
                .iter()
                .chain(&r.trailing_key_expressions)
                .rev()
            {
                if !lower_expression(index, ctx, out) {
                    return false;
                }
            }
            let mut key_types = r.key_types.clone();
            key_types.extend_from_slice(&r.trailing_key_types);
            key_types.push((**ty).clone());
            let local = ctx.allocate_local(format!("#mapping:{slot}"), None);
            out.extend([
                Instruction::StorageSlot {
                    state_index: r.state_index,
                    key_types,
                    field_keys: r.field_keys(),
                },
                StoreLocal(local),
            ]);
            state.yul_locals.insert(slot.to_owned(), local);
            lower_yul_statement(access, state, ctx, out)
        },
    ))
}

struct PackedField {
    member: StorageReference,
    offset: u16,
    signed: bool,
    bits: u16,
}

/// Neo stores struct members separately. A fully occupied first Solidity
/// slot of integer fields has an unambiguous translation in both directions.
fn packed(
    expr: &Expr,
    state: &YulLoweringState,
    ctx: &LoweringContext,
) -> Option<Vec<PackedField>> {
    let root = reference(expr, state, ctx)?;
    let ValueType::Struct { fields, .. } = &root.value_type else {
        return None;
    };
    let mut result = Vec::new();
    let mut offset = 0;
    for field in fields {
        let ValueType::Integer { signed, bits } = field.ty else {
            return None;
        };
        if bits == 0 || bits > 256 - offset || !bits.is_multiple_of(8) {
            return None;
        }
        let mut member = root.clone();
        member.select_field(field.key, field.ty.clone());
        result.push(PackedField {
            member,
            offset,
            signed,
            bits,
        });
        offset += bits;
        if offset == 256 {
            return (result.len() > 1).then_some(result);
        }
    }
    None
}

fn narrow(out: &mut Vec<Instruction>, bits: u16, signed: bool) {
    emit_truncate_narrow_unsigned(out, bits);
    if signed {
        let sign = PushLiteral(LiteralValue::Integer(BigInt::one() << (bits - 1) as usize));
        out.extend([
            sign.clone(),
            BinaryOp(BinaryOperator::BitXor),
            sign,
            BinaryOp(BinaryOperator::Sub),
        ]);
    }
}

pub(super) fn store_word(
    slot: &Expr,
    value: &Expr,
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> Option<bool> {
    let fields = packed(slot, state, ctx)?;
    if !lower_yul_expression(value, state, ctx, out) {
        return Some(false);
    }
    let packed = ctx.allocate_local("#packed".into(), None);
    out.push(StoreLocal(packed));
    for PackedField {
        member,
        offset,
        signed,
        bits,
    } in fields
    {
        out.push(LoadLocal(packed));
        if offset > 0 {
            out.extend([
                PushLiteral(LiteralValue::int(offset)),
                BinaryOp(BinaryOperator::Shr),
            ]);
        }
        narrow(out, bits, signed);
        if !emit_storage_store(&member, ctx, out) {
            return Some(false);
        }
    }
    Some(true)
}

pub(super) fn load_word(
    slot: &Expr,
    state: &YulLoweringState,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> Option<bool> {
    for PackedField {
        member,
        offset,
        bits,
        ..
    } in packed(slot, state, ctx)?
    {
        if !emit_storage_load(&member, ctx, out) {
            return Some(false);
        }
        // Only the highest field is sign-extended before shifting, so the
        // combined word fits the signed NeoVM integer range.
        narrow(out, bits, offset + bits == 256);
        if offset > 0 {
            out.extend([
                PushLiteral(LiteralValue::int(offset)),
                BinaryOp(BinaryOperator::Shl),
                BinaryOp(BinaryOperator::BitOr),
            ]);
        }
    }
    Some(true)
}
