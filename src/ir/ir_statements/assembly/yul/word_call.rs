//! Zero-value Yul CALL frames with known interface methods. The input
//! consists of a selector followed by ABI-encoded arguments.
//! Preserve the distinction between an empty response and a false word.
use super::arrays::{args, number, offset, store, variable};
use super::*;
use solang_parser::pt::{YulExpression as Expr, YulStatement as Stmt};
use Instruction::{Convert, LoadLocal, LoadParameter, MemCpy, Pack, PushLiteral, StoreLocal};
fn int(n: usize) -> Instruction {
    PushLiteral(LiteralValue::int(n))
}

fn word_method(decl: &crate::solidity::ExternalMethod) -> bool {
    decl.output == Some(crate::type_system::NeoType::Boolean)
        && !decl.inputs.is_empty()
        && decl.inputs.len() <= 3
        && decl
            .inputs
            .iter()
            .all(|ty| matches!(ty.as_str(), "address" | "uint256"))
}

fn target(
    call: &[Expr],
    capacity: u64,
    state: &YulLoweringState,
    ctx: &LoweringContext,
) -> Option<usize> {
    let [gas, addr, amount, _, _, output, len] = call else {
        return None;
    };
    let name = variable(addr)?;
    if ctx.is_safe
        || !args(gas, "gas")?.is_empty()
        || !number(amount, 0)
        || !number(output, 0)
        || !number(len, capacity)
        || state.yul_locals.contains_key(name)
        || ctx.parameter_type(name)? != &ValueType::Address
    {
        return None;
    }
    ctx.param_index_map.get(name).copied()
}

pub(super) fn masked_address(expr: &Expr) -> Option<&str> {
    let [addr, mask] = args(expr, "and")? else {
        return None;
    };
    if let Expr::HexNumberLiteral(_, value, _) = mask {
        let hex = value.trim_start_matches("0x");
        return (hex.len() == 40 && hex.bytes().all(|b| b == b'f' || b == b'F'))
            .then_some(variable(addr)?);
    }
    let [shift, inverted] = args(mask, "shr")? else {
        return None;
    };
    let [zero] = args(inverted, "not")? else {
        return None;
    };
    if !number(shift, 96) || !number(zero, 0) {
        return None;
    }
    variable(addr)
}

/// Accept exactly the failure branch that forwards the entire call error.
/// A different offset, truncated copy or any extra effect needs full lowering.
fn checked_invocation(stmt: &Stmt) -> Option<&[Expr]> {
    let Stmt::If(_, condition, block) = stmt else {
        return None;
    };
    let [invoke] = args(condition, "iszero")? else {
        return None;
    };
    let [Stmt::FunctionCall(copy), Stmt::FunctionCall(revert)] = block.statements.as_slice() else {
        return None;
    };
    let [dst, src, n] = copy.arguments.as_slice() else {
        return None;
    };
    let [start, size] = revert.arguments.as_slice() else {
        return None;
    };
    if copy.id.name != "returndatacopy"
        || revert.id.name != "revert"
        || ![dst, src, start].into_iter().all(|v| number(v, 0))
        || !args(n, "returndatasize")?.is_empty()
        || !args(size, "returndatasize")?.is_empty()
    {
        return None;
    }
    args(invoke, "call")
}

/// Lower a complete selector-prefixed scratch frame. Match the declared
/// types and offsets before producing a call, then let the ordinary Yul
/// lowerer handle the caller's success checks and error propagation.
pub(super) fn prefix<'a>(
    body: &'a [Stmt],
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> Option<&'a [Stmt]> {
    let [save @ Stmt::VariableDeclaration(_, ids, Some(init)), head, tail @ ..] = body else {
        return None;
    };
    let [id] = ids.as_slice() else { return None };
    let [free] = args(init, "mload")? else {
        return None;
    };
    let (start, sel) = store(head)?;
    let sel = ctx.resolve_local(variable(sel)?)?;
    let ptr = id.id.name.as_str();
    let allocated = variable(start) == Some(ptr);
    if !number(free, 64)
        || (!allocated && !number(start, 0))
        || ctx.local_type(sel)? != &(ValueType::ByteArray { fixed_len: Some(4) })
    {
        return None;
    }
    let [.., PushLiteral(LiteralValue::ByteArray(bytes)), StoreLocal(last)] = out.as_slice() else {
        return None;
    };
    if *last != sel {
        return None;
    }
    let selector: [u8; 4] = bytes.as_slice().try_into().ok()?;
    let owner = ctx.selector_owners.get(&sel)?;
    let decl = ctx
        .selector_registry
        .external_methods
        .get(&(owner.clone(), selector))?
        .as_ref()?;
    if !word_method(decl) || tail.len() <= decl.inputs.len() {
        return None;
    }
    let (writes, tail) = tail.split_at(decl.inputs.len());
    let (call, result, rest) = match tail {
        [check @ Stmt::If(..)] if allocated => (checked_invocation(check)?, None, &tail[1..]),
        [Stmt::Assign(_, lhs, invocation), rest @ ..] if !allocated => {
            let [result] = lhs.as_slice() else {
                return None;
            };
            let result = ctx.resolve_local(variable(result)?)?;
            if ctx.local_type(result)? != &ValueType::Boolean {
                return None;
            }
            (args(invocation, "call")?, Some(result), rest)
        }
        _ => return None,
    };
    let capacity = if allocated { 0 } else { 32 };
    let receiver = target(call, capacity, state, ctx)?;
    if ctx.param_address_owners.get(&receiver)? != owner
        || (allocated && variable(&call[3]) != Some(ptr))
        || (!allocated && !number(&call[3], 0))
        || !number(&call[4], 4 + 32 * writes.len() as u64)
        || ctx.variable_type(ptr).is_some()
    {
        return None;
    }
    let mut params = Vec::new();
    for (index, (write, ty)) in writes.iter().zip(&decl.inputs).enumerate() {
        let (pos, expr) = store(write)?;
        let delta = 4 + 32 * index as u64;
        if allocated {
            if variable(offset(pos, delta)?)? != ptr {
                return None;
            }
        } else if !number(pos, delta) {
            return None;
        }
        let name = if ty == "address" {
            let name = masked_address(expr)?;
            if ctx.parameter_type(name)? != &ValueType::Address {
                return None;
            }
            name
        } else {
            let name = variable(expr)?;
            if !matches!(
                ctx.parameter_type(name)?,
                ValueType::Integer {
                    signed: false,
                    bits: 256
                }
            ) {
                return None;
            }
            name
        };
        params.push(*ctx.param_index_map.get(name)?);
    }
    let method = decl.clone();
    let mut code = Vec::new();
    // An allocated frame has no following statements and no live memory
    // result. A scratch frame may still be inspected by the rest of the block.
    if !allocated {
        if !lower_yul_statement(save, state, ctx, &mut code)
            || !lower_yul_statement(head, state, ctx, &mut code)
        {
            return None;
        }
        let memory = state.ensure_memory(ctx);
        for (index, arg) in params.iter().enumerate() {
            code.extend([
                LoadLocal(memory),
                int(4 + 32 * index),
                LoadParameter(*arg),
                Convert {
                    target: ConvertTarget::ByteArray,
                },
            ]);
            coerce_to_fixed_bytes(32, true, ctx, &mut code);
            code.extend([int(0), int(32), MemCpy]);
        }
    }
    code.extend(params.iter().rev().copied().map(LoadParameter));
    code.extend([int(params.len()), Pack]);
    super::forwarded::invoke(
        &super::forwarded::Frame {
            receiver: LoadParameter(receiver),
            capacity: capacity as usize,
            read_only: false,
            amount: None,
        },
        &method,
        state,
        ctx,
        &mut code,
    )?;
    if let Some(result) = result {
        code.push(StoreLocal(result));
    } else {
        let ok = ctx.next_label();
        code.extend([
            Instruction::LogicalNot,
            Instruction::JumpIf { target: ok },
            Instruction::LoadReturnData,
            Instruction::Throw,
            Instruction::Label(ok),
        ]);
    }
    out.extend(code);
    Some(rest)
}

/// Forward an ABI byte string through a typed interface parameter. Only
/// dispatch selectors declared on that interface. Keep the selector order
/// deterministic and reject absent or incomplete frames.
pub(super) fn encoded(
    call: &[Expr],
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> Option<()> {
    let capacity = if number(call.last()?, 0) { 0 } else { 32 };
    let receiver = target(call, capacity, state, ctx)?;
    let data = variable(offset(&call[3], 32)?)?;
    let [object] = args(&call[4], "mload")? else {
        return None;
    };
    if variable(object)? != data
        || state.yul_locals.contains_key(data)
        || !matches!(
            ctx.parameter_type(data)?,
            ValueType::ByteArray { fixed_len: None }
        )
    {
        return None;
    }
    let data = *ctx.param_index_map.get(data)?;
    let owner = ctx.param_address_owners.get(&receiver)?;
    let mut methods: Vec<_> = ctx
        .selector_registry
        .external_methods
        .iter()
        .filter_map(|((name, key), decl)| {
            let decl = decl.as_ref()?;
            if name != owner {
                return None;
            }
            let supported = if capacity == 0 {
                super::forwarded::supported(decl)
            } else {
                word_method(decl)
            };
            supported.then(|| (*key, decl.clone()))
        })
        .collect();
    if methods.is_empty() {
        return None;
    }
    methods.sort_by_key(|(key, _)| *key);
    super::forwarded::dispatch(
        super::forwarded::Frame {
            receiver: LoadParameter(receiver),
            capacity: capacity as usize,
            read_only: false,
            amount: None,
        },
        LoadParameter(data),
        methods,
        state,
        ctx,
        out,
    )
}

/// Safe and other libraries call an adjacent selector-prefixed bytes local.
/// Decode the actual bytes, including selector and padding checks, so a
/// modified buffer cannot silently dispatch with stale argument values.
pub(super) fn saved(
    call: &[Expr],
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> Option<()> {
    let [gas, addr, amount, start, len, dest, capacity] = call else {
        return None;
    };
    let name = variable(addr)?;
    let data = variable(offset(start, 32)?)?;
    let [object] = args(len, "mload")? else {
        return None;
    };
    let slot = ctx.resolve_local(data)?;
    let receiver = *ctx.param_index_map.get(name)?;
    if ctx.is_safe
        || state.yul_locals.contains_key(data)
        || state.yul_locals.contains_key(name)
        || !number(amount, 0)
        || !number(dest, 0)
        || !number(capacity, 32)
        || ctx.parameter_type(name)? != &ValueType::Address
        || variable(object)? != data
        || !matches!(out.last(), Some(StoreLocal(stored)) if *stored == slot)
    {
        return None;
    }
    let (key, method) = ctx.literal_payloads.get(&slot)?.clone();
    if !matches!(args(gas, "gas"), Some([])) {
        let [available, reserve] = args(gas, "sub")? else {
            return None;
        };
        if !args(available, "gas")?.is_empty()
            || !matches!(reserve, Expr::NumberLiteral(_, _, exp, _) if exp.is_empty())
        {
            return None;
        }
        ctx.record_warning_with_suggestion(
            "Yul CALL uses Neo invocation gas. The requested EVM gas reserve is not enforced.",
            "Account for the full Neo invocation when budgeting gas.",
        );
    }
    super::forwarded::dispatch(
        super::forwarded::Frame {
            receiver: LoadParameter(receiver),
            capacity: 32,
            read_only: false,
            amount: None,
        },
        LoadLocal(slot),
        vec![(key, method)],
        state,
        ctx,
        out,
    )
}
