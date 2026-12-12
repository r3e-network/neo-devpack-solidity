//! Jacobian coordinates with affine addends. A zero Z denotes infinity.
//! See the short Weierstrass a = -3 formulas in the Explicit-Formulas Database.
use super::*;

impl Code {
    fn parameters(&mut self) -> [Word; 3] {
        [self.parameter(0), self.parameter(2), self.parameter(4)]
    }

    fn return_point(&mut self, point: [Word; 3]) {
        for w in point {
            self.push(w);
        }
        self.ins.push(Return);
    }

    pub(super) fn point_call(&mut self, acc: [Word; 3], addend: Option<[Word; 2]>) {
        for w in acc {
            self.push(w);
        }
        if let Some(q) = addend {
            for w in q {
                self.push(w);
            }
            self.ins.push(call(MIXED, 10));
        } else {
            self.ins.push(call(DOUBLE, 6));
        }
        for w in acc.into_iter().rev() {
            self.pop(w);
        }
    }
}

pub(super) fn double() -> Function {
    let mut c = Code::default();
    let [x, y, z] = c.parameters();
    let delta = c.square(z);
    let gamma = c.square(y);
    let beta = c.mul(x, gamma);
    let minus = c.sub(x, delta);
    let plus = c.add(x, delta);
    let product = c.mul(minus, plus);
    let twice = c.add(product, product);
    let alpha = c.add(twice, product);
    let beta2 = c.add(beta, beta);
    let beta4 = c.add(beta2, beta2);
    let beta8 = c.add(beta4, beta4);
    let a2 = c.square(alpha);
    let x3 = c.sub(a2, beta8);
    let yz = c.mul(y, z);
    let z3 = c.add(yz, yz);
    let diff = c.sub(beta4, x3);
    let term = c.mul(alpha, diff);
    let gamma2 = c.square(gamma);
    let g2 = c.add(gamma2, gamma2);
    let g4 = c.add(g2, g2);
    let g8 = c.add(g4, g4);
    let y3 = c.sub(term, g8);
    c.return_point([x3, y3, z3]);
    c.finish(DOUBLE, 6, 6)
}

pub(super) fn mixed(p: &BigInt) -> Function {
    let mut c = Code::default();
    let acc @ [x, y, z] = c.parameters();
    let qx = c.parameter(6);
    let qy = c.parameter(8);
    c.nonzero(z);
    c.ins.push(JumpIf { target: 0 });
    let zz = c.square(z);
    let u = c.mul(qx, zz);
    let h = c.sub(u, x);
    let zzz = c.mul(z, zz);
    let s = c.mul(qy, zzz);
    let r = c.sub(s, y);
    c.nonzero(h);
    c.ins.push(JumpIf { target: 1 });
    let hh = c.square(h);
    let hhh = c.mul(h, hh);
    let v = c.mul(x, hh);
    let rr = c.square(r);
    let diff = c.sub(rr, hhh);
    let vv = c.add(v, v);
    let x3 = c.sub(diff, vv);
    let vx = c.sub(v, x3);
    let term = c.mul(r, vx);
    let yh = c.mul(y, hhh);
    let y3 = c.sub(term, yh);
    let z3 = c.mul(z, h);
    c.return_point([x3, y3, z3]);
    c.ins.push(Label(0));
    let one = c.constant(&mont(1, p));
    c.return_point([qx, qy, one]);
    c.ins.push(Label(1));
    c.nonzero(r);
    c.ins.push(JumpIf { target: 2 });
    c.return_point([h, h, h]); // opposite points
    c.ins.push(Label(2));
    for w in acc {
        c.push(w);
    }
    c.ins.extend([call(DOUBLE, 6), Return]);
    c.finish(MIXED, 10, 6)
}
