//! Private NeoVM routines for the P256VERIFY precompile (EIP-7951).
//! The first input is already a digest. CryptoLib.VerifyWithECDsa would
//! hash it again, so verification here works directly on the supplied word.
use super::*;
use BinaryOperator::{Add, BitAnd, BitOr, Eq, Ge, Gt, Lt, Mul, Shl, Shr, Sub};
use Instruction::{
    BinaryOp as op, Jump, JumpIf, Label, LoadLocal as load, LoadParameter as arg, PushLiteral,
    Return, StoreLocal as save, Substr,
};

mod field;
mod points;

pub(crate) const P256_VERIFY: &str = "#p256verify";
const MP: &str = "#p256_mp";
const MN: &str = "#p256_mn";
const ADD: &str = "#p256_add";
const SUB: &str = "#p256_sub";
const DOUBLE: &str = "#p256_double";
const MIXED: &str = "#p256_mixed";
const BITS: usize = 86;
const LOW: usize = BITS * 2;

fn hex(s: &str) -> BigInt {
    // Invariant: all callers pass fixed, valid hexadecimal curve parameters.
    BigInt::parse_bytes(s.as_bytes(), 16).expect("P-256 constant")
}

pub(crate) fn p256_helpers() -> [Function; 7] {
    let p = hex("FFFFFFFF00000001000000000000000000000000FFFFFFFFFFFFFFFFFFFFFFFF");
    let n = hex("FFFFFFFF00000000FFFFFFFFFFFFFFFFBCE6FAADA7179E84F3B9CAC2FC632551");
    [
        verify(&p, &n),
        field::product(MP, &p),
        field::product(MN, &n),
        field::sum(&p, false),
        field::sum(&p, true),
        points::double(),
        points::mixed(&p),
    ]
}

fn helper(
    name: &str,
    args: usize,
    locals: u16,
    results: usize,
    instructions: Vec<Instruction>,
) -> Function {
    Function {
        name: name.to_owned(),
        kind: FunctionKind::Regular,
        parameters: vec![ValueType::Any; args],
        returns: vec![ValueType::Any; results],
        basic_blocks: vec![BasicBlock { instructions }],
        local_count: locals,
    }
}

fn int(value: impl Into<BigInt>) -> Instruction {
    PushLiteral(LiteralValue::int(value))
}
fn mask(bits: usize) -> BigInt {
    (BigInt::one() << bits) - 1u8
}
fn mont(value: impl Into<BigInt>, m: &BigInt) -> BigInt {
    (value.into() << (BITS * 3)) % m
}
fn call(name: &str, arg_count: usize) -> Instruction {
    Instruction::CallFunction {
        name: name.into(),
        arg_count,
    }
}

// Private CALL_L routines use the shared evaluation stack for multiple
// results. Every word is pushed low first and consumed in reverse order.
#[derive(Clone, Copy)]
struct Word(usize);

#[derive(Default)]
struct Code {
    ins: Vec<Instruction>,
    next: usize,
}

impl Code {
    fn finish(self, name: &str, args: usize, results: usize) -> Function {
        helper(name, args, self.next as u16, results, self.ins)
    }
    fn slot(&mut self) -> usize {
        let slot = self.next;
        self.next += 1;
        slot
    }
    fn word(&mut self) -> Word {
        let w = Word(self.slot());
        self.next += 1;
        w
    }
    fn push(&mut self, Word(w): Word) {
        self.ins.extend([load(w), load(w + 1)]);
    }
    fn pop(&mut self, Word(w): Word) {
        self.ins.extend([save(w + 1), save(w)]);
    }
    fn parameter(&mut self, i: usize) -> Word {
        let w = self.word();
        self.ins.extend([arg(i), arg(i + 1)]);
        self.pop(w);
        w
    }
    fn constant(&mut self, v: &BigInt) -> Word {
        let w = self.word();
        self.ins.extend([int(v & mask(LOW)), int(v >> LOW)]);
        self.pop(w);
        w
    }
    fn calc(&mut self, name: &str, a: Word, b: Word) -> Word {
        let dst = self.word();
        self.push(a);
        self.push(b);
        self.ins.push(call(name, 4));
        self.pop(dst);
        dst
    }
    fn mul(&mut self, a: Word, b: Word) -> Word {
        self.calc(MP, a, b)
    }
    fn square(&mut self, a: Word) -> Word {
        self.mul(a, a)
    }
    fn add(&mut self, a: Word, b: Word) -> Word {
        self.calc(ADD, a, b)
    }
    fn sub(&mut self, a: Word, b: Word) -> Word {
        self.calc(SUB, a, b)
    }
    fn nonzero(&mut self, w: Word) {
        self.push(w);
        self.ins.push(op(BitOr));
    }
    fn equal(&mut self, Word(a): Word, Word(b): Word) {
        self.ins.extend([
            load(a),
            load(b),
            op(Eq),
            load(a + 1),
            load(b + 1),
            op(Eq),
            op(BitAnd),
        ]);
    }
    fn below(&mut self, Word(w): Word, m: &BigInt) {
        self.ins.extend([
            load(w + 1),
            int(m >> LOW),
            op(Lt),
            load(w + 1),
            int(m >> LOW),
            op(Eq),
            load(w),
            int(m & mask(LOW)),
            op(Lt),
            op(BitAnd),
            op(BitOr),
        ]);
    }
    fn decode(&mut self, offset: usize) -> Word {
        let w = self.word();
        self.ins.extend([
            arg(0),
            int(offset),
            int(32),
            Substr,
            Instruction::Dup,
            Instruction::ReverseItems,
            Instruction::Convert {
                target: ConvertTarget::Integer,
            },
            Instruction::Dup,
            int(mask(LOW)),
            op(BitAnd),
            save(w.0),
            int(LOW),
            op(Shr),
            int(mask(256 - LOW)),
            op(BitAnd),
            save(w.0 + 1),
        ]);
        w
    }
    // Signed two's complement is sufficient for extracting individual bits.
    fn scalar(&mut self, Word(w): Word, label: usize) -> usize {
        let dst = self.slot();
        let sign = BigInt::one() << (255 - LOW);
        self.ins.extend([
            load(w + 1),
            Instruction::Dup,
            int(sign.clone()),
            op(Ge),
            JumpIf { target: label },
            int(sign << 1usize),
            op(Sub),
            Label(label),
            int(LOW),
            op(Shl),
            load(w),
            op(BitOr),
            save(dst),
        ]);
        dst
    }
    fn next_bit(&mut self, i: usize, target: usize) {
        self.ins.extend([
            load(i),
            int(1),
            op(Sub),
            save(i),
            load(i),
            int(0),
            op(Lt),
            JumpIf { target },
        ]);
    }
}

fn verify(p: &BigInt, n: &BigInt) -> Function {
    const INVALID: usize = 0;
    const VALID: usize = 1;
    let mut c = Code::default();
    c.ins.extend([
        arg(0),
        Instruction::GetSize,
        int(160),
        op(Eq),
        JumpIf { target: INVALID },
    ]);
    let h = c.decode(0);
    let r = c.decode(32);
    let s = c.decode(64);
    let x = c.decode(96);
    let y = c.decode(128);
    for scalar in [r, s] {
        c.nonzero(scalar);
        c.ins.push(JumpIf { target: INVALID });
        c.below(scalar, n);
        c.ins.push(JumpIf { target: INVALID });
    }
    for coordinate in [x, y] {
        c.below(coordinate, p);
        c.ins.push(JumpIf { target: INVALID });
    }

    // Validate Q on y^2 = x^3 - 3x + b before using it in the group.
    let rp = c.constant(&mont(mont(1, p), p));
    let qx = c.mul(x, rp);
    let qy = c.mul(y, rp);
    let three = c.constant(&mont(3, p));
    let b = c.constant(&mont(
        hex("5AC635D8AA3A93E7B3EBBD55769886BC651D06B0CC53B0F63BCE3C3E27D2604B"),
        p,
    ));
    let yy = c.square(qy);
    let xx = c.square(qx);
    let diff = c.sub(xx, three);
    let term = c.mul(diff, qx);
    let rhs = c.add(term, b);
    c.equal(yy, rhs);
    c.ins.push(JumpIf { target: INVALID });

    // Compute s^(n-2) in Montgomery form. Multiplying by ordinary h
    // and r converts both scalars back to the normal representation.
    let rn = c.constant(&mont(mont(1, n), n));
    let sm = c.calc(MN, s, rn);
    let w = c.constant(&mont(1, n));
    let i = c.slot();
    c.ins.extend([int(255), save(i), Label(2)]);
    c.push(w);
    c.push(w);
    c.ins.push(call(MN, 4));
    c.pop(w);
    c.ins.extend([
        int(n - 2u8 - (BigInt::one() << 256usize)),
        load(i),
        op(Shr),
        int(1),
        op(BitAnd),
        JumpIf { target: 3 },
    ]);
    c.push(w);
    c.push(sm);
    c.ins.push(call(MN, 4));
    c.pop(w);
    c.ins.push(Label(3));
    c.next_bit(i, 2);

    let u = c.calc(MN, w, h);
    let v = c.calc(MN, w, r);
    let u = c.scalar(u, 4);
    let v = c.scalar(v, 5);
    let gx = c.constant(&mont(
        hex("6B17D1F2E12C4247F8BCE6E563A440F277037D812DEB33A0F4A13945D898C296"),
        p,
    ));
    let gy = c.constant(&mont(
        hex("4FE342E2FE1A7F9B8EE7EB4A7C0F9E162BCE33576B315ECECBB6406837BF51F5"),
        p,
    ));
    let acc = std::array::from_fn(|_| c.constant(&BigInt::zero()));
    c.ins.extend([int(255), save(i), Label(6)]);
    c.point_call(acc, None);
    for (scalar, point, skip) in [(u, [gx, gy], 7), (v, [qx, qy], 8)] {
        c.ins.extend([
            load(scalar),
            load(i),
            op(Shr),
            int(1),
            op(BitAnd),
            JumpIf { target: skip },
        ]);
        c.point_call(acc, Some(point));
        c.ins.push(Label(skip));
    }
    c.next_bit(i, 6);

    // Compare in projective coordinates, including x = r + n when
    // representable in Fp. This avoids a second modular inversion.
    let [x, _, z] = acc;
    c.nonzero(z);
    c.ins.push(JumpIf { target: INVALID });
    let zz = c.square(z);
    let rm = c.mul(r, rp);
    let candidate = c.mul(rm, zz);
    c.equal(x, candidate);
    c.ins
        .extend([JumpIf { target: 9 }, Jump { target: VALID }, Label(9)]);
    c.below(r, &(p - n));
    c.ins.push(JumpIf { target: INVALID });
    let nm = c.constant(&mont(n.clone(), p));
    let alt = c.add(rm, nm);
    let candidate = c.mul(alt, zz);
    c.equal(x, candidate);
    let mut success = vec![0; 32];
    success[31] = 1;
    c.ins.extend([
        JumpIf { target: INVALID },
        Label(VALID),
        PushLiteral(LiteralValue::ByteArray(success)),
        Return,
        Label(INVALID),
        PushLiteral(LiteralValue::ByteArray(Vec::new())),
        Return,
    ]);
    c.finish(P256_VERIFY, 1, 1)
}
