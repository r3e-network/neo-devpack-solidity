//! Preserve selector-prefixed bytes for forwarding and the serialized
//! Neo argument array for a subsequent named low-level call.
use super::*;

fn static_payload(
    expr: &Expression,
    method: &str,
    ctx: &LoweringContext,
) -> Option<([u8; 4], Vec<ValueType>)> {
    let Expression::FunctionCall(_, func, values) = expr else {
        return None;
    };
    let Expression::MemberAccess(_, _, encoder) = func.as_ref() else {
        return None;
    };
    let reference = match (encoder.name.as_str(), values.first()) {
        ("encodeCall", Some(reference)) => reference,
        ("encodeWithSelector", Some(Expression::MemberAccess(_, base, id)))
            if id.name == "selector" =>
        {
            base.as_ref()
        }
        _ => return None,
    };
    let Expression::MemberAccess(_, owner, _) = reference else {
        return None;
    };
    let name = match owner.as_ref() {
        Expression::Variable(id) if ctx.is_contract_type_name(&id.name) => id.name.as_str(),
        Expression::Variable(id) if id.name == "this" => ctx.current_contract_name(),
        _ => ctx.contract_instance(owner)?,
    };
    let [key] = ctx.type_method_selectors(name, method)?.as_slice() else {
        return None;
    };
    let declaration = ctx
        .selector_registry
        .external_methods
        .get(&(name.to_owned(), *key))?
        .as_ref()?;
    let mut types = Vec::new();
    for input in &declaration.inputs {
        types.push(match input.as_str() {
            "address" => ValueType::Address,
            "uint256" => ValueType::Integer {
                signed: false,
                bits: 256,
            },
            "bool" => ValueType::Boolean,
            _ => return None,
        });
    }
    Some((*key, types))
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
    let abi = static_payload(expr, &method, ctx).filter(|(_, types)| types.len() == inputs.len());
    let mut saved = Vec::new();
    for arg in inputs {
        if !lower_expression(arg, ctx, out) {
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
        args
    } else {
        slot
    };
    out.push(StoreLocal(slot));
    let output = low_level_output(expr, &method, inputs.len(), ctx);
    ctx.call_data_locals.insert(slot, (args, method, output));
}
