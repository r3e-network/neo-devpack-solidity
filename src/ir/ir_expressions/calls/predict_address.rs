//! `Neo.predictChildAddress(type(C).creationCode, sender, salt, args...)`
//!
//! Neo N3 derives a deployed contract hash from `(sender, NEF checksum,
//! manifest name)`, so a factory can compute the address a child will get
//! before it deploys anything — the Neo counterpart of EVM CREATE2 address
//! prediction. Two details differ from EVM CREATE2:
//!
//! * `sender` is the account that signs the deployment transaction, not the
//!   deploying contract. `ContractManagement.Deploy` hashes the transaction
//!   sender, so the predicted address is only valid for a transaction signed
//!   by that account (`tx.origin` inside the factory).
//! * The identity that salts the child manifest name still includes the
//!   deploying contract, exactly as the generated deployers compute it.
//!
//! The first argument must be `type(Child).creationCode`: the link stage
//! needs the child name to build the image digest, checksum and manifest
//! name. Anything else fails compilation with a diagnostic instead of
//! silently predicting a different contract's address.

use super::*;

/// Lower `Neo.predictChildAddress(...)`. Returns `None` when the callee is a
/// different `Neo` member so dispatch can keep looking.
pub(crate) fn try_lower_predict_child_address(
    func: &Expression,
    args: &[Expression],
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> Option<bool> {
    let Expression::MemberAccess(_, inner, member) = func else {
        return None;
    };
    if !matches!(inner.as_ref(), Expression::Variable(base) if base.name == "Neo")
        || member.name != "predictChildAddress"
    {
        return None;
    }

    if args.len() < 3 {
        ctx.record_error(format!(
            "Neo.predictChildAddress requires type(Child).creationCode, the deploying transaction's sender and a salt, got {} argument(s)",
            args.len()
        ));
        return Some(false);
    }

    let Some(child) = creation_code_child(&args[0]) else {
        ctx.record_error_with_suggestion(
            "Neo.predictChildAddress requires `type(Child).creationCode` as its first argument",
            "Pass the creation code of a contract declared in the same compilation unit, for example `type(Child).creationCode`.",
        );
        return Some(false);
    };
    if !ctx.is_contract_type_name(child) && !ctx.is_interface_type_name(child) {
        ctx.record_error(format!(
            "type({child}).creationCode requires the referenced contract to be declared in the same compilation unit"
        ));
        return Some(false);
    }

    if !matches!(
        infer_type_from_expression(&args[1], ctx),
        Some(ValueType::Address)
    ) {
        ctx.record_error(
            "Neo.predictChildAddress requires the deploying transaction's sender address as its second argument",
        );
        return Some(false);
    }

    let expected = ctx
        .selector_registry
        .constructor_types
        .get(child)
        .map(Vec::len);
    let argc = args.len() - 3;
    if let Some(expected) = expected {
        if expected != argc {
            ctx.record_error(format!(
                "constructor of '{child}' expects {expected} argument(s), but Neo.predictChildAddress passes {argc}"
            ));
            return Some(false);
        }
    }

    if !lower_expression(&args[1], ctx, instructions) {
        return Some(false);
    }
    if !lower_salt(&args[2], ctx, instructions) {
        return Some(false);
    }
    for (index, arg) in args[3..].iter().enumerate() {
        let width = ctx
            .selector_registry
            .constructor_types
            .get(child)
            .and_then(|params| params.get(index))
            .and_then(|ty| ty.strip_prefix("bytes"))
            .and_then(|n| n.parse().ok());
        if let Some(width) = width {
            let ty = ValueType::ByteArray {
                fixed_len: Some(width),
            };
            if try_lower_bytesn_literal_canonical(arg, &ty, ctx, instructions) {
                continue;
            }
        }
        if !lower_expression(arg, ctx, instructions) {
            return Some(false);
        }
    }

    instructions.push(Instruction::PredictAddress {
        name: child.into(),
        argc,
    });
    Some(true)
}

/// `type(C).creationCode` — the only argument shape that names a child.
fn creation_code_child(expr: &Expression) -> Option<&str> {
    let Expression::MemberAccess(_, inner, member) = expr else {
        return None;
    };
    if member.name != "creationCode" {
        return None;
    }
    match typeof_argument(inner)? {
        Expression::Variable(id) => Some(id.name.as_str()),
        _ => None,
    }
}

/// Normalize the salt to the 32-byte word the deployers concatenate. Mirrors
/// the Yul CREATE2 lowering: a statically typed `bytesN`/`address` salt is
/// ABI-slot encoded, anything else is checked for an Integer at run time.
fn lower_salt(
    salt: &Expression,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> bool {
    if !lower_expression(salt, ctx, instructions) {
        return false;
    }
    match infer_type_from_expression(salt, ctx) {
        Some(ty @ (ValueType::ByteArray { fixed_len: Some(_) } | ValueType::Address)) => {
            if emit_expr_static_abi_slot_for_value_type(&ty, ctx, instructions).is_none() {
                ctx.record_error("unsupported salt type for Neo.predictChildAddress");
                return false;
            }
        }
        _ => {
            let done = ctx.next_label();
            instructions.push(Instruction::Dup);
            instructions.push(Instruction::IsType {
                target: ConvertTarget::Integer,
            });
            instructions.push(Instruction::JumpIf { target: done });
            if emit_expr_static_abi_slot_for_value_type(
                &ValueType::Integer {
                    signed: true,
                    bits: 256,
                },
                ctx,
                instructions,
            )
            .is_none()
            {
                ctx.record_error("unsupported salt type for Neo.predictChildAddress");
                return false;
            }
            instructions.push(Instruction::Label(done));
        }
    }
    true
}
