use super::*;

/// Lower a binary operator, first checking for a user-defined operator
/// binding (`using {f as +} for T`, Solidity 0.8.19+). When a unique
/// binding matches the operand's UDT target type, the operator dispatches
/// to the bound function (`a + b` → `add(a, b)`); otherwise the raw
/// operator lowering runs.
fn lower_binary_expr_with_udo(
    left: &Expression,
    right: &Expression,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
    operator: BinaryOperator,
) -> bool {
    if try_lower_user_defined_operator(left, right, ctx, instructions, operator).unwrap_or(false) {
        return true;
    }
    if let Some(value) = fold_literal_arithmetic(left, right, operator) {
        instructions.push(Instruction::PushLiteral(LiteralValue::Integer(value)));
        return true;
    }
    lower_binary_expr(left, right, ctx, instructions, operator)
}

/// Fold untyped integer arithmetic before the runtime uint256 limb
/// routines are selected. Preserve diagnostics and typed overflow checks
/// for denominations, explicit casts, and non-representable intermediates.
fn fold_literal_arithmetic(
    left: &Expression,
    right: &Expression,
    operator: BinaryOperator,
) -> Option<BigInt> {
    fn operand(expr: &Expression) -> Option<BigInt> {
        match expr {
            Expression::NumberLiteral(_, _, _, None) | Expression::HexNumberLiteral(_, _, None) => {
                let LiteralValue::Integer(n) = literal_from_expression(expr)? else {
                    return None;
                };
                (n.bits() <= 256).then_some(n)
            }
            _ => None,
        }
    }

    let result = match operator {
        BinaryOperator::Add => operand(left)? + operand(right)?,
        BinaryOperator::Sub => operand(left)? - operand(right)?,
        BinaryOperator::Mul => operand(left)? * operand(right)?,
        _ => return None,
    };
    (result >= BigInt::zero() && result.bits() <= 256).then_some(result)
}

pub(crate) fn try_lower_expression_binary_ops(
    expr: &Expression,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> Option<bool> {
    match expr {
        Expression::Add(_, left, right) => Some(lower_binary_expr_with_udo(
            left,
            right,
            ctx,
            instructions,
            BinaryOperator::Add,
        )),
        Expression::Subtract(_, left, right) => {
            // `0 - x` is exactly `-x`, including two's-complement overflow: for
            // `x == type(intN).min` both wrap to `intN.min`. In an unchecked
            // block the plain subtraction path produces the out-of-range
            // `+2^(N-1)` (and would fault NeoVM for int256), so reroute a
            // zero-minus-signed to the unary negate wrap that handles every
            // width correctly (bug-hunt #2). Only signed operands reroute;
            // unsigned `0 - x` stays on the underflow-checking sub path.
            if ctx.in_unchecked_block()
                && is_zero_literal(left)
                && matches!(
                    infer_type_from_expression(right, ctx),
                    Some(ValueType::Integer { signed: true, .. })
                )
            {
                return Some(lower_negate_expression(right, ctx, instructions));
            }
            Some(lower_binary_expr_with_udo(
                left,
                right,
                ctx,
                instructions,
                BinaryOperator::Sub,
            ))
        }
        Expression::Multiply(_, left, right) => Some(lower_binary_expr_with_udo(
            left,
            right,
            ctx,
            instructions,
            BinaryOperator::Mul,
        )),
        Expression::Divide(_, left, right) => Some(lower_binary_expr_with_udo(
            left,
            right,
            ctx,
            instructions,
            BinaryOperator::Div,
        )),
        Expression::Modulo(_, left, right) => Some(lower_binary_expr_with_udo(
            left,
            right,
            ctx,
            instructions,
            BinaryOperator::Mod,
        )),
        Expression::ShiftLeft(_, left, right) => Some(lower_binary_expr_with_udo(
            left,
            right,
            ctx,
            instructions,
            BinaryOperator::Shl,
        )),
        Expression::ShiftRight(_, left, right) => Some(lower_binary_expr_with_udo(
            left,
            right,
            ctx,
            instructions,
            BinaryOperator::Shr,
        )),
        Expression::BitwiseAnd(_, left, right) => Some(lower_binary_expr_with_udo(
            left,
            right,
            ctx,
            instructions,
            BinaryOperator::BitAnd,
        )),
        Expression::BitwiseOr(_, left, right) => Some(lower_binary_expr_with_udo(
            left,
            right,
            ctx,
            instructions,
            BinaryOperator::BitOr,
        )),
        Expression::BitwiseXor(_, left, right) => Some(lower_binary_expr_with_udo(
            left,
            right,
            ctx,
            instructions,
            BinaryOperator::BitXor,
        )),
        _ => None,
    }
}
