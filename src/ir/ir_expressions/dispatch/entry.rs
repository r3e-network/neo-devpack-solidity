use super::*;

pub(crate) fn warn_ether_units(ctx: &mut LoweringContext) {
    if !ctx
        .warnings
        .iter()
        .any(|w| w.code.as_deref() == Some("W_ETHER_UNITS"))
    {
        ctx.warnings.push(crate::solidity::Diagnostic::warning(
            "ether units retain Solidity's wei scale (1 ether = 10^18, 1 gwei = 10^9)",
        ).with_code("W_ETHER_UNITS").with_suggestion(
            "no automatic GAS conversion is performed. Review native payments because 1 GAS = 10^8 fractions",
        ));
    }
}

// Expression lowering.
//
// `stacker::maybe_grow` at the entry point lets the compiler handle
// pathologically nested expressions (e.g. `((((((x))))))` or `!!!!!x`
// 10k+ deep) without stack-overflowing. A fuzz-audit in April 2026
// surfaced six such cases (nested parens / unary / binop chains /
// MemberAccess chains / statement blocks) — see docs/FUZZ.md's
// "Recent bug class: DoS-via-unbounded-recursion / expansion" for
// the full catalogue. The 1-MB grow ceiling is generous: real Solidity
// parsers cap expression depth much lower so legitimate code never
// needs the extra stack.
pub(crate) fn lower_expression(
    expr: &Expression,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> bool {
    stacker::maybe_grow(32 * 1024, 1024 * 1024, || {
        lower_expression_inner(expr, ctx, instructions)
    })
}

pub(crate) fn lower_expression_inner(
    expr: &Expression,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> bool {
    // Read an access rooted at a storage array's zero-argument `.push()`
    // (`uint256 v = arr.push().field`, `arr.push()[i]`) by appending the
    // default element and loading through the resulting storage reference.
    if matches!(
        expr,
        Expression::MemberAccess(..) | Expression::ArraySubscript(_, _, Some(_))
    ) && is_push_lvalue(expr)
    {
        let Some(reference) = lower_push_lvalue_reference(expr, ctx, instructions) else {
            return false;
        };
        return emit_storage_load(&reference, ctx, instructions);
    }
    if let Some(result) = try_lower_expression_binary_ops(expr, ctx, instructions) {
        return result;
    }
    if let Some(result) = try_lower_expression_assignments(expr, ctx, instructions) {
        return result;
    }
    if let Some(result) = try_lower_expression_unary(expr, ctx, instructions) {
        return result;
    }
    if let Some(result) = try_lower_expression_comparisons(expr, ctx, instructions) {
        return result;
    }
    if let Some(result) = try_lower_expression_primary(expr, ctx, instructions) {
        return result;
    }
    if let Some(result) = try_lower_expression_calls(expr, ctx, instructions) {
        return result;
    }
    if let Some(result) = try_lower_expression_tuple(expr, ctx, instructions) {
        return result;
    }
    if let Some(result) = try_lower_expression_conditional(expr, ctx, instructions) {
        return result;
    }

    let mut literal_warning = |message: String| ctx.record_warning(message);
    if let Some(literal) = literal_from_expression_with_warning(expr, &mut literal_warning) {
        // Warn when Solidity ether units are used -- the numeric conversion is
        // technically correct (wei=1, gwei=10^9, ether=10^18) but semantically
        // misleading on Neo N3 where the native token is GAS with 10^8 decimals.
        if has_ether_unit(expr) {
            warn_ether_units(ctx);
        }
        instructions.push(Instruction::PushLiteral(literal));
        true
    } else {
        ctx.record_error_with_suggestion(
            format!("unsupported expression '{expr:?}'"),
            "Neo N3 supports: int, string, bytes, bool, address, arrays, maps, structs",
        );
        false
    }
}
