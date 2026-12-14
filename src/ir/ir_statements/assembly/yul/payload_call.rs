//! Opaque CALL / STATICCALL over one complete `bytes` operand. The receiver
//! and the payload may be Solidity parameters or Solidity locals, so the
//! shape reaches further than `forwarded::encoded` (parameters only).
//!
//! The selector source is unchanged: only the ABI frames this contract
//! actually constructs (`abi.encodeCall` and friends) are dispatchable. A
//! payload with no referenced frame still fails closed, so declaring an
//! interface never widens what a raw payload can reach.
use super::arrays::{args, number, offset, variable};
use super::*;
use solang_parser::pt::YulExpression as Expr;

/// A named operand with a statically known Solidity type. Untyped Yul words
/// are rejected: an `address` or `bytes` we cannot type would dispatch a
/// frame we did not validate.
struct Operand {
    load: Instruction,
    ty: ValueType,
}

fn operand(expr: &Expr, state: &YulLoweringState, ctx: &LoweringContext) -> Option<Operand> {
    let name = variable(expr)?;
    // A Yul local shadows any Solidity name and carries no type. A storage
    // alias is a reference, not the value an EVM word would hold.
    if state.yul_locals.contains_key(name) || ctx.storage_alias(name).is_some() {
        return None;
    }
    if let Some(&index) = ctx.param_index_map.get(name) {
        return Some(Operand {
            load: Instruction::LoadParameter(index),
            ty: ctx.parameter_type(name)?.clone(),
        });
    }
    let slot = ctx.resolve_local(name)?;
    Some(Operand {
        load: Instruction::LoadLocal(slot),
        ty: ctx.local_type(slot)?.clone(),
    })
}

pub(super) fn lower(
    call: &[Expr],
    read_only: bool,
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> Option<()> {
    let (gas, to, amount, start, len, dest, capacity) = match call {
        [gas, to, start, len, dest, capacity] => (gas, to, None, start, len, dest, capacity),
        // A value-carrying CALL inside a view or pure function cannot
        // transfer anything; leave it to the trap path.
        [gas, to, amount, start, len, dest, capacity] if !read_only && !ctx.is_safe => {
            (gas, to, Some(amount), start, len, dest, capacity)
        }
        _ => return None,
    };
    // Only the discarded-output form has a return value we can reproduce:
    // the success flag plus the callee's returndata.
    if !number(dest, 0) || !number(capacity, 0) {
        return None;
    }
    let to = operand(to, state, ctx)?;
    if to.ty != ValueType::Address {
        return None;
    }
    // `add(data, 0x20)` with `mload(data)` names one complete `bytes`
    // object: the offset skips the length word, the load reads it back.
    let base = offset(start, 32)?;
    let name = variable(base)?;
    let [object] = args(len, "mload")? else {
        return None;
    };
    if variable(object)? != name {
        return None;
    }
    let data = operand(base, state, ctx)?;
    if !matches!(data.ty, ValueType::ByteArray { fixed_len: None }) {
        return None;
    }
    let amount = match amount {
        Some(expr) if !number(expr, 0) => {
            let value = operand(expr, state, ctx)?;
            if !matches!(
                value.ty,
                ValueType::Integer {
                    signed: false,
                    bits: 256
                }
            ) {
                return None;
            }
            Some(value.load)
        }
        _ => None,
    };
    let forwarded_gas = args(gas, "gas").is_some_and(<[_]>::is_empty);
    forwarded::forward(
        forwarded::Frame {
            receiver: to.load,
            amount,
            read_only,
            capacity: 0,
        },
        data.load,
        state,
        ctx,
        out,
    )?;
    if !forwarded_gas {
        ctx.record_warning_with_suggestion(
            "Yul CALL ignores its gas argument. Neo N3 has no EVM gas forwarding.",
            "Remove the exact-gas accounting; a Neo call runs with the remaining GAS of the current frame.",
        );
    }
    Some(())
}
