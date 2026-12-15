use super::*;

/// Task #94 — lower the children of a tuple-return expression, recursively
/// flattening nested `Expression::List` into leaf values. Each leaf is a
/// single expression lowered via `lower_expression`; `flat_count` is
/// incremented once per leaf so the caller can pass the right `arg_count`
/// to `AbiEncode`.
pub(crate) fn flatten_tuple_return_params(
    params: &[(solang_parser::pt::Loc, Option<solang_parser::pt::Parameter>)],
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
    flat_count: &mut usize,
) -> bool {
    for (_, param) in params.iter() {
        let Some(parameter) = param else {
            return false;
        };
        match &parameter.ty {
            Expression::List(_, inner_params) => {
                if !flatten_tuple_return_params(inner_params, ctx, instructions, flat_count) {
                    return false;
                }
            }
            expr => {
                let Some(value_type) = infer_type_from_expression(expr, ctx) else {
                    return false;
                };
                if !lower_static_abi_return_expr_slot(expr, &value_type, ctx, instructions) {
                    return false;
                }
                *flat_count += 1;
            }
        }
    }
    true
}

/// A direct return of an internal/library call has one Array on the stack.
/// Public and external callees can already supply canonical ABI bytes. Inspect
/// the result once and encode only native tuples at the public boundary.
pub(crate) fn encode_forwarded_tuple(
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> bool {
    let types = ctx.return_types().to_vec();
    if types.len() < 2 || !ctx.is_externally_callable() {
        return true;
    }
    let mut head = 0;
    for ty in &types {
        if let Some(count) = abi_static_slot_count_ctx(ty, ctx) {
            head += count;
        } else if abi_dynamic_value_type_is_supported_ctx(ty, ctx) {
            head += 1;
        } else {
            return true;
        }
    }
    let done = ctx.next_label();
    out.extend([
        Instruction::Dup,
        Instruction::IsType {
            target: ConvertTarget::Array,
        },
        Instruction::JumpIf { target: done },
    ]);
    let mut locals = Vec::with_capacity(types.len());
    for (i, ty) in types.iter().enumerate() {
        let local = ctx.allocate_local(format!("#ret_{done}_{i}"), Some(ty.clone()));
        out.extend([
            Instruction::Dup,
            Instruction::PushLiteral(LiteralValue::int(i)),
            Instruction::ArrayGet,
            Instruction::StoreLocal(local),
        ]);
        locals.push(local);
    }
    out.push(Instruction::Drop(ValueType::Any));
    if emit_abi_tuple_locals(&locals, &types, head, ctx, out) != Some(true) {
        ctx.record_error("failed to encode forwarded ABI return tuple");
        return false;
    }
    out.push(Instruction::Label(done));
    true
}
