//! EIP-198 in private NeoVM functions. Inputs and results are unsigned
//! big-endian byte strings. No contract storage or native method is required.
use super::*;
use BinaryOperator::{Add, BitAnd, Div, Eq, Ge, Gt, Le, Lt, Mul, Shl, Shr, Sub};
use Instruction::{
    ArrayGet, ArraySet, BinaryOp as op, GetSize, Jump, JumpIf, Label, LoadLocal as load,
    LoadParameter as arg, MemCpy, NativeModPow, NewBuffer, PushLiteral, Return, StoreLocal as save,
    Substr,
};

mod limbs;

pub(crate) const WORD_MODEXP: &str = "#word_modexp";
pub(crate) const MODEXP: &str = "#modexp";
const SPLIT: &str = "#modexp_split";
const REDUCE: &str = "#modexp_reduce";
const PRODUCT: &str = "#modexp_product";
const WIDE: &str = "#modexp_wide";
const MAX_BYTES: usize = 1024;
const LIMB_BYTES: usize = 15;
const BITS: usize = LIMB_BYTES * 8;

pub(crate) fn modexp_helpers() -> [Function; 5] {
    [
        frame(),
        limbs::split(),
        limbs::reduce(),
        limbs::product(),
        wide(),
    ]
}

fn int(value: usize) -> Instruction {
    PushLiteral(LiteralValue::int(value))
}

fn array() -> Instruction {
    Instruction::NewArray {
        element_type: ValueType::Any,
    }
}

fn call(name: &str, arg_count: usize) -> Instruction {
    Instruction::CallFunction {
        name: name.to_owned(),
        arg_count,
    }
}

fn helper(name: &str, args: usize, locals: u16, instructions: Vec<Instruction>) -> Function {
    Function {
        name: name.to_owned(),
        kind: FunctionKind::Regular,
        parameters: vec![ValueType::Any; args],
        returns: vec![ValueType::Any],
        basic_blocks: vec![BasicBlock { instructions }],
        local_count: locals,
    }
}

// Copy min(input.size, size) bytes. EVM reads beyond the payload yield zero.
fn pad(code: &mut Vec<Instruction>, size: usize, dst: usize, label: usize) {
    code.extend([
        load(size),
        NewBuffer,
        save(dst),
        load(dst),
        int(0),
        arg(0),
        int(0),
    ]);
    code.extend([
        arg(0),
        GetSize,
        load(size),
        op(Lt),
        JumpIf { target: label },
    ]);
    code.extend([
        arg(0),
        GetSize,
        Jump { target: label + 1 },
        Label(label),
        load(size),
    ]);
    code.extend([Label(label + 1), MemCpy]);
}

/// EIP-198 on three unsigned words. NeoVM MODPOW needs nonnegative
/// arguments. For high-bit words use a logical shift and full-width MULMOD.
pub(crate) fn word_modexp_helper() -> Function {
    let (base, exponent, result) = (0, 1, 2);
    let (zero, wide, start, shift, done) = (1, 2, 3, 4, 5);
    let mut code = vec![arg(2), JumpIf { target: zero }];
    for n in 0..3 {
        code.extend([arg(n), int(0), op(Ge), JumpIf { target: wide }]);
    }
    code.extend([
        arg(0),
        arg(1),
        arg(2),
        NativeModPow,
        Return,
        Label(zero),
        int(0),
        Return,
        Label(wide),
        arg(0),
        save(base),
        arg(1),
        save(exponent),
        int(1),
        arg(2),
        op(BinaryOperator::Ne),
        Instruction::Convert {
            target: ConvertTarget::Integer,
        },
        save(result),
        Label(start),
        load(exponent),
        JumpIf { target: done },
        load(exponent),
        int(1),
        op(BitAnd),
        JumpIf { target: shift },
        load(result),
        load(base),
        arg(2),
        call(MULMOD_HELPER, 3),
        save(result),
        Label(shift),
        load(exponent),
        int(1),
        op(Shr),
        PushLiteral(LiteralValue::Integer((BigInt::one() << 255usize) - 1)),
        op(BitAnd),
        save(exponent),
        load(exponent),
        JumpIf { target: done },
        load(base),
        load(base),
        arg(2),
        call(MULMOD_HELPER, 3),
        save(base),
        Jump { target: start },
        Label(done),
        load(result),
        Return,
    ]);
    helper(WORD_MODEXP, 3, 3, code)
}

/// Returns [success, bytes] for a raw address(5).staticcall. Check all 32
/// bytes of each size before allocating any variable-length buffers.
fn frame() -> Function {
    let (input, size, bl, el, ml, table, output, cursor, i, value, base, exp, modulus) =
        (0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12);
    let (invalid, finish, large) = (1, 2, 3);
    let mut code = vec![int(2), array(), save(table), int(96), save(size)];
    pad(&mut code, size, input, 4);
    for (offset, dst) in [(0, bl), (32, el), (64, ml)] {
        code.extend([load(input), int(offset), int(30), Substr]);
        code.extend([
            Instruction::Convert {
                target: ConvertTarget::Integer,
            },
            Instruction::LogicalNot,
            JumpIf { target: invalid },
        ]);
        code.extend([load(input), int(offset + 30), ArrayGet, int(8), op(Shl)]);
        code.extend([load(input), int(offset + 31), ArrayGet, op(Add), save(dst)]);
        code.extend([
            load(dst),
            int(MAX_BYTES),
            op(Le),
            JumpIf { target: invalid },
        ]);
        code.extend([load(size), load(dst), op(Add), save(size)]);
    }
    code.extend([
        load(ml),
        NewBuffer,
        save(output),
        load(ml),
        JumpIf { target: finish },
    ]);
    pad(&mut code, size, input, 6);
    code.extend([int(96), save(cursor)]);
    // Strip leading zeros to select the word path without changing output size.
    for (j, (len, dst)) in [(bl, base), (el, exp), (ml, modulus)]
        .into_iter()
        .enumerate()
    {
        let start = 10 + j * 2;
        code.extend([Label(start), load(len), JumpIf { target: start + 1 }]);
        code.extend([
            load(input),
            load(cursor),
            ArrayGet,
            int(0),
            op(Eq),
            JumpIf { target: start + 1 },
        ]);
        code.extend([load(cursor), int(1), op(Add), save(cursor)]);
        code.extend([
            load(len),
            int(1),
            op(Sub),
            save(len),
            Jump { target: start },
        ]);
        code.extend([
            Label(start + 1),
            load(input),
            load(cursor),
            load(len),
            Substr,
            save(dst),
        ]);
        code.extend([load(cursor), load(len), op(Add), save(cursor)]);
    }
    code.extend([load(ml), JumpIf { target: finish }]);
    for len in [bl, el, ml] {
        code.extend([load(len), int(32), op(Le), JumpIf { target: large }]);
    }
    for (j, dst) in [base, exp, modulus].into_iter().enumerate() {
        let start = 40 + 2 * j;
        let unsigned = 20 + j;
        // Sign-extend the leading byte only for a full 256-bit word.
        // All shifts then fit NeoVM's signed integer range.
        code.extend([
            int(0),
            save(value),
            load(dst),
            GetSize,
            int(32),
            op(Eq),
            JumpIf { target: unsigned },
            load(dst),
            int(0),
            ArrayGet,
            int(128),
            op(Ge),
            JumpIf { target: unsigned },
            int(0),
            int(1),
            op(Sub),
            save(value),
            Label(unsigned),
            int(0),
            save(i),
            Label(start),
        ]);
        code.extend([
            load(i),
            load(dst),
            GetSize,
            op(Lt),
            JumpIf { target: start + 1 },
        ]);
        code.extend([
            load(value),
            int(8),
            op(Shl),
            load(dst),
            load(i),
            ArrayGet,
            op(Add),
            save(value),
        ]);
        code.extend([
            load(i),
            int(1),
            op(Add),
            save(i),
            Jump { target: start },
            Label(start + 1),
            load(value),
        ]);
    }
    code.extend([
        call(WORD_MODEXP, 3),
        save(value),
        load(output),
        GetSize,
        save(i),
    ]);
    code.extend([Label(50), load(value), JumpIf { target: finish }]);
    code.extend([load(i), int(1), op(Sub), save(i)]);
    code.extend([
        load(output),
        load(i),
        load(value),
        int(255),
        op(BitAnd),
        ArraySet,
    ]);
    code.extend([
        load(value),
        int(8),
        op(Shr),
        // Logical shift, including when the output buffer has leading padding.
        PushLiteral(LiteralValue::Integer((BigInt::one() << 248usize) - 1)),
        op(BitAnd),
        save(value),
        Jump { target: 50 },
    ]);
    code.extend([
        Label(large),
        load(base),
        load(exp),
        load(modulus),
        load(output),
        call(WIDE, 4),
        save(output),
    ]);
    code.extend([
        Label(finish),
        load(table),
        int(0),
        PushLiteral(LiteralValue::Boolean(true)),
        ArraySet,
    ]);
    code.extend([
        load(table),
        int(1),
        load(output),
        ArraySet,
        load(table),
        Return,
    ]);
    code.extend([
        Label(invalid),
        load(table),
        int(0),
        PushLiteral(LiteralValue::Boolean(false)),
        ArraySet,
    ]);
    code.extend([
        load(table),
        int(1),
        int(0),
        NewBuffer,
        ArraySet,
        load(table),
        Return,
    ]);
    helper(MODEXP, 1, 13, code)
}

/// Exponent bits are consumed most significant first. Skip the leading
/// square of one, then keep the accumulator reduced after each operation.
fn wide() -> Function {
    let (m, b, acc, pos, bit, byte, index, value) = (0, 1, 2, 3, 4, 5, 6, 7);
    let (loop_byte, loop_bit, skip, next, pack, done) = (1, 2, 3, 4, 5, 6);
    let mut code = vec![arg(2), call(SPLIT, 1), save(m)];
    // The modulus passed here is nonzero with no leading zero bytes.
    code.extend([arg(2), GetSize, int(1), op(Eq), JumpIf { target: 7 }]);
    code.extend([
        arg(2),
        int(0),
        ArrayGet,
        int(1),
        op(Eq),
        JumpIf { target: 7 },
        Jump { target: done },
    ]);
    code.extend([
        Label(7),
        arg(0),
        call(SPLIT, 1),
        load(m),
        call(REDUCE, 2),
        save(b),
    ]);
    code.extend([int(0), save(pos), arg(1), GetSize, JumpIf { target: 8 }]);
    code.extend([
        load(b),
        save(acc),
        int(128),
        save(bit),
        arg(1),
        int(0),
        ArrayGet,
        save(byte),
    ]);
    code.extend([
        Label(9),
        load(byte),
        load(bit),
        op(Lt),
        JumpIf { target: skip },
    ]);
    code.extend([load(bit), int(1), op(Shr), save(bit), Jump { target: 9 }]);
    code.extend([
        Label(loop_byte),
        arg(1),
        load(pos),
        ArrayGet,
        save(byte),
        int(128),
        save(bit),
    ]);
    code.extend([
        Label(loop_bit),
        load(acc),
        load(acc),
        load(m),
        call(PRODUCT, 3),
        save(acc),
    ]);
    code.extend([load(byte), load(bit), op(BitAnd), JumpIf { target: skip }]);
    code.extend([load(acc), load(b), load(m), call(PRODUCT, 3), save(acc)]);
    code.extend([
        Label(skip),
        load(bit),
        int(1),
        op(Shr),
        save(bit),
        load(bit),
        JumpIf { target: next },
    ]);
    code.extend([
        Jump { target: loop_bit },
        Label(next),
        load(pos),
        int(1),
        op(Add),
        save(pos),
    ]);
    code.extend([
        load(pos),
        arg(1),
        GetSize,
        op(Lt),
        JumpIf { target: pack },
        Jump { target: loop_byte },
    ]);
    // Empty exponent, including 0^0, returns one when the modulus exceeds one.
    code.extend([
        Label(8),
        arg(3),
        arg(3),
        GetSize,
        int(1),
        op(Sub),
        int(1),
        ArraySet,
        Jump { target: done },
    ]);
    code.extend([Label(pack), int(0), save(index), arg(3), GetSize, save(pos)]);
    code.extend([
        Label(10),
        load(index),
        load(acc),
        GetSize,
        op(Lt),
        JumpIf { target: done },
    ]);
    code.extend([
        load(acc),
        load(index),
        ArrayGet,
        save(value),
        int(LIMB_BYTES),
        save(byte),
    ]);
    code.extend([
        Label(11),
        load(pos),
        JumpIf { target: done },
        load(pos),
        int(1),
        op(Sub),
        save(pos),
    ]);
    code.extend([
        arg(3),
        load(pos),
        load(value),
        int(255),
        op(BitAnd),
        ArraySet,
    ]);
    code.extend([
        load(value),
        int(8),
        op(Shr),
        save(value),
        load(byte),
        int(1),
        op(Sub),
        save(byte),
    ]);
    code.extend([
        load(byte),
        JumpIf { target: 12 },
        Jump { target: 11 },
        Label(12),
    ]);
    code.extend([
        load(index),
        int(1),
        op(Add),
        save(index),
        Jump { target: 10 },
    ]);
    code.extend([Label(done), arg(3), Return]);
    helper(WIDE, 4, 8, code)
}
