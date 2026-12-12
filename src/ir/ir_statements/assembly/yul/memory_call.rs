//! CALL over a slice of the active linear Yul memory image. A packed
//! batch has no typed receiver. Resolve only unambiguous ABI selectors.
use super::arrays::{args, number, variable};
use super::*;
use crate::solidity::ExternalMethod;
use crate::type_system::NeoType;
use solang_parser::pt::YulExpression as Expr;
use std::collections::BTreeMap;
use Instruction::{Convert, LoadLocal, StoreLocal};

fn methods(ctx: &LoweringContext) -> Vec<([u8; 4], ExternalMethod)> {
    let mut table = BTreeMap::new();
    // ERC-20 calls often occur in raw bytes without a Solidity import.
    for (key, name, inputs) in [
        ([0xa9, 0x05, 0x9c, 0xbb], "transfer", "address,uint256"),
        ([0x09, 0x5e, 0xa7, 0xb3], "approve", "address,uint256"),
        (
            [0x23, 0xb8, 0x72, 0xdd],
            "transferFrom",
            "address,address,uint256",
        ),
    ] {
        table.insert(
            key,
            Some(ExternalMethod {
                name: name.into(),
                inputs: inputs.split(',').map(str::to_owned).collect(),
                output: Some(NeoType::Boolean),
            }),
        );
    }
    for ((owner, key), decl) in &ctx.selector_registry.external_methods {
        if owner == &ctx.current_contract_name {
            continue;
        }
        let entry = table.entry(*key).or_insert_with(|| decl.clone());
        if entry != decl {
            *entry = None;
        }
    }
    table
        .into_iter()
        .filter_map(|(key, decl)| {
            let method = decl?;
            forwarded::supported(&method).then_some((key, method))
        })
        .collect()
}

pub(super) fn lower(
    call: &[Expr],
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> Option<()> {
    let [gas, to, amount, start, size, dest, capacity] = call else {
        return None;
    };
    if !state.linear
        || ctx.is_safe
        || !args(gas, "gas")?.is_empty()
        || !number(dest, 0)
        || !number(capacity, 0)
    {
        return None;
    }
    let local = |expr| {
        state
            .yul_locals
            .get(variable(expr)?)
            .copied()
            .map(LoadLocal)
    };
    let to = local(to)?;
    let amount = if number(amount, 0) {
        None
    } else {
        Some(local(amount)?)
    };
    let start = local(start)?;
    let size = local(size)?;
    let mem = state.memory_local?;
    let methods = methods(ctx);
    if methods.is_empty() {
        return None;
    }
    let id = ctx.next_label();
    let receiver = ctx.allocate_local(format!("#memory_to_{id}"), None);
    let payload = ctx.allocate_local(format!("#memory_input_{id}"), None);
    // Yul addresses are the low 160 bits of a word. Neo UInt160 uses
    // memory order, so reverse only after normalizing to exactly 20 bytes.
    out.extend([
        to,
        Instruction::AbiInteger {
            width: 20,
            sign_extend: true,
        },
        Convert {
            target: ConvertTarget::Buffer,
        },
        Instruction::Dup,
        Instruction::ReverseItems,
        Convert {
            target: ConvertTarget::ByteArray,
        },
        StoreLocal(receiver),
        LoadLocal(mem),
        start,
        size,
        Instruction::Substr,
        Convert {
            target: ConvertTarget::ByteArray,
        },
        StoreLocal(payload),
    ]);
    ctx.record_warning_with_suggestion(
        "Yul memory CALL forwards zero-value calls with supported selectors only.",
        "Include the target interfaces in the compilation unit for selectors beyond ERC-20 transfer, approve and transferFrom.",
    );
    forwarded::dispatch(
        forwarded::Frame {
            receiver: LoadLocal(receiver),
            amount,
            read_only: false,
            capacity: 0,
        },
        LoadLocal(payload),
        methods,
        state,
        ctx,
        out,
    )
}
