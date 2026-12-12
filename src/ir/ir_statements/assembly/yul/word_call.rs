//! Zero-value Yul CALL frames with known interface methods. The input
//! consists of a selector followed by address and uint256 ABI words.
//! Preserve the distinction between an empty response and a false word.
use super::arrays::{args, number, offset, store, variable};
use super::*;
use solang_parser::pt::{YulExpression as Expr, YulStatement as Stmt};
use Instruction::{
    BinaryOp, CallBuiltin, Convert, Dup, GetSize, Jump, JumpIf, Label, LoadLocal, LoadParameter,
    MemCpy, Pack, PushLiteral, StoreLocal, Substr,
};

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

fn target(call: &[Expr], state: &YulLoweringState, ctx: &LoweringContext) -> Option<usize> {
    let [gas, addr, amount, _, _, output, len] = call else {
        return None;
    };
    let name = variable(addr)?;
    if ctx.is_safe
        || !args(gas, "gas")?.is_empty()
        || !number(amount, 0)
        || !number(output, 0)
        || !number(len, 32)
        || state.yul_locals.contains_key(name)
        || ctx.parameter_type(name)? != &ValueType::Address
    {
        return None;
    }
    ctx.param_index_map.get(name).copied()
}

fn masked_address(expr: &Expr) -> Option<&str> {
    let [addr, mask] = args(expr, "and")? else {
        return None;
    };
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
    if !number(free, 64)
        || !number(start, 0)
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
    let [Stmt::Assign(_, lhs, invocation), rest @ ..] = tail else {
        return None;
    };
    let [result] = lhs.as_slice() else {
        return None;
    };
    let result = ctx.resolve_local(variable(result)?)?;
    let call = args(invocation, "call")?;
    let receiver = target(call, state, ctx)?;
    if ctx.param_contracts.get(&receiver)? != owner
        || !number(&call[3], 0)
        || !number(&call[4], 4 + 32 * writes.len() as u64)
        || ctx.local_type(result)? != &ValueType::Boolean
        || ctx.variable_type(&id.id.name).is_some()
    {
        return None;
    }
    let mut params = Vec::new();
    for (index, (write, ty)) in writes.iter().zip(&decl.inputs).enumerate() {
        let (pos, expr) = store(write)?;
        if !number(pos, 4 + 32 * index as u64) {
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
    let method = decl.name.clone();
    let mut code = Vec::new();
    if !lower_yul_statement(save, state, ctx, &mut code)
        || !lower_yul_statement(head, state, ctx, &mut code)
    {
        return None;
    }
    // Reuse the already typed arguments. Encode the same words into
    // scratch space so later mload reads observe the original stores.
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
    code.extend(params.iter().rev().copied().map(LoadParameter));
    code.extend([int(params.len()), Pack]);
    invoke(receiver, &method, state, ctx, &mut code);
    code.push(StoreLocal(result));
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
    let receiver = target(call, state, ctx)?;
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
    let owner = ctx.param_contracts.get(&receiver)?;
    let mut methods: Vec<_> = ctx
        .selector_registry
        .external_methods
        .iter()
        .filter_map(|((name, key), decl)| {
            let decl = decl.as_ref()?;
            (name == owner && word_method(decl)).then(|| (*key, decl.clone()))
        })
        .collect();
    if methods.is_empty() {
        return None;
    }
    methods.sort_by_key(|(key, _)| *key);
    let end = ctx.next_label();
    let failed = ctx.next_label();
    let selector = ctx.allocate_local(format!("#word_selector_{end}"), None);
    out.extend([
        LoadParameter(data),
        GetSize,
        int(4),
        BinaryOp(BinaryOperator::Ge),
        JumpIf { target: failed },
        LoadParameter(data),
        int(0),
        int(4),
        Substr,
        Convert {
            target: ConvertTarget::ByteArray,
        },
        StoreLocal(selector),
    ]);
    for (key, method) in methods {
        let next = ctx.next_label();
        out.extend([
            LoadLocal(selector),
            PushLiteral(LiteralValue::ByteArray(key.to_vec())),
            BinaryOp(BinaryOperator::Eq),
            JumpIf { target: next },
            LoadParameter(data),
            GetSize,
            int(4 + 32 * method.inputs.len()),
            BinaryOp(BinaryOperator::Eq),
            JumpIf { target: failed },
        ]);
        // Validate the entire frame before putting arguments on the stack.
        for (i, ty) in method.inputs.iter().enumerate() {
            let start = 4 + i * 32;
            if ty == "address" {
                out.extend([
                    LoadParameter(data),
                    int(start),
                    int(12),
                    Substr,
                    Convert {
                        target: ConvertTarget::Integer,
                    },
                    Instruction::LogicalNot,
                    JumpIf { target: failed },
                ]);
            }
        }
        for (i, ty) in method.inputs.iter().enumerate().rev() {
            let start = 4 + i * 32;
            let is_address = ty == "address";
            let padding = if is_address { 12 } else { 0 };
            out.extend([
                LoadParameter(data),
                int(start + padding),
                int(32 - padding),
                Substr,
                Convert {
                    target: ConvertTarget::Buffer,
                },
                Dup,
                Instruction::ReverseItems,
                Convert {
                    target: if is_address {
                        ConvertTarget::ByteArray
                    } else {
                        ConvertTarget::Integer
                    },
                },
            ]);
        }
        out.extend([int(method.inputs.len()), Pack]);
        invoke(receiver, &method.name, state, ctx, out);
        out.extend([Jump { target: end }, Label(next)]);
    }
    let rd = ctx.returndata_slot();
    out.extend([
        Label(failed),
        PushLiteral(LiteralValue::ByteArray(Vec::new())),
        StoreLocal(rd),
        PushLiteral(LiteralValue::Boolean(false)),
        Label(end),
    ]);
    Some(())
}

/// The Neo argument array is already on the stack. A void method returns
/// Null. Preserve that as zero bytes so the Solidity caller can perform
/// its explicit contract-existence check. A false return is a full word.
fn invoke(
    receiver: usize,
    method: &str,
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) {
    let caught = ctx.next_label();
    let value = ctx.next_label();
    let ready = ctx.next_label();
    let finish = ctx.next_label();
    let scalar = ctx.next_label();
    let ok = ctx.allocate_local(format!("#word_call_ok_{finish}"), None);
    out.extend([
        Instruction::Try {
            catch_target: caught,
        },
        int(15),
        PushLiteral(LiteralValue::String(method.as_bytes().to_vec())),
        LoadParameter(receiver),
        CallBuiltin {
            builtin: BuiltinCall::Syscall("System.Contract.Call".into()),
            arg_count: 4,
        },
        Dup,
        PushLiteral(LiteralValue::Null),
        BinaryOp(BinaryOperator::Eq),
        JumpIf { target: value },
        Instruction::Drop(ValueType::Any),
        PushLiteral(LiteralValue::ByteArray(Vec::new())),
        Jump { target: ready },
        Label(value),
        // Solidity methods returning an ABI tuple may already provide
        // raw return bytes. Copy them unchanged, preserving their length.
        Dup,
        Instruction::IsType {
            target: ConvertTarget::ByteArray,
        },
        JumpIf { target: scalar },
        Jump { target: ready },
        Label(scalar),
        Convert {
            target: ConvertTarget::ByteArray,
        },
    ]);
    coerce_to_fixed_bytes(32, true, ctx, out);
    out.push(Label(ready));
    super::static_call::finish(caught, finish, ok, 32, state, ctx, out);
}
