//! Yul forwarding helpers taking a target address and ABI bytes. Construct
//! the selector table from the payloads actually encoded by this contract.
use super::arrays::{args, number, offset, store, variable};
use super::*;
use crate::solidity::ExternalMethod;
use solang_parser::pt::{YulBlock, YulExpression as Expr, YulStatement as Stmt};
use Instruction::{
    BinaryOp, CallBuiltin, Convert, Dup, GetSize, Jump, JumpIf, Label, LoadLocal, LoadParameter,
    Pack, PushLiteral, StoreLocal, Substr,
};

fn int(n: usize) -> Instruction {
    PushLiteral(LiteralValue::int(n))
}

pub(super) struct Frame {
    pub(super) receiver: Instruction,
    pub(super) capacity: usize,
    pub(super) read_only: bool,
    pub(super) amount: Option<Instruction>,
}

/// Recognize the complete free pointer allocation and copy in a helper
/// returning the last call's data. Return a fresh, writable bytes object.
pub(super) fn returned_bytes(
    block: &YulBlock,
    ctx: &LoweringContext,
    out: &mut Vec<Instruction>,
) -> Option<()> {
    let [Stmt::Assign(_, dst, init), rest @ ..] = block.statements.as_slice() else {
        return None;
    };
    let (length, copy, update) = match rest {
        [length, Stmt::FunctionCall(copy), update] if copy.id.name == "returndatacopy" => {
            (length, copy, update)
        }
        [update, length, Stmt::FunctionCall(copy)] => (length, copy, update),
        _ => return None,
    };
    let [result] = dst.as_slice() else {
        return None;
    };
    let result = variable(result)?;
    let slot = ctx.resolve_local(result)?;
    let [free] = args(init, "mload")? else {
        return None;
    };
    let (target, size) = store(length)?;
    let [dest, from, count] = copy.arguments.as_slice() else {
        return None;
    };
    let (pointer, after) = store(update)?;
    let [base, delta] = args(after, "add")? else {
        return None;
    };
    let bytes = match args(delta, "add") {
        Some([header, bytes]) if number(header, 32) => bytes,
        _ => {
            // roundUp32(32 + returndatasize())
            let [rounded, mask] = args(delta, "and")? else {
                return None;
            };
            let [bytes, padding] = args(rounded, "add")? else {
                return None;
            };
            let [low] = args(mask, "not")? else {
                return None;
            };
            if !number(padding, 63) || !number(low, 31) {
                return None;
            }
            bytes
        }
    };
    if !matches!(
        ctx.local_type(slot)?,
        ValueType::ByteArray { fixed_len: None }
    ) || !number(free, 64)
        || variable(target)? != result
        || copy.id.name != "returndatacopy"
        || variable(offset(dest, 32)?)? != result
        || !number(from, 0)
        || !number(pointer, 64)
        || variable(base)? != result
        || [size, count, bytes]
            .iter()
            .any(|e| !args(e, "returndatasize").is_some_and(<[_]>::is_empty))
    {
        return None;
    }
    out.extend([
        Instruction::LoadReturnData,
        Convert {
            target: ConvertTarget::ByteArray,
        },
        Convert {
            target: ConvertTarget::Buffer,
        },
        StoreLocal(slot),
    ]);
    Some(())
}

pub(super) fn encoded(
    call: &[Expr],
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> Option<()> {
    let (gas, target, value, start, len, dest, limit) = match call {
        [gas, target, start, len, dest, limit] => (gas, target, None, start, len, dest, limit),
        [gas, target, amount, start, len, dest, limit] if !ctx.is_safe => {
            (gas, target, Some(amount), start, len, dest, limit)
        }
        _ => return None,
    };
    let name = variable(target)?;
    let receiver = *ctx.param_index_map.get(name)?;
    let data = variable(offset(start, 32)?)?;
    let [obj] = args(len, "mload")? else {
        return None;
    };
    let capacity = [0, 32, 64].into_iter().find(|n| number(limit, *n))? as usize;
    if !args(gas, "gas")?.is_empty()
        || !number(dest, 0)
        || variable(obj)? != data
        || state.yul_locals.contains_key(name)
        || state.yul_locals.contains_key(data)
        || ctx.parameter_type(name)? != &ValueType::Address
        || ctx
            .param_address_owners
            .get(&receiver)
            .is_some_and(|ty| ctx.is_contract_type_name(ty))
        || !matches!(
            ctx.parameter_type(data)?,
            ValueType::ByteArray { fixed_len: None }
        )
    {
        return None;
    }
    let data = *ctx.param_index_map.get(data)?;
    let amount = if let Some(expr) = value.filter(|v| !number(v, 0)) {
        let param = variable(expr)?;
        if state.yul_locals.contains_key(param)
            || !matches!(
                ctx.parameter_type(param)?,
                ValueType::Integer {
                    signed: false,
                    bits: 256
                }
            )
        {
            return None;
        }
        Some(LoadParameter(*ctx.param_index_map.get(param)?))
    } else {
        None
    };
    forward(
        Frame {
            receiver: LoadParameter(receiver),
            capacity,
            read_only: value.is_none(),
            amount,
        },
        LoadParameter(data),
        state,
        ctx,
        out,
    )
}

/// Solidity helpers such as Address.functionStaticCall receive the same
/// ABI bytes and return a (success, returndata) tuple instead of writing
/// an output prefix to Yul memory.
pub(crate) fn forward_solidity(
    target: &Expression,
    payload: &Expression,
    read_only: bool,
    amount: Option<usize>,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> Option<()> {
    let (Expression::Variable(target), Expression::Variable(payload)) = (target, payload) else {
        return None;
    };
    if ctx.resolve_local(&target.name).is_some()
        || ctx.resolve_local(&payload.name).is_some()
        || ctx.parameter_type(&target.name)? != &ValueType::Address
        || !matches!(
            ctx.parameter_type(&payload.name)?,
            ValueType::ByteArray { fixed_len: None }
        )
    {
        return None;
    }
    let receiver = *ctx.param_index_map.get(&target.name)?;
    let data = *ctx.param_index_map.get(&payload.name)?;
    let frame = Frame {
        receiver: LoadParameter(receiver),
        capacity: 0,
        read_only,
        amount: amount.map(LoadLocal),
    };
    forward(
        frame,
        LoadParameter(data),
        &mut YulLoweringState::new(),
        ctx,
        out,
    )?;
    out.extend([Instruction::LoadReturnData, Instruction::Swap, int(2), Pack]);
    Some(())
}

pub(super) fn forward(
    frame: Frame,
    data: Instruction,
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> Option<()> {
    let plan = ctx.forwarding.as_deref_mut()?;
    if !plan.ready {
        plan.deferred = true;
        return None;
    }
    let methods: Vec<_> = plan
        .methods
        .iter()
        .filter_map(|(key, method)| {
            let decl = method.as_ref()?;
            supported(decl).then(|| (*key, decl.clone()))
        })
        .collect();
    if methods.is_empty() {
        // For the recognised Yul CALL(target, value, bytes) frame a nonzero
        // payment is unsupported, and no selector can match at value zero.
        // Follow dispatch's failure path even when the table is empty. A
        // skipped block would retain a stale success flag and returndata.
        if !plan.methods.is_empty() || !matches!(frame.amount, Some(LoadParameter(_))) {
            return None;
        }
        ctx.record_warning_with_suggestion(
            "CALL has no declared ABI selectors and always returns false. No value is transferred.",
            "Use an explicit Neo native token transfer or encode a supported method with abi.encodeCall.",
        );
        failed_call(out);
        return Some(());
    }
    if matches!(frame.amount, Some(LoadParameter(_))) {
        ctx.record_warning_with_suggestion(
            "CALL forwards declared ABI selectors only and returns false for nonzero value",
            "Use an explicit native token transfer for payments on Neo N3.",
        );
    }
    dispatch(frame, data, methods, state, ctx, out)
}

pub(super) fn supported(decl: &ExternalMethod) -> bool {
    decl.inputs.iter().all(|s| {
        super::forwarded_frame::frame_type(s)
            .is_some_and(|ty| super::forwarded_frame::decodable(&ty))
    }) && decl.output.as_ref().is_none_or(|ty| {
        matches!(
            ValueType::from_neotype(ty),
            ValueType::Boolean
                | ValueType::Integer { .. }
                | ValueType::Address
                | ValueType::ByteArray { .. }
                | ValueType::String
        )
    })
}

pub(super) fn dispatch(
    frame: Frame,
    data: Instruction,
    methods: Vec<([u8; 4], ExternalMethod)>,
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> Option<()> {
    let end = ctx.next_label();
    let failed = ctx.next_label();
    if let Some(amount) = frame.amount.as_ref() {
        out.extend([
            amount.clone(),
            Instruction::LogicalNot,
            JumpIf { target: failed },
        ]);
    }
    let selector = ctx.allocate_local(format!("#word_selector_{end}"), None);
    out.extend([
        data.clone(),
        GetSize,
        int(4),
        BinaryOp(BinaryOperator::Ge),
        JumpIf { target: failed },
        data.clone(),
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
        ]);
        let types = method
            .inputs
            .iter()
            .map(|s| super::forwarded_frame::frame_type(s))
            .collect::<Option<Vec<_>>>()?;
        // Validate the whole frame - head, nested regions and every tail -
        // before any argument reaches the stack, so a rejected frame leaves
        // the caller's stack balanced.
        let args = super::forwarded_frame::decode_params(&data, &types, failed, ctx, out);
        // `System.Contract.Call` takes one argument array, and `PACK` builds
        // index 0 from the TOP of the stack, so push the arguments last-first.
        for slot in args.iter().rev() {
            out.push(LoadLocal(*slot));
        }
        out.extend([int(method.inputs.len()), Pack]);
        invoke(&frame, &method, state, ctx, out)?;
        out.extend([Jump { target: end }, Label(next)]);
    }

    out.push(Label(failed));
    failed_call(out);
    out.push(Label(end));
    Some(())
}

fn failed_call(out: &mut Vec<Instruction>) {
    out.extend([
        PushLiteral(LiteralValue::ByteArray(Vec::new())),
        Instruction::StoreReturnData,
        PushLiteral(LiteralValue::Boolean(false)),
    ]);
}

/// The Neo argument array is on the stack. A void method returns Null.
/// A tuple method returns ABI bytes. Scalar results require a typed word.
pub(super) fn invoke(
    frame: &Frame,
    method: &ExternalMethod,
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> Option<()> {
    let caught = ctx.next_label();
    let value = ctx.next_label();
    let ready = ctx.next_label();
    let finish = ctx.next_label();
    let ok = ctx.allocate_local(format!("#word_call_ok_{finish}"), None);
    out.extend([
        Instruction::Try {
            catch_target: caught,
        },
        int(if frame.read_only { 5 } else { 15 }),
        PushLiteral(LiteralValue::String(method.name.as_bytes().to_vec())),
        frame.receiver.clone(),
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
    ]);
    if let Some(ty) = method.output.as_ref().map(ValueType::from_neotype) {
        if matches!(ty, ValueType::Boolean | ValueType::Integer { .. }) {
            let scalar = ctx.next_label();
            out.extend([
                Dup,
                Instruction::IsType {
                    target: ConvertTarget::ByteArray,
                },
                JumpIf { target: scalar },
                Jump { target: ready },
                Label(scalar),
            ]);
        }
        emit_abi_encode_single_stack_value_for_type(&ty, ctx, out)?;
    }
    out.push(Label(ready));
    super::static_call::finish(caught, finish, ok, frame.capacity, state, ctx, out);
    Some(())
}
