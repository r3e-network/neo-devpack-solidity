//! Preserve selector-prefixed bytes for forwarding and the serialized
//! Neo argument array for a subsequent named low-level call.
use super::*;

fn typed_payload(
    expr: &Expression,
    ctx: &mut LoweringContext,
) -> Option<([u8; 4], Vec<ValueType>)> {
    let Expression::FunctionCall(_, func, values) = expr else {
        return None;
    };
    let Expression::MemberAccess(_, _, encoder) = func.as_ref() else {
        return None;
    };
    let reference = match (encoder.name.as_str(), values.first()) {
        ("encodeCall", Some(reference)) => reference,
        ("encodeWithSignature", Some(expr)) => {
            return register_signature(&resolve_signature_string(expr, ctx)?, ctx)
        }
        ("encodeWithSelector", Some(Expression::MemberAccess(_, base, id)))
            if id.name == "selector" =>
        {
            base.as_ref()
        }
        _ => return None,
    };
    register_payload(reference, ctx)
}

pub(crate) fn register_payload(
    reference: &Expression,
    ctx: &mut LoweringContext,
) -> Option<([u8; 4], Vec<ValueType>)> {
    let Expression::MemberAccess(_, owner, member) = reference else {
        return None;
    };
    let name = match owner.as_ref() {
        Expression::Variable(id) if ctx.is_contract_type_name(&id.name) => id.name.as_str(),
        Expression::Variable(id) if id.name == "this" => ctx.current_contract_name(),
        _ => ctx.contract_instance(owner)?,
    };
    let [key] = ctx.type_method_selectors(name, &member.name)?.as_slice() else {
        return None;
    };
    let key = *key;
    let declaration = ctx
        .selector_registry
        .external_methods
        .get(&(name.to_owned(), key))?
        .as_ref()?;
    register_method(key, declaration, ctx.forwarding.as_deref_mut())
}

/// A signature literal specifies inputs, but cannot tell us the return
/// layout. Require all matching declarations to agree before forwarding.
pub(crate) fn register_signature(
    signature: &str,
    ctx: &mut LoweringContext,
) -> Option<([u8; 4], Vec<ValueType>)> {
    let key: [u8; 4] = Keccak256::digest(signature.as_bytes())[..4]
        .try_into()
        .ok()?;
    let mut declarations =
        ctx.selector_registry
            .external_methods
            .iter()
            .filter_map(|((_, selector), method)| {
                if *selector != key {
                    return None;
                }
                let method = method.as_ref()?;
                (format!("{}({})", method.name, method.inputs.join(",")) == signature)
                    .then_some(method)
            });
    let first = declarations.next()?;
    if declarations.any(|m| m != first) {
        return None;
    }
    register_method(key, first, ctx.forwarding.as_deref_mut())
}

fn register_method(
    key: [u8; 4],
    declaration: &crate::solidity::ExternalMethod,
    plan: Option<&mut ForwardingPlan>,
) -> Option<([u8; 4], Vec<ValueType>)> {
    if let Some(plan) = plan.filter(|p| !p.ready) {
        plan.methods
            .entry(key)
            .and_modify(|entry| {
                if entry.as_ref() != Some(declaration) {
                    *entry = None;
                }
            })
            .or_insert_with(|| Some(declaration.clone()));
    }
    let types = declaration
        .inputs
        .iter()
        .map(|input| forwarded_type(input))
        .collect::<Option<Vec<_>>>()?;
    Some((key, types))
}

pub(crate) fn forwarded_type(input: &str) -> Option<ValueType> {
    match input {
        "address" => Some(ValueType::Address),
        "bytes" => Some(ValueType::ByteArray { fixed_len: None }),
        "string" => Some(ValueType::String),
        "bool" => Some(ValueType::Boolean),
        // Only flat, static tuples have the simple in-place word layout
        // used here. Arrays and nested/dynamic tuple members need offsets.
        _ if input.starts_with('(') && input.ends_with(')') => {
            let tuple = &input[1..input.len() - 1];
            if tuple.contains(['(', ')']) {
                return None;
            }
            let fields = tuple
                .split(',')
                .enumerate()
                .map(|(i, component)| {
                    let ty = forwarded_type(component)?;
                    if abi_value_type_is_dynamic(&ty) {
                        return None;
                    }
                    Some(crate::ir::StructField {
                        name: i.to_string(),
                        ty,
                        key: [0; 32],
                    })
                })
                .collect::<Option<Vec<_>>>()?;
            Some(ValueType::Struct {
                name: input.into(),
                fields,
            })
        }
        _ if input.starts_with("bytes") => {
            let n = input.strip_prefix("bytes")?.parse::<u16>().ok()?;
            (1..=32)
                .contains(&n)
                .then_some(ValueType::ByteArray { fixed_len: Some(n) })
        }
        _ => {
            let signed = input.starts_with("int");
            let bits = input
                .strip_prefix(if signed { "int" } else { "uint" })?
                .parse::<u16>()
                .ok()?;
            (bits > 0 && bits <= 256 && bits % 8 == 0)
                .then_some(ValueType::Integer { signed, bits })
        }
    }
}

fn needs_tuple_encoder(ty: &ValueType) -> bool {
    matches!(ty, ValueType::Struct { .. }) || abi_value_type_is_dynamic(ty)
}

fn head_slots(types: &[ValueType]) -> usize {
    types
        .iter()
        .map(|ty| abi_static_slot_count(ty).unwrap_or(1))
        .sum()
}

/// Use the declared ABI types for dynamic arguments. A hex literal in
/// a bytes parameter, for example, belongs in a tail even when it is short.
pub(crate) fn encode_dynamic_payload(
    registered: Option<([u8; 4], Vec<ValueType>)>,
    inputs: &[&Expression],
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> Option<bool> {
    let (_, types) = registered?;
    if types.len() != inputs.len() || !types.iter().any(needs_tuple_encoder) {
        return None;
    }
    let mut locals = Vec::with_capacity(types.len());
    for (arg, ty) in inputs.iter().zip(&types) {
        if !try_lower_bytesn_literal_canonical(arg, ty, ctx, out)
            && !lower_expression(arg, ctx, out)
        {
            return Some(false);
        }
        let id = ctx.next_label();
        let slot = ctx.allocate_local(format!("#dynamic_input_{id}"), Some(ty.clone()));
        out.push(Instruction::StoreLocal(slot));
        locals.push(slot);
    }
    if emit_abi_tuple_locals(&locals, &types, head_slots(&types), ctx, out) != Some(true) {
        ctx.record_error("cannot encode dynamic ABI tuple");
        return Some(false);
    }
    out.push(Instruction::CallBuiltin {
        builtin: BuiltinCall::BytesConcat,
        arg_count: 2,
    });
    Some(true)
}

pub(crate) fn bind_call_data(
    slot: usize,
    method: String,
    expr: &Expression,
    inputs: &[&Expression],
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) {
    use Instruction::{CallBuiltin, LoadLocal, PushLiteral, StoreLocal};
    let abi = typed_payload(expr, ctx).filter(|(_, types)| types.len() == inputs.len());
    let mut saved = Vec::new();
    for (i, arg) in inputs.iter().enumerate() {
        let literal = abi
            .as_ref()
            .is_some_and(|(_, types)| try_lower_bytesn_literal_canonical(arg, &types[i], ctx, out));
        if !literal && !lower_expression(arg, ctx, out) {
            return;
        }
        if abi.is_some() {
            let id = ctx.next_label();
            let local = ctx.allocate_local(format!("#abi_input_{id}"), None);
            out.extend([Instruction::Dup, StoreLocal(local)]);
            saved.push(local);
        }
    }
    if inputs.is_empty() {
        out.extend([
            PushLiteral(LiteralValue::int(0)),
            Instruction::NewArray {
                element_type: ValueType::Any,
            },
            CallBuiltin {
                builtin: BuiltinCall::NativeCall {
                    contract: NativeContract::StdLib,
                    method: "serialize".into(),
                },
                arg_count: 1,
            },
        ]);
    } else {
        out.push(CallBuiltin {
            builtin: BuiltinCall::AbiEncode,
            arg_count: inputs.len(),
        });
    }
    let args = if let Some((key, types)) = abi {
        let id = ctx.next_label();
        let args = ctx.allocate_local(format!("#abi_call_{id}"), None);
        out.extend([
            StoreLocal(args),
            PushLiteral(LiteralValue::ByteArray(key.to_vec())),
        ]);
        if types.iter().any(needs_tuple_encoder) {
            if emit_abi_tuple_locals(&saved, &types, head_slots(&types), ctx, out) != Some(true) {
                ctx.record_error("cannot encode saved ABI tuple");
                return;
            }
            out.push(CallBuiltin {
                builtin: BuiltinCall::BytesConcat,
                arg_count: 2,
            });
        } else {
            for (local, ty) in saved.into_iter().zip(types) {
                out.push(LoadLocal(local));
                emit_abi_encode_single_stack_value_for_type(&ty, ctx, out);
            }
            if !inputs.is_empty() {
                out.push(CallBuiltin {
                    builtin: BuiltinCall::BytesConcat,
                    arg_count: inputs.len() + 1,
                });
            }
        }
        args
    } else {
        slot
    };
    out.push(StoreLocal(slot));
    let output = low_level_output(expr, &method, inputs.len(), ctx);
    ctx.call_data_locals.insert(slot, (args, method, output));
}

/// A raw selector has no receiver type. Only accept known, unambiguous
/// word layouts. A Solidity library can use the ERC-20 selector without
/// importing an interface, as in Safe's SecuredTokenTransfer.
pub(crate) fn literal_word_method(
    key: [u8; 4],
    ctx: &LoweringContext,
) -> Option<crate::solidity::ExternalMethod> {
    let mut resolved = (key == [0xa9, 0x05, 0x9c, 0xbb]).then(|| crate::solidity::ExternalMethod {
        name: "transfer".into(),
        inputs: vec!["address".into(), "uint256".into()],
        output: Some(crate::type_system::NeoType::Boolean),
    });
    for ((_, selector), entry) in &ctx.selector_registry.external_methods {
        if *selector == key {
            let method = entry.as_ref()?;
            if resolved.as_ref().is_some_and(|other| other != method) {
                return None;
            }
            resolved = Some(method.clone());
        }
    }
    let method = resolved?;
    (method.output == Some(crate::type_system::NeoType::Boolean)
        && (1..=3).contains(&method.inputs.len())
        && method
            .inputs
            .iter()
            .all(|ty| matches!(ty.as_str(), "address" | "uint256")))
    .then_some(method)
}

pub(crate) fn literal_payload(
    expr: &Expression,
    ctx: &LoweringContext,
) -> Option<([u8; 4], crate::solidity::ExternalMethod)> {
    let Expression::FunctionCall(_, function, args) = expr else {
        return None;
    };
    let Expression::MemberAccess(_, base, member) = function.as_ref() else {
        return None;
    };
    if member.name != "encodeWithSelector"
        || !matches!(base.as_ref(), Expression::Variable(id) if id.name == "abi")
    {
        return None;
    }
    let (selector, values) = args.split_first()?;
    let key = fixed_len_bytes_be_from_hex_number(selector, 4)?
        .try_into()
        .ok()?;
    let method = literal_word_method(key, ctx)?;
    if values.len() != method.inputs.len()
        || values
            .iter()
            .zip(&method.inputs)
            .any(|(arg, ty)| infer_type_from_expression(arg, ctx) != forwarded_type(ty))
    {
        return None;
    }
    Some((key, method))
}
