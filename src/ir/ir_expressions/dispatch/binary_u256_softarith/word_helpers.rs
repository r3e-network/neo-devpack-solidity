use super::*;

/// Compute (a*b) % m without a 33-byte signed NeoVM intermediate.
/// Positive moduli can use MODMUL directly after normalizing the operands.
/// When bit 255 of m is set, use long division in radix B = 2^85. Then
/// B^3 <= m < 2*B^3, so a quotient estimate needs at most one correction.
pub(crate) fn mulmod_helper() -> Function {
    use BinaryOperator::{Add, BitAnd, BitXor, Div, Lt, Mul, Shl, Shr, Sub};
    use Instruction::{
        BinaryOp as op, Dup, Jump, JumpIf, Label, LoadLocal as load, LoadParameter as arg,
        PushLiteral, Return, StoreLocal as save,
    };
    let int = |n: i32| PushLiteral(LiteralValue::int(n));
    let mask = |bits: usize| PushLiteral(LiteralValue::Integer((BigInt::one() << bits) - 1));
    let mut instructions = Vec::new();
    let ins = &mut instructions;

    // For positive m, normalize negative-looking uint256 words before
    // using signed MODMUL. x = 2 * (x >>u 1) + (x & 1). Reducing the
    // doubling inside MODMUL means the increment can never exceed m.
    let wide = 7;
    ins.extend([
        arg(2),
        int(0),
        op(BinaryOperator::Gt),
        JumpIf { target: wide },
    ]);
    for i in 0..2 {
        let positive = 8 + i;
        ins.extend([
            arg(i),
            Dup,
            int(0),
            op(Lt),
            JumpIf { target: positive },
            int(1),
            op(Shr),
            mask(255),
            op(BitAnd),
            int(2),
            arg(2),
            Instruction::NativeModMul,
            arg(i),
            int(1),
            op(BitAnd),
            op(Add),
            arg(2),
            op(BinaryOperator::Mod),
            Label(positive),
        ]);
    }
    ins.extend([
        arg(2),
        Instruction::NativeModMul,
        Return,
        Label(wide),
        arg(2),
        JumpIf { target: 1 },
    ]);

    // Split each operand into two 85-bit limbs and one 86-bit limb.
    // Every convolution column, including its carry, fits in 174 bits.
    let a = [0, 1, 2];
    let b = [3, 4, 5];
    let digits = [6, 7, 8, 9];
    let (low, high, mlow, mhigh, top, q, diff, count) = (10, 11, 12, 13, 14, 15, 16, 17);
    for (i, limbs) in [a, b].iter().enumerate() {
        for (j, slot) in limbs.iter().enumerate() {
            ins.push(arg(i));
            if j > 0 {
                ins.extend([int(85 * j as i32), op(Shr)]);
            }
            ins.extend([mask(if j == 2 { 86 } else { 85 }), op(BitAnd), save(*slot)]);
        }
    }
    ins.push(int(0));
    for (k, digit) in digits.iter().enumerate() {
        for (i, left) in a.iter().enumerate().take(k + 1) {
            if let Some(right) = b.get(k - i) {
                ins.extend([load(*left), load(*right), op(Mul), op(Add)]);
            }
        }
        ins.extend([Dup, mask(85), op(BitAnd), save(*digit), int(85), op(Shr)]);
    }
    // P >> 340 is below 2^172, hence already a valid remainder.
    ins.extend([
        load(a[2]),
        load(b[2]),
        op(Mul),
        op(Add),
        Dup,
        mask(170),
        op(BitAnd),
        save(low),
        int(170),
        op(Shr),
        save(high),
        arg(2),
        mask(170),
        op(BitAnd),
        save(mlow),
        arg(2),
        int(170),
        op(Shr),
        mask(86),
        op(BitAnd),
        save(mhigh),
        int(4),
        save(count),
        Label(2),
    ]);

    // Append one digit to R < m. Divide the upper part of T = R*B + d
    // by the upper part of m, ignoring the low 170 bits of each. Since
    // mhigh >= B, q <= B and q*mlow < B^3 fits a signed NeoVM integer.
    // The estimate never undershoots and T - q*m > -B^3 >= -m.
    ins.extend([
        load(high),
        int(85),
        op(Shl),
        load(low),
        int(85),
        op(Shr),
        op(Add),
        save(top),
        load(top),
        load(mhigh),
        op(Div),
        save(q),
        load(low),
        mask(85),
        op(BitAnd),
        int(85),
        op(Shl),
        load(digits[3]),
        op(Add),
        load(q),
        load(mlow),
        op(Mul),
        op(Sub),
        save(diff),
        load(diff),
        mask(170),
        op(BitAnd),
        save(low),
        load(top),
        load(q),
        load(mhigh),
        op(Mul),
        op(Sub),
        load(diff),
        int(170),
        op(Shr),
        op(Add),
        save(high),
        load(high),
        int(0),
        op(Lt),
        JumpIf { target: 3 },
        load(low),
        load(mlow),
        op(Add),
        save(diff),
        load(diff),
        mask(170),
        op(BitAnd),
        save(low),
        load(high),
        load(mhigh),
        op(Add),
        load(diff),
        int(170),
        op(Shr),
        op(Add),
        save(high),
        Label(3),
        load(count),
        int(1),
        op(Sub),
        Dup,
        save(count),
        JumpIf { target: 4 },
    ]);
    for i in (1..digits.len()).rev() {
        ins.extend([load(digits[i - 1]), save(digits[i])]);
    }
    // Sign-extend the high limb before shifting to avoid a 257-bit value.
    let bias = PushLiteral(LiteralValue::Integer(BigInt::one() << 85usize));
    ins.extend([
        Jump { target: 2 },
        Label(4),
        load(high),
        bias.clone(),
        op(BitXor),
        bias,
        op(Sub),
        int(170),
        op(Shl),
        load(low),
        op(Add),
        Return,
        Label(1),
        int(0),
        Return,
    ]);
    let word = ValueType::Integer {
        signed: false,
        bits: 256,
    };
    Function {
        name: MULMOD_HELPER.to_owned(),
        kind: FunctionKind::Regular,
        parameters: vec![word.clone(); 3],
        returns: vec![word],
        basic_blocks: vec![BasicBlock { instructions }],
        local_count: 18,
    }
}

// '#' cannot appear in a Solidity function name.
pub(crate) const MULMOD_HELPER: &str = "#mulmod";

pub(crate) const YUL_ARITHMETIC: [(&str, BinaryOperator); 3] = [
    ("#yul_add", BinaryOperator::Add),
    ("#yul_sub", BinaryOperator::Sub),
    ("#yul_mul", BinaryOperator::Mul),
];

/// Share wrapping word arithmetic across Yul call sites. A native ADD on
/// two large positive operands can fault before a following mask executes.
pub(crate) fn yul_arithmetic_helper(name: &str, op: BinaryOperator) -> Function {
    // Memory cursors and lengths are typically small positive integers.
    // A single OR tests the upper bits of both operands. With at most
    // 127 bits each the product fits a signed word. For sums and
    // differences the corresponding bound is 254 bits. Negative-looking
    // words always take the wrapping path (arithmetic SHR keeps the sign).
    use Instruction::{BinaryOp, LoadParameter, Return};
    let limit = if op == BinaryOperator::Mul {
        127u32
    } else {
        254
    };
    let mut instructions = vec![
        LoadParameter(0),
        LoadParameter(1),
        BinaryOp(BinaryOperator::BitOr),
        Instruction::PushLiteral(LiteralValue::Integer(limit.into())),
        BinaryOp(BinaryOperator::Shr),
        Instruction::JumpIf { target: 0 },
        Instruction::Label(1),
        LoadParameter(0),
        LoadParameter(1),
    ];
    let slots = if op == BinaryOperator::Mul {
        let s = std::array::from_fn::<_, 15, _>(|i| i);
        mul_columns(&s, &mut instructions);
        emit_u256_mul_build_result_ir(&mut instructions, &s);
        15
    } else {
        emit_u256_limb_op(op, &[0, 1, 2], &mut instructions);
        3
    };
    instructions.extend([Return, Instruction::Label(0)]);
    if op == BinaryOperator::Sub {
        // A narrow negative runtime Integer serializes as eight bytes.
        // Wrapping subtraction must instead return the full 256-bit word.
        instructions.extend([
            LoadParameter(0),
            LoadParameter(1),
            BinaryOp(BinaryOperator::Ge),
            Instruction::JumpIf { target: 1 },
        ]);
    }
    instructions.extend([LoadParameter(0), LoadParameter(1), BinaryOp(op), Return]);
    let word = ValueType::Integer {
        signed: false,
        bits: 256,
    };
    Function {
        name: name.to_owned(),
        kind: FunctionKind::Regular,
        parameters: vec![word.clone(); 2],
        returns: vec![word],
        basic_blocks: vec![BasicBlock { instructions }],
        local_count: slots,
    }
}
