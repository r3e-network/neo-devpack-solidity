//! Read-only calls that encode (bytes32, bytes) and compare a returned
//! bytes4 with the input selector. The memory and calldata forms occur
//! in SignatureChecker. Both require an unambiguous interface declaration.
use super::arrays::{args, number, offset, store, variable};
use super::*;
use solang_parser::pt::{YulBlock, YulExpression as Expr, YulStatement as Stmt};

fn binding(stmt: &Stmt) -> Option<(&str, &Expr)> {
    let Stmt::VariableDeclaration(_, ids, Some(value)) = stmt else {
        return None;
    };
    let [id] = ids.as_slice() else { return None };
    Some((&id.id.name, value))
}

fn payload<'a>(stmts: &'a [Stmt], ptr: &str) -> Option<(&'a str, &'a str)> {
    match stmts {
        [Stmt::FunctionCall(copy)] if copy.id.name == "mcopy" => {
            let [dest, source, n] = copy.arguments.as_slice() else {
                return None;
            };
            if variable(offset(dest, 68)?)? != ptr {
                return None;
            }
            Some((variable(source)?, variable(offset(n, 32)?)?))
        }
        [write, Stmt::FunctionCall(copy)] if copy.id.name == "calldatacopy" => {
            let (head, length) = store(write)?;
            let [dest, Expr::SuffixAccess(_, source, suffix), n] = copy.arguments.as_slice() else {
                return None;
            };
            if variable(offset(head, 68)?)? != ptr
                || variable(offset(dest, 100)?)? != ptr
                || suffix.name != "offset"
                || variable(n)? != variable(length)?
            {
                return None;
            }
            Some((variable(source)?, variable(n)?))
        }
        _ => None,
    }
}

fn comparison<'a>(stmt: &'a Stmt, success: &str, selector: &str) -> Option<&'a str> {
    let Stmt::Assign(_, lhs, value) = stmt else {
        return None;
    };
    let [target] = lhs.as_slice() else {
        return None;
    };
    let [ok, valid] = args(value, "and")? else {
        return None;
    };
    let [size, check] = args(valid, "and")? else {
        return None;
    };
    let [n, limit] = args(size, "gt")? else {
        return None;
    };
    let [load, expected] = args(check, "eq")? else {
        return None;
    };
    let [pos] = args(load, "mload")? else {
        return None;
    };
    if variable(ok)? != success
        || !args(n, "returndatasize")?.is_empty()
        || !number(limit, 31)
        || !number(pos, 0)
        || variable(expected)? != selector
    {
        return None;
    }
    variable(target)
}

pub(super) fn lower(
    block: &YulBlock,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> Option<()> {
    use Instruction::{
        BinaryOp, CallBuiltin, Convert, Drop, EndTry, GetSize, IsType, Jump, JumpIf, Label,
        LoadLocal, LoadParameter, Pack, PushLiteral, StoreLocal, Try,
    };
    let [alloc, first, second, third, copy @ .., invoke, read] = block.statements.as_slice() else {
        return None;
    };
    let (ptr, init) = binding(alloc)?;
    let [free] = args(init, "mload")? else {
        return None;
    };
    let (start, sel) = store(first)?;
    let (hash_dest, hash) = store(second)?;
    let (tail, head_size) = store(third)?;
    if !number(free, 64)
        || variable(start)? != ptr
        || variable(offset(hash_dest, 4)?)? != ptr
        || variable(offset(tail, 36)?)? != ptr
        || !number(head_size, 64)
    {
        return None;
    }
    let selector = variable(sel)?;
    let digest = variable(hash)?;
    let (data, length) = payload(copy, ptr)?;
    let (success, call) = binding(invoke)?;
    let [gas, addr, input, n, output, size] = args(call, "staticcall")? else {
        return None;
    };
    let target = variable(addr)?;
    let result = comparison(read, success, selector)?;
    if !args(gas, "gas")?.is_empty()
        || variable(input)? != ptr
        || variable(offset(n, 100)?)? != length
        || !number(output, 0)
        || !number(size, 32)
        || success == ptr
        || [selector, digest, data, length, target, result]
            .iter()
            .any(|s| *s == ptr || *s == success)
    {
        return None;
    }
    let result = ctx.resolve_local(result)?;
    if ctx.local_type(result)? != &ValueType::Boolean
        || ctx.parameter_type(target)? != &ValueType::Address
        || !matches!(
            ctx.parameter_type(digest)?,
            ValueType::ByteArray {
                fixed_len: Some(32)
            }
        )
        || !matches!(
            ctx.parameter_type(data)?,
            ValueType::ByteArray { fixed_len: None }
        )
        || !matches!(
            ctx.variable_type(selector)?,
            ValueType::ByteArray { fixed_len: Some(4) }
        )
    {
        return None;
    }
    let target = *ctx.param_index_map.get(target)?;
    let digest = *ctx.param_index_map.get(digest)?;
    let data = *ctx.param_index_map.get(data)?;
    // Require adjacent, unconditional reaching definitions. A reassigned
    // selector or a length taken from another object changes the payload.
    let [.., PushLiteral(LiteralValue::ByteArray(bytes)), StoreLocal(sel), LoadParameter(source), GetSize, StoreLocal(len)] =
        out.as_slice()
    else {
        return None;
    };
    if *sel != ctx.resolve_local(selector)?
        || *source != data
        || *len != ctx.resolve_local(length)?
    {
        return None;
    }
    let key: [u8; 4] = bytes.as_slice().try_into().ok()?;
    let name = method_name(
        *sel,
        key,
        &["bytes32", "bytes"],
        crate::type_system::NeoType::bytes_fixed(4),
        ctx,
    )?;
    let caught = ctx.next_label();
    let end = ctx.next_label();
    let check_buffer = ctx.next_label();
    let typed = ctx.next_label();
    let done = ctx.next_label();
    let ret = ctx.allocate_local(format!("__selector_return_{end}"), None);
    let int = |x: u32| PushLiteral(LiteralValue::int(x));
    let bytes = |value: Vec<u8>| PushLiteral(LiteralValue::ByteArray(value));
    let mut word = key.to_vec();
    word.resize(32, 0);
    out.extend([
        PushLiteral(LiteralValue::Boolean(false)),
        StoreLocal(result),
        Try {
            catch_target: caught,
        },
        LoadParameter(data),
        LoadParameter(digest),
        int(2),
        Pack,
        int(5),
        PushLiteral(LiteralValue::String(name)),
        LoadParameter(target),
        CallBuiltin {
            builtin: BuiltinCall::Syscall("System.Contract.Call".into()),
            arg_count: 4,
        },
        StoreLocal(ret),
        EndTry { target: end },
        Label(caught),
        Drop(ValueType::Any),
        EndTry { target: done },
        Label(end),
        // Native bytes4 returns are four bytes. Also accept an actual
        // ABI word, checking all padding bytes before accepting it.
        LoadLocal(ret),
        IsType {
            target: ConvertTarget::ByteArray,
        },
        JumpIf {
            target: check_buffer,
        },
        Jump { target: typed },
        Label(check_buffer),
        LoadLocal(ret),
        IsType {
            target: ConvertTarget::Buffer,
        },
        JumpIf { target: done },
        Label(typed),
        LoadLocal(ret),
        Convert {
            target: ConvertTarget::ByteArray,
        },
        StoreLocal(ret),
        LoadLocal(ret),
        bytes(key.to_vec()),
        BinaryOp(BinaryOperator::Eq),
        LoadLocal(ret),
        bytes(word),
        BinaryOp(BinaryOperator::Eq),
        BinaryOp(BinaryOperator::BitOr),
        Convert {
            target: ConvertTarget::Boolean,
        },
        StoreLocal(result),
        Label(done),
    ]);
    Some(())
}

pub(super) fn method_name(
    slot: usize,
    key: [u8; 4],
    inputs: &[&str],
    output: crate::type_system::NeoType,
    ctx: &LoweringContext,
) -> Option<Vec<u8>> {
    let methods = &ctx.selector_registry.external_methods;
    let method = if let Some(owner) = ctx.selector_owners.get(&slot) {
        methods.get(&(owner.clone(), key))?.as_ref()?
    } else {
        let mut declarations = methods
            .iter()
            .filter(|((_, s), _)| *s == key)
            .map(|(_, decl)| decl.as_ref());
        let first = declarations.next()??;
        if declarations.any(|other| other != Some(first)) {
            return None;
        }
        first
    };
    if method.inputs != inputs || method.output.as_ref() != Some(&output) {
        return None;
    }
    Some(method.name.as_bytes().to_vec())
}
