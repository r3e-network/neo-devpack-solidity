//! Radix 2^86 Montgomery multiplication for the field prime and group order.
//! A word crosses CALL boundaries as (low 172 bits, high 84 bits). All
//! intermediate columns fit comfortably in a signed NeoVM integer.
use super::*;

fn reduce(code: &mut Vec<Instruction>, m: &BigInt, lo: usize, hi: usize) {
    let ml = m & mask(LOW);
    let mh = m >> LOW;
    // At most one subtraction since the input is below 2m. Arithmetic
    // right shift of a negative difference produces the borrow (-1).
    code.extend([
        load(hi),
        int(mh.clone()),
        op(Gt),
        load(hi),
        int(mh.clone()),
        op(Eq),
        load(lo),
        int(ml.clone()),
        op(Ge),
        op(BitAnd),
        op(BitOr),
        JumpIf { target: 0 },
        load(lo),
        int(ml.clone()),
        op(Sub),
        save(lo),
        load(hi),
        int(mh.clone()),
        op(Sub),
        load(lo),
        int(LOW),
        op(Shr),
        op(Add),
        save(hi),
        load(lo),
        int(mask(LOW)),
        op(BitAnd),
        save(lo),
        Label(0),
        load(lo),
        load(hi),
        Return,
    ]);
}

pub(super) fn sum(p: &BigInt, subtract: bool) -> Function {
    let bin = if subtract { Sub } else { Add };
    let mut code = vec![
        arg(0),
        arg(2),
        op(bin),
        save(0),
        arg(1),
        arg(3),
        op(bin),
        load(0),
        int(LOW),
        op(Shr),
        op(Add),
        save(1),
        load(0),
        int(mask(LOW)),
        op(BitAnd),
        save(0),
    ];
    if subtract {
        code.extend([
            load(1),
            int(0),
            op(Lt),
            JumpIf { target: 0 },
            load(0),
            int(p & mask(LOW)),
            op(Add),
            save(0),
            load(1),
            int(p >> LOW),
            op(Add),
            load(0),
            int(LOW),
            op(Shr),
            op(Add),
            save(1),
            load(0),
            int(mask(LOW)),
            op(BitAnd),
            save(0),
            Label(0),
            load(0),
            load(1),
            Return,
        ]);
    } else {
        reduce(&mut code, p, 0, 1);
    }
    helper(if subtract { SUB } else { ADD }, 4, 2, 2, code)
}

pub(super) fn product(name: &str, m: &BigInt) -> Function {
    let digit = mask(BITS);
    let m0 = m & &digit;
    let m1 = (m >> BITS) & &digit;
    let m2 = m >> LOW;
    // -1/m0 mod 2^86, using Euler's theorem for odd m0.
    let inv = (-m0.modpow(&mask(BITS - 1), &(BigInt::one() << BITS))) & &digit;
    let mut code = vec![
        int(0),
        save(0),
        int(0),
        save(1),
        arg(2),
        int(digit.clone()),
        op(BitAnd),
        save(2),
        arg(2),
        int(BITS),
        op(Shr),
        save(3),
    ];
    // Keep t = t0 + radix*t1 unnormalised. Each round cancels the
    // lowest digit of t + a_i*b by adding u*m before dividing by radix.
    for i in 0..3 {
        match i {
            0 => code.extend([arg(0), int(digit.clone()), op(BitAnd)]),
            1 => code.extend([arg(0), int(BITS), op(Shr)]),
            _ => code.push(arg(1)),
        }
        code.extend([
            save(4),
            load(0),
            load(4),
            load(2),
            op(Mul),
            op(Add),
            save(0),
            load(0),
            int(digit.clone()),
            op(BitAnd),
        ]);
        if m0 == digit {
            // For P, m0 = radix - 1, so u is just the low digit.
            code.extend([
                save(5),
                load(0),
                int(BITS),
                op(Shr),
                load(5),
                int(&m1 + 1u8),
                op(Mul),
                op(Add),
            ]);
        } else {
            code.extend([
                int(inv.clone()),
                op(Mul),
                int(digit.clone()),
                op(BitAnd),
                save(5),
                load(0),
                load(5),
                int(m0.clone()),
                op(Mul),
                op(Add),
                int(BITS),
                op(Shr),
                load(5),
                int(m1.clone()),
                op(Mul),
                op(Add),
            ]);
        }
        code.extend([
            load(1),
            op(Add),
            load(4),
            load(3),
            op(Mul),
            op(Add),
            save(0),
            load(4),
            arg(3),
            op(Mul),
            load(5),
            int(m2.clone()),
            op(Mul),
            op(Add),
            save(1),
        ]);
    }
    code.extend([
        load(1),
        load(0),
        int(BITS),
        op(Shr),
        op(Add),
        save(1),
        load(0),
        int(digit.clone()),
        op(BitAnd),
        load(1),
        int(digit.clone()),
        op(BitAnd),
        int(BITS),
        op(Shl),
        op(BitOr),
        save(0),
        load(1),
        int(BITS),
        op(Shr),
        save(1),
    ]);
    reduce(&mut code, m, 0, 1);
    helper(name, 4, 6, 2, code)
}
