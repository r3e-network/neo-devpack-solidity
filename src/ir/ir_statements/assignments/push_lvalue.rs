use super::*;

/// A step applied to the element produced by a storage array `.push()` call.
enum PushStep<'a> {
    Field(&'a str),
    Index(&'a Expression),
}

/// Split an l-value rooted at a zero-argument storage array `.push()` call into
/// the array receiver expression and the access steps applied to the appended
/// element (`arr.push().field`, `arr.push()[i]`, `arr.push().field[i]`, ...).
fn peel_push_root<'a>(lhs: &'a Expression) -> Option<(&'a Expression, Vec<PushStep<'a>>)> {
    let mut steps_rev = Vec::new();
    let mut current = lhs;
    loop {
        match current {
            Expression::MemberAccess(_, inner, member) => {
                steps_rev.push(PushStep::Field(member.name.as_str()));
                current = inner;
            }
            Expression::ArraySubscript(_, inner, Some(index)) => {
                steps_rev.push(PushStep::Index(index));
                current = inner;
            }
            Expression::FunctionCall(_, func, args) => {
                let Expression::MemberAccess(_, receiver, member) = func.as_ref() else {
                    return None;
                };
                if member.name != "push" || !args.is_empty() {
                    return None;
                }
                steps_rev.reverse();
                return Some((receiver.as_ref(), steps_rev));
            }
            _ => return None,
        }
    }
}

/// True when `expr` is an access rooted at a zero-argument storage `.push()`
/// call (`arr.push().field`, `arr.push()[i]`, ...).
pub(crate) fn is_push_lvalue(expr: &Expression) -> bool {
    peel_push_root(expr).is_some()
}

/// Resolve an l-value that is a bare zero-argument `.push()` call on a
/// storage `bytes`/`string` receiver (`b.push() = 0x41`) to its storage
/// reference. The newly appended element is a single byte, so no further
/// access steps are valid. Returns `None` for array receivers and for locals.
pub(crate) fn resolve_bytes_push_reference(
    expr: &Expression,
    ctx: &LoweringContext,
) -> Option<StorageReference> {
    let (receiver, steps) = peel_push_root(expr)?;
    if !steps.is_empty() {
        return None;
    }
    let reference = storage_argument(receiver, ctx)?;
    matches!(
        reference.value_type,
        ValueType::ByteArray { fixed_len: None }
    )
    .then_some(reference)
}

/// Lower the 1-byte value of a `bytes.push() = v` assignment onto the stack
/// in canonical big-endian `bytes1` form. Returns `false` when lowering fails.
pub(crate) fn lower_bytes_push_argument(
    arg: &Expression,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> bool {
    let b1 = ValueType::ByteArray { fixed_len: Some(1) };
    if try_lower_bytesn_literal_canonical(arg, &b1, ctx, instructions) {
        return true;
    }
    if !lower_expression(arg, ctx, instructions) {
        return false;
    }
    instructions.push(Instruction::Convert {
        target: ConvertTarget::ByteArray,
    });
    true
}

/// Resolve an l-value rooted at a storage array's zero-argument `.push()` call
/// (`arr.push() = v`, `arr.push().field = v`, `arr.push()[i] = v`, compound
/// variants, and nested storage references such as `m[k].push().field`).
///
/// Emits the append of a default-initialized element, captures the receiver's
/// keys once, and returns a `StorageReference` to the new element at the
/// runtime index (held in a `#slot:` local) with `steps` applied. The caller's
/// existing storage load/store paths then operate on that reference unchanged.
pub(crate) fn lower_push_lvalue_reference(
    lhs: &Expression,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> Option<StorageReference> {
    let (receiver, steps) = peel_push_root(lhs)?;
    let mut reference = match resolve_storage_reference(receiver, ctx) {
        Some(reference) => reference,
        // Nested push chain: `arr.push().push()` pushes into the newly
        // appended inner array, so resolve the receiver itself as a push
        // l-value (which yields a reference to that inner array).
        None if is_push_lvalue(receiver) => {
            lower_push_lvalue_reference(receiver, ctx, instructions)?
        }
        None => return None,
    };
    let ValueType::Array(element_type) = reference.value_type.clone() else {
        return None;
    };
    if !ctx.ensure_state_writable(reference.state_index) {
        return None;
    }
    if !capture_storage_keys(&mut reference, ctx, instructions) {
        return None;
    }

    let uint256 = ValueType::Integer {
        signed: false,
        bits: 256,
    };
    let index_name = format!("#slot:push_index_{}", ctx.next_label());
    let index_local = ctx.allocate_local(index_name.clone(), Some(uint256.clone()));

    // new_index = current length.
    if !emit_storage_load(&reference, ctx, instructions) {
        return None;
    }
    instructions.push(Instruction::StoreLocal(index_local));

    // Store the default element at `new_index`. Arrays of mappings have no
    // materialisable element value (mapping slots derive from the index).
    if !matches!(element_type.as_ref(), ValueType::Mapping { .. }) {
        if !push_default_for_value_type(element_type.as_ref(), ctx, instructions) {
            return None;
        }
        instructions.push(Instruction::LoadLocal(index_local));
        for expr in reference.key_expressions.iter().rev() {
            load_expression(expr, ctx, instructions);
        }
        if !reference.field_path.is_empty() {
            instructions.push(Instruction::StoreStructArrayElement {
                state_index: reference.state_index,
                key_types: reference.key_types.clone(),
                field_keys: reference.field_keys(),
                element_type: (*element_type).clone(),
            });
        } else if matches!(element_type.as_ref(), ValueType::Struct { .. }) {
            instructions.push(Instruction::StoreStructArrayElement {
                state_index: reference.state_index,
                key_types: reference.key_types.clone(),
                field_keys: Vec::new(),
                element_type: (*element_type).clone(),
            });
        } else if matches!(element_type.as_ref(), ValueType::Array(_)) {
            let mut key_types = reference.key_types.clone();
            key_types.push(uint256.clone());
            instructions.push(Instruction::StoreArrayDeepCopy {
                state_index: reference.state_index,
                key_types,
            });
        } else {
            let mut key_types = reference.key_types.clone();
            key_types.push(uint256.clone());
            instructions.push(Instruction::StoreMappingElement {
                state_index: reference.state_index,
                key_types,
            });
        }
    }

    // length = new_index + 1.
    instructions.push(Instruction::LoadLocal(index_local));
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::one(),
    )));
    instructions.push(Instruction::BinaryOp(BinaryOperator::Add));
    if !emit_storage_store(&reference, ctx, instructions) {
        return None;
    }

    // Extend the reference to the appended element at the runtime index.
    // `#slot:` identifiers are recognised by `capture_storage_keys` and loaded
    // as ordinary locals.
    let index_expr = Expression::Variable(Identifier {
        loc: solang_parser::pt::Loc::Implicit,
        name: index_name,
    });
    reference.select_index(&index_expr)?;

    for step in steps {
        match step {
            PushStep::Field(name) => {
                let field = find_struct_field(&reference.value_type, name)?;
                let key = field.key;
                let ty = field.ty.clone();
                reference.select_field(key, ty);
            }
            PushStep::Index(index) => {
                reference.select_index(index)?;
            }
        }
    }

    // Evaluate any index expressions added by the access steps once, so a
    // side-effecting subscript in `arr.push()[next()] = v` runs exactly once.
    if !capture_storage_keys(&mut reference, ctx, instructions) {
        return None;
    }
    Some(reference)
}
