//! Little-endian base 2^120 digits. Products fit in 240 bits. Division
//! keeps only the leading 16 bytes of the divisor and 31 of the dividend.
use super::*;

fn mask() -> Instruction {
    PushLiteral(LiteralValue::int((BigInt::one() << BITS) - BigInt::one()))
}

/// Read a big-endian byte string into least significant limb first order.
pub(super) fn split() -> Function {
    let (out, pos, limb, shift, index) = (0, 1, 2, 3, 4);
    let mut code = vec![arg(0), GetSize, save(pos)];
    code.extend([
        load(pos),
        int(LIMB_BYTES - 1),
        op(Add),
        int(LIMB_BYTES),
        op(Div),
        array(),
        save(out),
    ]);
    code.extend([
        int(0),
        save(index),
        Label(1),
        load(pos),
        JumpIf { target: 4 },
    ]);
    code.extend([int(0), save(limb), int(0), save(shift)]);
    code.extend([Label(2), load(pos), int(1), op(Sub), save(pos)]);
    code.extend([
        load(limb),
        arg(0),
        load(pos),
        ArrayGet,
        load(shift),
        op(Shl),
        op(Add),
        save(limb),
    ]);
    code.extend([
        load(shift),
        int(8),
        op(Add),
        save(shift),
        load(pos),
        JumpIf { target: 3 },
    ]);
    code.extend([
        load(shift),
        int(BITS),
        op(Lt),
        JumpIf { target: 3 },
        Jump { target: 2 },
    ]);
    code.extend([Label(3), load(out), load(index), load(limb), ArraySet]);
    code.extend([
        load(index),
        int(1),
        op(Add),
        save(index),
        Jump { target: 1 },
    ]);
    code.extend([Label(4), load(out), Return]);
    helper(SPLIT, 1, 5, code)
}

/// Sum product columns on the evaluation stack, then pack once. This
/// replaces n^2 expensive SETITEM operations. At the EIP-7823 limit
/// n <= 69, so a column plus carry occupies at most 247 bits.
pub(super) fn product() -> Function {
    use Instruction::{Dup, Pack, ReverseItems};
    let (k, j, n, end, total, width) = (0, 1, 2, 3, 4, 5);
    let (column, upper, inner, next, done) = (1, 2, 3, 4, 5);
    let mut code = vec![
        arg(2),
        GetSize,
        save(n),
        load(n),
        int(2),
        op(Mul),
        save(width),
    ];
    code.extend([int(0), save(k), int(0), save(total), Label(column)]);
    // max(0,k+1-n) <= j < min(n,k+1)
    code.extend([load(k), load(n), op(Lt), JumpIf { target: upper }]);
    code.extend([
        int(0),
        save(j),
        load(k),
        int(1),
        op(Add),
        save(end),
        Jump { target: inner },
    ]);
    code.extend([
        Label(upper),
        load(k),
        int(1),
        op(Add),
        load(n),
        op(Sub),
        save(j),
        load(n),
        save(end),
    ]);
    code.extend([
        Label(inner),
        load(j),
        load(end),
        op(Lt),
        JumpIf { target: next },
    ]);
    code.extend([
        arg(0),
        load(j),
        ArrayGet,
        arg(1),
        load(k),
        load(j),
        op(Sub),
        ArrayGet,
        op(Mul),
    ]);
    code.extend([
        load(total),
        op(Add),
        save(total),
        load(j),
        int(1),
        op(Add),
        save(j),
        Jump { target: inner },
    ]);
    code.extend([Label(next), load(total), mask(), op(BitAnd)]);
    code.extend([load(total), int(BITS), op(Shr), save(total)]);
    code.extend([
        load(k),
        int(1),
        op(Add),
        save(k),
        load(k),
        load(width),
        op(Lt),
        JumpIf { target: done },
        Jump { target: column },
    ]);
    code.extend([
        Label(done),
        load(width),
        Pack,
        Dup,
        ReverseItems,
        arg(2),
        call(REDUCE, 2),
        Return,
    ]);
    helper(PRODUCT, 3, 6, code)
}

/// Long division of x by nonzero m. Read x most significant digit first.
/// The rolling remainder is big-endian so PACK can collect a row of digits
/// directly from the stack after a least-significant-first subtraction.
///
/// Let B = 2^120. Before each step the partial dividend is below B*m.
/// Shift both numbers right by the same whole number of bytes to keep
/// a divisor D with B <= D < 256*B. The shifted dividend fits in 248
/// bits. Since D >= B, dropping the low bytes overestimates the real
/// quotient by less than one before rounding down. The estimate is
/// therefore exact or one too high, with at most one add-back needed.
/// For a single-limb modulus the quotient can be computed exactly.
pub(super) fn reduce() -> Function {
    use Instruction::{Dup, Pack, ReverseItems};
    let (r, j, n, q, carry, digit, i, divisor, high, low) = (0, 1, 2, 3, 4, 5, 6, 7, 8, 9);
    let shift = 10;
    let (step, estimate, divide, subtract, correct, done) = (1, 2, 3, 4, 5, 6);
    let mut code = vec![arg(1), GetSize, save(n), arg(0), GetSize, save(i)];
    code.extend([arg(1), load(n), int(1), op(Sub), ArrayGet, save(divisor)]);
    code.extend([
        int(0),
        save(shift),
        load(n),
        int(1),
        op(Gt),
        JumpIf { target: 7 },
    ]);
    // Find the first nonzero byte in the most significant limb.
    code.extend([
        load(divisor),
        save(digit),
        Label(17),
        load(digit),
        int(256),
        op(Ge),
        JumpIf { target: 18 },
    ]);
    code.extend([
        load(digit),
        int(8),
        op(Shr),
        save(digit),
        load(shift),
        int(8),
        op(Add),
        save(shift),
        Jump { target: 17 },
        Label(18),
    ]);
    code.extend([
        load(divisor),
        int(BITS),
        op(Shl),
        arg(1),
        load(n),
        int(2),
        op(Sub),
        ArrayGet,
        op(Add),
        load(shift),
        op(Shr),
        save(divisor),
    ]);
    // Initialize r with up to n-1 high digits, left padded with zeroes.
    code.extend([Label(7), load(i), load(n), op(Ge), JumpIf { target: 8 }]);
    code.extend([
        load(i),
        load(n),
        op(Sub),
        int(1),
        op(Add),
        save(i),
        Jump { target: 9 },
    ]);
    code.extend([Label(8), int(0), save(i), Label(9), int(0), save(j)]);
    code.extend([
        Label(10),
        load(i),
        load(j),
        op(Add),
        arg(0),
        GetSize,
        op(Lt),
        JumpIf { target: 11 },
    ]);
    code.extend([
        arg(0),
        load(i),
        load(j),
        op(Add),
        ArrayGet,
        Jump { target: 12 },
        Label(11),
        int(0),
        Label(12),
    ]);
    code.extend([
        load(j),
        int(1),
        op(Add),
        save(j),
        load(j),
        load(n),
        op(Lt),
        JumpIf { target: 13 },
        Jump { target: 10 },
    ]);
    code.extend([Label(13), load(n), Pack, save(r)]);
    // Append x[--i] to r and estimate the quotient of the n+1 digit value.
    code.extend([
        Label(step),
        load(i),
        JumpIf { target: done },
        load(i),
        int(1),
        op(Sub),
        save(i),
    ]);
    code.extend([
        arg(0),
        load(i),
        ArrayGet,
        save(low),
        load(r),
        int(0),
        ArrayGet,
        save(high),
    ]);
    code.extend([
        load(high),
        int(BITS),
        op(Shl),
        load(n),
        int(1),
        op(Gt),
        JumpIf { target: estimate },
    ]);
    // Combine the leading two digits, shift them into place, then
    // append the significant bits of the third. Never form 3 full limbs.
    code.extend([
        load(r),
        int(1),
        ArrayGet,
        op(Add),
        int(BITS),
        load(shift),
        op(Sub),
        op(Shl),
    ]);
    code.extend([load(n), int(2), op(Gt), JumpIf { target: estimate }]);
    code.extend([
        load(r),
        int(2),
        ArrayGet,
        Jump { target: divide },
        Label(estimate),
        load(low),
    ]);
    code.extend([
        Label(divide),
        load(shift),
        op(Shr),
        op(Add),
        load(divisor),
        op(Div),
        save(q),
    ]);
    // Subtract q*m. Arithmetic right shift propagates a negative borrow.
    code.extend([
        int(0),
        save(j),
        int(0),
        save(carry),
        load(low),
        Jump { target: 14 },
    ]);
    code.extend([
        Label(subtract),
        load(r),
        load(n),
        load(j),
        op(Sub),
        ArrayGet,
    ]);
    code.extend([
        Label(14),
        arg(1),
        load(j),
        ArrayGet,
        load(q),
        op(Mul),
        op(Sub),
        load(carry),
        op(Add),
        save(digit),
    ]);
    code.extend([
        load(digit),
        mask(),
        op(BitAnd),
        load(digit),
        int(BITS),
        op(Shr),
        save(carry),
    ]);
    code.extend([
        load(j),
        int(1),
        op(Add),
        save(j),
        load(j),
        load(n),
        op(Lt),
        JumpIf { target: 15 },
        Jump { target: subtract },
    ]);
    code.extend([Label(15), load(n), Pack, save(r)]);
    code.extend([
        load(high),
        load(carry),
        op(Add),
        int(0),
        op(Lt),
        JumpIf { target: step },
    ]);
    // An overestimate left the remainder negative. Add m once.
    code.extend([int(0), save(j), int(0), save(carry)]);
    code.extend([
        Label(correct),
        load(r),
        load(n),
        int(1),
        op(Sub),
        load(j),
        op(Sub),
        ArrayGet,
    ]);
    code.extend([
        arg(1),
        load(j),
        ArrayGet,
        op(Add),
        load(carry),
        op(Add),
        save(digit),
    ]);
    code.extend([
        load(digit),
        mask(),
        op(BitAnd),
        load(digit),
        int(BITS),
        op(Shr),
        save(carry),
    ]);
    code.extend([
        load(j),
        int(1),
        op(Add),
        save(j),
        load(j),
        load(n),
        op(Lt),
        JumpIf { target: 16 },
        Jump { target: correct },
    ]);
    code.extend([Label(16), load(n), Pack, save(r), Jump { target: step }]);
    code.extend([Label(done), load(r), Dup, ReverseItems, Return]);
    helper(REDUCE, 2, 11, code)
}
