//! A Solidity storage reference is a path into Neo storage. Its .slot is
//! an opaque byte key, including the same field hashes as a typed access.
use super::*;
use solang_parser::pt::CodeLocation;
use solang_parser::pt::YulExpression as Expr;

/// Resolve a Yul operand to the storage reference it names.
///
/// A `.slot` suffix may sit on a library storage pointer (registered as an
/// alias) or directly on a state variable of the contract being lowered, so
/// resolve through `storage_argument` rather than the alias table alone.
/// Yul-locals shadow state variables of the same name.
///
/// `storage_argument` deliberately resolves only aggregate state variables —
/// a scalar `x` is a plain value in Solidity, so `resolve_storage_reference`
/// must not treat it as a storage base. Inline assembly is the one place
/// where `x.slot` does address the variable's slot, so the scalar root is
/// built here instead of widening the shared resolver.
pub(super) fn reference_of(
    base: &Expr,
    state: &YulLoweringState,
    ctx: &LoweringContext,
) -> Option<StorageReference> {
    let name = arrays::variable(base)?;
    if state.yul_locals.contains_key(name) {
        return None;
    }
    let identifier = Identifier {
        loc: base.loc(),
        name: name.to_owned(),
    };
    if let Some(reference) = storage_argument(&Expression::Variable(identifier.clone()), ctx) {
        return Some(reference);
    }
    let index = *ctx.state_index_for(&identifier)?;
    let ty = ctx.state_type(index)?;
    // A one-word slot. Dynamic `bytes`/`string` keep their own layout.
    matches!(
        ty,
        ValueType::Address
            | ValueType::Boolean
            | ValueType::Integer { .. }
            | ValueType::ByteArray { fixed_len: Some(_) }
    )
    .then(|| StorageReference::root(index, ty.clone()))
}

/// Neo stores a Hash160 as 20 little-endian bytes. A high bit in byte
/// 19 must not sign-extend into the upper 96 bits of an EVM storage word.
/// Track the type of a saved key, never infer it from the stored length.
fn address_key(expr: &Expr, state: &YulLoweringState, ctx: &LoweringContext) -> bool {
    match expr {
        Expr::Variable(id) => state.address_slots.contains(&id.name),
        Expr::SuffixAccess(_, base, suffix) if suffix.name == "slot" => {
            match reference_of(base, state, ctx).map(|r| r.value_type) {
                Some(ValueType::Struct { fields, .. }) => {
                    fields.len() == 1 && fields[0].ty == ValueType::Address
                }
                Some(ValueType::Address) => true,
                _ => false,
            }
        }
        _ => false,
    }
}

pub(super) fn bind(
    name: &str,
    expr: Option<&Expr>,
    state: &mut YulLoweringState,
    ctx: &LoweringContext,
) {
    if expr.is_some_and(|e| address_key(e, state, ctx)) {
        state.address_slots.insert(name.to_owned());
    } else {
        state.address_slots.remove(name);
    }
}

pub(super) fn key(
    base: &Expr,
    state: &YulLoweringState,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> Option<()> {
    let mut reference = reference_of(base, state, ctx)?;
    if let ValueType::Struct { fields, .. } = &reference.value_type {
        // Neo addresses struct members individually. Only a one-word
        // wrapper has an unambiguous correspondence to a Solidity slot.
        let [field] = fields.as_slice() else {
            return None;
        };
        reference.select_field(field.key, field.ty.clone());
    }
    if !matches!(
        reference.value_type,
        ValueType::Address
            | ValueType::Boolean
            | ValueType::Integer { .. }
            | ValueType::Array(_)
            | ValueType::ByteArray { fixed_len: Some(_) }
    ) {
        return None;
    }
    for key in reference
        .key_expressions
        .iter()
        .chain(&reference.trailing_key_expressions)
        .rev()
    {
        if !lower_expression(key, ctx, out) {
            return None;
        }
    }
    let field_keys = reference.field_keys();
    let mut key_types = reference.key_types;
    key_types.extend(reference.trailing_key_types);
    out.push(Instruction::StorageSlot {
        state_index: reference.state_index,
        key_types,
        field_keys,
    });
    Some(())
}

pub(super) fn load(
    args: &[Expr],
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> bool {
    let [slot] = args else {
        return false;
    };
    if let Some(ok) = storage_words::load_word(slot, state, ctx, out) {
        return ok;
    }
    if !lower_yul_expression(slot, state, ctx, out) {
        return false;
    }
    let present = ctx.next_label();
    let done = ctx.next_label();
    // Missing storage is Null on Neo. A Solidity sload always yields a word.
    out.extend([
        Instruction::LoadStorageDynamic,
        Instruction::Dup,
        Instruction::PushLiteral(LiteralValue::Null),
        Instruction::BinaryOp(BinaryOperator::Eq),
        Instruction::JumpIf { target: present },
        Instruction::Drop(ValueType::Any),
        Instruction::PushLiteral(LiteralValue::int(0)),
        Instruction::Jump { target: done },
        Instruction::Label(present),
        Instruction::Convert {
            target: ConvertTarget::Integer,
        },
    ]);
    if address_key(slot, state, ctx) {
        out.extend([
            Instruction::PushLiteral(LiteralValue::Integer((BigInt::from(1u8) << 160usize) - 1)),
            Instruction::BinaryOp(BinaryOperator::BitAnd),
        ]);
    }
    out.push(Instruction::Label(done));
    true
}

pub(super) fn store(
    args: &[Expr],
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> bool {
    let [slot, value] = args else {
        return false;
    };
    if let Some(ok) = storage_words::store_word(slot, value, state, ctx, out) {
        return ok;
    }
    if !lower_yul_expression(slot, state, ctx, out) {
        return false;
    }
    let (builtin, arg_count) = if arrays::number(value, 0) {
        // Deleting also restores a typed field's canonical zero (e.g. Hash160).
        (BuiltinCall::StorageDelete, 1)
    } else {
        if !lower_yul_expression(value, state, ctx, out) {
            return false;
        }
        if address_key(slot, state, ctx) {
            out.push(Instruction::Convert {
                target: ConvertTarget::ByteArray,
            });
            coerce_to_fixed_bytes(20, false, ctx, out);
        }
        (BuiltinCall::StoragePut, 2)
    };
    out.push(Instruction::CallBuiltin { builtin, arg_count });
    out.push(Instruction::Drop(ValueType::Any));
    true
}
