use super::*;

impl ExecutionContext {
    pub(crate) fn modmul_stack_items(
        &self,
        a: StackItem,
        b: StackItem,
        modulus: StackItem,
    ) -> Result<StackItem, RuntimeError> {
        match (a, b, modulus) {
            (StackItem::Integer(x), StackItem::Integer(y), StackItem::Integer(m)) => {
                if m == 0 {
                    return Err(RuntimeError::ExecutionError {
                        message: "MODMUL modulus cannot be zero".to_string(),
                    });
                }
                // NeoVM MODMUL is `x1 * x2 % modulus` (C# `%`), the TRUNCATED
                // remainder whose sign follows the product — not the Euclidean
                // (always-non-negative) remainder. Use `%` so the signed path
                // matches real NeoVM for negative products.
                // Cast to i128 BEFORE abs(): `i64::MIN.abs()` panics (debug) /
                // yields a negative modulus (release) for a user-supplied
                // i64::MIN modulus.
                let modulus = (m as i128).abs();
                let product = (x as i128).wrapping_mul(y as i128);
                let result = product % modulus;
                Ok(StackItem::Integer(result as i64))
            }
            (
                StackItem::UnsignedInteger(x),
                StackItem::UnsignedInteger(y),
                StackItem::UnsignedInteger(m),
            ) => {
                if m == 0 {
                    return Err(RuntimeError::ExecutionError {
                        message: "MODMUL modulus cannot be zero".to_string(),
                    });
                }
                let product = (x as u128).wrapping_mul(y as u128);
                let result = product % (m as u128);
                Ok(StackItem::UnsignedInteger(result as u64))
            }
            (a, b, m) => {
                // The VM also represents wide integers as signed LE bytes.
                // Preserve the full intermediate product before reducing it.
                let number = |item: &StackItem| {
                    self.coerce_item_to_bigint(item)
                        .ok_or_else(|| RuntimeError::ExecutionError {
                            message: "Invalid operands for MODMUL".to_string(),
                        })
                };
                let modulus = number(&m)?;
                if modulus == num_bigint::BigInt::from(0) {
                    return Err(RuntimeError::ExecutionError {
                        message: "MODMUL modulus cannot be zero".to_string(),
                    });
                }
                Ok(Self::bigint_to_stack_item(
                    (number(&a)? * number(&b)?) % modulus,
                ))
            }
        }
    }

    pub(crate) fn modpow_stack_items(
        &self,
        base: StackItem,
        exponent: StackItem,
        modulus: StackItem,
    ) -> Result<StackItem, RuntimeError> {
        match (base, exponent, modulus) {
            (StackItem::Integer(b), StackItem::Integer(e), StackItem::Integer(m)) => {
                if m == 0 {
                    return Err(RuntimeError::ExecutionError {
                        message: "MODPOW modulus cannot be zero".to_string(),
                    });
                }
                if e == -1 {
                    // NeoVM special-cases exponent == -1 as the modular
                    // multiplicative inverse of `base` mod |modulus|
                    // (`value.ModInverse(modulus)`), returned in [0, |m|).
                    let modulus = (m as i128).abs();
                    return mod_inverse((b as i128).rem_euclid(modulus), modulus)
                        .map(|inv| StackItem::Integer(inv as i64))
                        .ok_or_else(|| RuntimeError::ExecutionError {
                            message: "MODPOW: base has no inverse modulo m".to_string(),
                        });
                }
                if e < 0 {
                    return Err(RuntimeError::ExecutionError {
                        message: "MODPOW exponent must be non-negative or -1".to_string(),
                    });
                }
                // NeoVM MODPOW mirrors C# `BigInteger.ModPow`, which uses
                // truncated (`%`) remainders throughout — the result's sign
                // follows `base^exp`, not the Euclidean non-negative form.
                // See the MODMUL comment — cast to i128 before abs().
                let modulus = (m as i128).abs();
                let mut result: i128 = 1 % modulus;
                let mut base = (b as i128) % modulus;
                let mut exp = e as u128;
                while exp > 0 {
                    if exp & 1 == 1 {
                        result = (result * base) % modulus;
                    }
                    base = (base * base) % modulus;
                    exp >>= 1;
                }
                Ok(StackItem::Integer(result as i64))
            }
            (
                StackItem::UnsignedInteger(b),
                StackItem::UnsignedInteger(e),
                StackItem::UnsignedInteger(m),
            ) => {
                if m == 0 {
                    return Err(RuntimeError::ExecutionError {
                        message: "MODPOW modulus cannot be zero".to_string(),
                    });
                }
                let mut result: u128 = 1 % m as u128;
                let mut base = (b as u128) % (m as u128);
                let mut exp = e as u128;
                while exp > 0 {
                    if exp & 1 == 1 {
                        result = (result * base) % (m as u128);
                    }
                    base = (base * base) % (m as u128);
                    exp >>= 1;
                }
                Ok(StackItem::UnsignedInteger(result as u64))
            }
            (b, e, m) => {
                use num_bigint::{BigInt, Sign};
                let number = |item: &StackItem| {
                    if matches!(item, StackItem::ByteArray { data, .. } if data.borrow().len() > 32)
                    {
                        return Err(RuntimeError::ExecutionError {
                            message: "MODPOW integer exceeds 32 bytes".to_string(),
                        });
                    }
                    self.coerce_item_to_bigint(item)
                        .ok_or_else(|| RuntimeError::ExecutionError {
                            message: "Invalid operands for MODPOW".to_string(),
                        })
                };
                let (base, exponent, modulus) = (number(&b)?, number(&e)?, number(&m)?);
                if modulus.sign() == Sign::NoSign {
                    return Err(RuntimeError::ExecutionError {
                        message: "MODPOW modulus cannot be zero".to_string(),
                    });
                }
                let modulus = BigInt::from(modulus.magnitude().clone());
                if exponent == BigInt::from(-1) {
                    return base
                        .modinv(&modulus)
                        .map(Self::bigint_to_stack_item)
                        .ok_or_else(|| RuntimeError::ExecutionError {
                            message: "MODPOW: base has no inverse modulo m".to_string(),
                        });
                }
                if exponent.sign() == Sign::Minus {
                    return Err(RuntimeError::ExecutionError {
                        message: "MODPOW exponent must be non-negative or -1".to_string(),
                    });
                }
                let magnitude = base
                    .magnitude()
                    .modpow(exponent.magnitude(), modulus.magnitude());
                let sign = if base.sign() == Sign::Minus && exponent.bit(0) {
                    Sign::Minus
                } else {
                    Sign::Plus
                };
                Ok(Self::bigint_to_stack_item(BigInt::from_biguint(
                    sign, magnitude,
                )))
            }
        }
    }
}

/// Modular multiplicative inverse of `a` modulo `n` (n > 0), returned in
/// `[0, n)`, or `None` when `gcd(a, n) != 1` (no inverse exists) — matching
/// NeoVM's `BigInteger.ModInverse`. Uses the extended Euclidean algorithm.
fn mod_inverse(a: i128, n: i128) -> Option<i128> {
    if n <= 0 {
        return None;
    }
    let (mut t, mut new_t) = (0i128, 1i128);
    let (mut r, mut new_r) = (n, a.rem_euclid(n));
    while new_r != 0 {
        let q = r / new_r;
        let tmp_t = t - q * new_t;
        t = new_t;
        new_t = tmp_t;
        let tmp_r = r - q * new_r;
        r = new_r;
        new_r = tmp_r;
    }
    if r > 1 {
        return None; // a and n are not coprime
    }
    if t < 0 {
        t += n;
    }
    Some(t)
}
