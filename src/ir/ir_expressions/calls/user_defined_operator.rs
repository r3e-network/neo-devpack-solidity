use super::*;

/// User-defined operator dispatch (Solidity 0.8.19+ `using {f as +} for T`).
///
/// When a binary operator has a user-defined binding for the operand's
/// user-defined value type, Solidity lowers `a + b` to `add(a, b)` (the
/// bound function). Neo N3 erases the UDT to its underlying type before
/// operator lowering, so without this interception the raw arithmetic runs
/// on the underlying representation and silently ignores the binding.
///
/// This module resolves the binding table
/// (`LoweringContext::using_operator_bindings`) against the operand's
/// inferred type signature and, when a unique match exists, emits a plain
/// internal `CallFunction` to the bound function with the two operands as
/// arguments — exactly the shape `try_lower_variable_call` produces for
/// `add(a, b)`.
///
/// The match is intentionally narrow:
///   - the operator symbol must have at least one binding;
///   - the left operand's inferred type signature must equal a binding's
///     `target_type` (or the binding is a `for *` wildcard);
///   - exactly one binding may match (ambiguous bindings fall through to
///     the raw operator, preserving the historical behavior + warning).
pub(crate) fn try_lower_user_defined_operator(
    left: &Expression,
    right: &Expression,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
    operator: BinaryOperator,
) -> Option<bool> {
    // Cheap gate: no bindings → nothing to do.
    if ctx.using_operator_bindings.is_empty() {
        return None;
    }

    let op_symbol = operator.symbol();

    // Collect bindings for this operator symbol.
    let candidates: Vec<&(String, String, Option<String>)> = ctx
        .using_operator_bindings
        .iter()
        .filter(|(op, _, _)| op == op_symbol)
        .collect();
    if candidates.is_empty() {
        return None;
    }

    // Unwrap explicitly leaves the nominal type. Its underlying integer
    // still has the same ABI signature, but must use the built-in operator,
    // especially inside the bound function itself.
    for mut operand in [left, right] {
        while let Expression::Parenthesis(_, inner) = operand {
            operand = inner;
        }
        if let Expression::FunctionCall(_, func, _) = operand {
            if matches!(func.as_ref(), Expression::MemberAccess(_, _, id) if id.name == "unwrap")
                && value_type_alias(operand, ctx).is_some()
            {
                return None;
            }
        }
    }

    // Infer the left operand's type signature (the UDT target).
    let left_sig = infer_type_from_expression(left, ctx)
        .map(|ty| normalize_solidity_like_type_signature(&value_type_signature(&ty)));

    // Resolve the unique matching binding.
    let mut matched: Option<&String> = None;
    for (_, func, target) in &candidates {
        let target_matches = match (target, &left_sig) {
            (None, _) => true, // `for *` wildcard
            (Some(t), Some(sig)) => using_target_matches_signature(t, sig),
            (Some(_), None) => false, // unknown operand type — don't guess
        };
        if target_matches {
            if matched.is_some() {
                // Ambiguous: multiple bindings match. Fall through to the
                // raw operator (historical behavior + validate warning).
                return None;
            }
            matched = Some(func);
        }
    }

    let func_name = matched?;

    // The bound function must be a known internal function with 2 params.
    if !ctx.function_names.contains(func_name.as_str()) {
        return None;
    }
    // Confirm a 2-arg overload exists (the actual neo_name is resolved below
    // after argument types are inferred).
    ctx.neo_function_name(func_name, 2)?;

    // Lower `func(left, right)` — same shape as a positional internal call.
    let arg_types: [Option<ValueType>; 2] = [
        infer_type_from_expression(left, ctx),
        infer_type_from_expression(right, ctx),
    ];
    let arg_is_int_literal: [bool; 2] = [
        matches!(left, Expression::NumberLiteral(..)),
        matches!(right, Expression::NumberLiteral(..)),
    ];
    if !lower_call_arg_canonical(func_name, 2, 0, left, ctx, instructions) {
        return Some(false);
    }
    if !lower_call_arg_canonical(func_name, 2, 1, right, ctx, instructions) {
        return Some(false);
    }
    let neo_name = ctx.resolve_overload(func_name, 2, &arg_types, &arg_is_int_literal)?;
    instructions.push(Instruction::CallFunction {
        name: neo_name,
        arg_count: 2,
    });
    // Void bound function used as an operator is invalid Solidity; mirror
    // the void-call convention so the statement-position DROP is balanced.
    Some(!ctx.is_void_function(func_name))
}
