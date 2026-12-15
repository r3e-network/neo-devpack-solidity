use super::*;

pub(crate) fn try_lower_type_bound_max(
    inner: &Expression,
    member: &Identifier,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> Option<bool> {
    if member.name != "max" {
        return None;
    }

    // Solidity uses `type(uint256).max` (and `type(int256).max`) to query numeric
    // bounds. solang-parser represents `type(T)` as a function call to the `type`
    // keyword.
    if let Some(type_arg) = typeof_argument(inner) {
        if let Some(variants) = enum_cast_size(type_arg, ctx) {
            let last = variants.saturating_sub(1) as u64;
            instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                BigInt::from(last),
            )));
            return Some(true);
        }
        match type_arg {
            Expression::Type(_, PtType::Uint(bits)) => {
                let mut value = BigInt::one();
                value <<= *bits as usize;
                value -= BigInt::one();
                if let Some(msg) = neovm_integer_limit_warning(&value) {
                    ctx.record_warning(msg);
                }
                instructions.push(Instruction::PushLiteral(LiteralValue::Integer(value)));
                return Some(true);
            }
            Expression::Type(_, PtType::Int(bits)) => {
                if *bits == 0 {
                    ctx.record_error("type(int0).max is invalid");
                    return Some(false);
                }

                let mut value = BigInt::one();
                value <<= (*bits as usize).saturating_sub(1);
                value -= BigInt::one();
                instructions.push(Instruction::PushLiteral(LiteralValue::Integer(value)));
                return Some(true);
            }
            _ => {
                // Compatibility fallback for unknown/UDT type bounds.
                let mut value = BigInt::one();
                value <<= 256usize;
                value -= BigInt::one();
                if let Some(msg) = neovm_integer_limit_warning(&value) {
                    ctx.record_warning(msg);
                }
                instructions.push(Instruction::PushLiteral(LiteralValue::Integer(value)));
                return Some(true);
            }
        }
    }

    // Fallback: tolerate `uint256.max`-style expressions if they appear in the AST.
    if let Expression::Type(_, PtType::Uint(bits)) = inner {
        let mut value = BigInt::one();
        value <<= *bits as usize;
        value -= BigInt::one();
        instructions.push(Instruction::PushLiteral(LiteralValue::Integer(value)));
        return Some(true);
    }

    if let Expression::Type(_, PtType::Int(bits)) = inner {
        if *bits == 0 {
            ctx.record_error("type(int0).max is invalid");
            return Some(false);
        }

        let mut value = BigInt::one();
        value <<= (*bits as usize).saturating_sub(1);
        value -= BigInt::one();
        instructions.push(Instruction::PushLiteral(LiteralValue::Integer(value)));
        return Some(true);
    }

    None
}

pub(crate) fn try_lower_type_bound_min(
    inner: &Expression,
    member: &Identifier,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> Option<bool> {
    if member.name != "min" {
        return None;
    }

    if let Some(type_arg) = typeof_argument(inner) {
        if enum_cast_size(type_arg, ctx).is_some() {
            instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                BigInt::zero(),
            )));
            return Some(true);
        }
        match type_arg {
            Expression::Type(_, PtType::Uint(_)) => {
                instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                    BigInt::zero(),
                )));
                return Some(true);
            }
            Expression::Type(_, PtType::Int(bits)) => {
                if *bits == 0 {
                    ctx.record_error("type(int0).min is invalid");
                    return Some(false);
                }

                let mut value = BigInt::one();
                value <<= (*bits as usize).saturating_sub(1);
                value = -value;
                instructions.push(Instruction::PushLiteral(LiteralValue::Integer(value)));
                return Some(true);
            }
            _ => {
                ctx.record_error("unsupported type(...).min expression");
                return Some(false);
            }
        }
    }

    if let Expression::Type(_, PtType::Uint(_)) = inner {
        instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
            BigInt::zero(),
        )));
        return Some(true);
    }

    if let Expression::Type(_, PtType::Int(bits)) = inner {
        if *bits == 0 {
            ctx.record_error("type(int0).min is invalid");
            return Some(false);
        }

        let mut value = BigInt::one();
        value <<= (*bits as usize).saturating_sub(1);
        value = -value;
        instructions.push(Instruction::PushLiteral(LiteralValue::Integer(value)));
        return Some(true);
    }

    None
}

pub(crate) fn try_lower_type_name(
    inner: &Expression,
    member: &Identifier,
    _ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> Option<bool> {
    if member.name != "name" {
        return None;
    }

    let type_arg = typeof_argument(inner)?;

    let name_str = match type_arg {
        Expression::Variable(id) => id.name.clone(),
        Expression::Type(_, pt_type) => format!("{pt_type}"),
        _ => return None,
    };

    instructions.push(Instruction::PushLiteral(LiteralValue::String(
        name_str.into_bytes(),
    )));
    Some(true)
}

pub(crate) fn try_lower_type_code(
    inner: &Expression,
    member: &Identifier,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> Option<bool> {
    if !matches!(member.name.as_str(), "creationCode" | "runtimeCode") {
        return None;
    }

    let type_arg = typeof_argument(inner)?;
    let Expression::Variable(id) = type_arg else {
        ctx.record_error("type(...).creationCode/runtimeCode requires a contract name");
        return Some(false);
    };
    if !ctx.is_contract_type_name(&id.name) && !ctx.is_interface_type_name(&id.name) {
        ctx.record_error(format!(
            "type({}).{} requires the referenced contract to be declared in the same compilation unit",
            id.name, member.name
        ));
        return Some(false);
    }
    instructions.push(Instruction::ContractCode {
        name: id.name.clone(),
        runtime: member.name == "runtimeCode",
    });
    // Solidity code expressions produce writable bytes memory. Each
    // evaluation needs its own buffer, even when the image is deduplicated.
    instructions.push(Instruction::Convert {
        target: ConvertTarget::Buffer,
    });
    Some(true)
}

pub(crate) fn try_lower_interface_id(
    inner: &Expression,
    member: &Identifier,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> Option<bool> {
    if member.name != "interfaceId" {
        return None;
    }

    if let Some(type_arg) = typeof_argument(inner) {
        if let Expression::Variable(type_name) = type_arg {
            if !ctx.is_interface_type_name(&type_name.name) {
                ctx.record_error_with_suggestion(
                    format!(
                        "type({}).interfaceId is only supported for interface types",
                        type_name.name
                    ),
                    "interfaceId can only be computed for interface definitions, not contracts or other types",
                );
                return Some(false);
            }

            if let Some(interface_id) = ctx.interface_id_for_type(&type_name.name) {
                instructions.push(Instruction::PushLiteral(LiteralValue::ByteArray(
                    interface_id.to_vec(),
                )));
                return Some(true);
            }

            ctx.record_error_with_suggestion(
                format!("unable to compute interfaceId for '{}'", type_name.name),
                "ensure the interface has at least one function declaration",
            );
            return Some(false);
        }

        ctx.record_error("unsupported type(...).interfaceId expression");
        return Some(false);
    }

    ctx.record_error("interfaceId is only supported as `type(Interface).interfaceId`");
    Some(false)
}
