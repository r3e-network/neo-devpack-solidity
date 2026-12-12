use super::*;

pub(crate) const ADDMOD_HELPER: &str = "#addmod";

/// Both front ends handle modulus zero before calling this function.
/// Share the full-width reduction once per NEF, including across libraries.
pub(crate) fn addmod_helper() -> Function {
    use BinaryOperator::{Add, BitAnd, BitOr, BitXor, Ge, Gt, Lt, Mod, Shl, Shr, Sub};
    use Instruction::{
        BinaryOp as op, Jump, JumpIf, Label, LoadLocal as load, LoadParameter as arg, NativeModMul,
        Return, StoreLocal as save,
    };
    let int = |n: u32| Instruction::PushLiteral(LiteralValue::int(n));
    let literal = |n: BigInt| Instruction::PushLiteral(LiteralValue::Integer(n));
    let mut instructions = vec![arg(2), int(0), op(Gt), JumpIf { target: 0 }];
    // For 0 < m < 2^255, x = 2*(x >>u 1) + (x & 1). The quotient fits
    // a signed word. MODMUL bounds the following increment by m.
    for i in 0..2 {
        instructions.extend([
            arg(i),
            int(1),
            op(Shr),
            literal((BigInt::one() << 255usize) - 1u8),
            op(BitAnd),
            int(2),
            arg(2),
            NativeModMul,
            arg(i),
            int(1),
            op(BitAnd),
            op(Add),
            arg(2),
            op(Mod),
            save(i),
        ]);
    }
    instructions.extend([
        // a + b >= m iff a >= m - b. Only add when it cannot overflow.
        arg(2),
        load(1),
        op(Sub),
        save(2),
        load(0),
        load(2),
        op(Ge),
        JumpIf { target: 1 },
        load(0),
        load(2),
        op(Sub),
        Return,
        Label(1),
        load(0),
        load(1),
        op(Add),
        Return,
        Label(0),
    ]);

    // For m >= 2^255, a+b < 4m. Split all three unsigned operands into
    // two 128-bit limbs. Keeping the carry in the high limb gives the
    // exact 257-bit sum and at most three subtractions.
    for i in 0..3 {
        instructions.extend([
            arg(i),
            literal(u256_mask128()),
            op(BitAnd),
            save(2 * i),
            arg(i),
            int(128),
            op(Shr),
            literal(u256_mask128()),
            op(BitAnd),
            save(2 * i + 1),
        ]);
    }
    instructions.extend([
        load(0),
        load(2),
        op(Add),
        save(0),
        load(1),
        load(3),
        op(Add),
        load(0),
        int(128),
        op(Shr),
        op(Add),
        save(1),
        load(0),
        literal(u256_mask128()),
        op(BitAnd),
        save(0),
        Label(2),
        // Compute a tentative difference, propagating the signed borrow.
        load(0),
        load(4),
        op(Sub),
        save(2),
        load(1),
        load(5),
        op(Sub),
        load(2),
        int(128),
        op(Shr),
        op(Add),
        save(3),
        load(3),
        int(0),
        op(Lt),
        JumpIf { target: 3 },
        load(1),
        literal(u256_bias127()),
        op(BitXor),
        literal(u256_bias127()),
        op(Sub),
        int(128),
        op(Shl),
        load(0),
        op(BitOr),
        Return,
        Label(3),
        load(2),
        literal(u256_mask128()),
        op(BitAnd),
        save(0),
        load(3),
        save(1),
        Jump { target: 2 },
    ]);
    let word = ValueType::Integer {
        signed: false,
        bits: 256,
    };
    Function {
        name: ADDMOD_HELPER.to_owned(),
        kind: FunctionKind::Regular,
        parameters: vec![word.clone(); 3],
        returns: vec![word],
        basic_blocks: vec![BasicBlock { instructions }],
        local_count: 6,
    }
}
