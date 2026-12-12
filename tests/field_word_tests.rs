//! Verify 512-bit products and EIP-198 frames against independent integers.
#![cfg(feature = "runtime")]

use neo_devpack_solidity::cli::compile_contracts;
use neo_devpack_solidity::runtime::{types::StackItem, NeoRuntime, RuntimeConfig};
use num_bigint::BigUint;
use sha2::{Digest, Sha256};

#[test]
fn full_width_mulmod_matches_biguint() {
    let src = r#"pragma solidity ^0.8.24;
        contract C {
            function product(uint a, uint b, uint m) external pure returns(uint) {
                return mulmod(a,b,m);
            }
        }"#;
    let art = &compile_contracts(src, false, 2).unwrap()[0];
    let mut runtime = NeoRuntime::new(RuntimeConfig::default()).unwrap();
    let high = BigUint::from(1u8) << 255usize;
    let max = (&high << 1usize) - 1u8;
    let radix = BigUint::from(1u8) << 85usize;
    let square = &radix * &radix;
    let mut check = |a: &BigUint, b: &BigUint, m: &BigUint| {
        let args = [a, b, m].map(|n| {
            let mut bytes = n.to_bytes_le();
            bytes.resize(32, 0);
            StackItem::byte_array(bytes)
        });
        let result = runtime
            .call_method(&art.bytecode, &art.tokens, &art.manifest, "product", &args)
            .unwrap();
        assert!(result.success, "{a} * {b} % {m}: {:?}", result.exception);
        assert_eq!(
            BigUint::from_bytes_le(&result.return_data),
            a * b % m,
            "{a} * {b} % {m}"
        );
    };
    for m in [
        &high - 1u8,
        high.clone(),
        &high + 1u8,
        &high + &square - 1u8,
        &max - 1u8,
        max.clone(),
    ] {
        for a in [
            &radix - 1u8,
            &square + 1u8,
            &m - 1u8,
            m.clone(),
            max.clone(),
        ] {
            check(&a, &a, &m);
            check(&max, &a, &m);
        }
    }
    // Vary all 255 low bits of the modulus. In particular cover divisors
    // for which the first quotient digit overestimates by one.
    for i in 0..256u16 {
        let [a, b, m] = [0, 1, 2].map(|j| {
            let [lo, hi] = i.to_le_bytes();
            BigUint::from_bytes_le(&Sha256::digest([lo, hi, j]))
        });
        check(&a, &b, &(m | &high));
    }
}

fn run(src: &str, expected: &BigUint) {
    for level in 0..=3 {
        let art = &compile_contracts(src, false, level).unwrap()[0];
        assert!(!art
            .warnings
            .iter()
            .any(|w| w.message.contains("compiled as no-op")));
        let mut runtime = NeoRuntime::new(RuntimeConfig::default()).unwrap();
        let result = runtime
            .call_method(&art.bytecode, &art.tokens, &art.manifest, "run", &[])
            .unwrap();
        assert!(result.success, "-O{level}: {:?}", result.exception);
        assert_eq!(
            &BigUint::from_bytes_le(&result.return_data),
            expected,
            "-O{level}"
        );
    }
}

#[test]
fn fixed_array_modexp_preserves_partial_writes_and_return_length() {
    let src = r#"pragma solidity ^0.8.24;
        contract C {
            function run() external view returns (uint) {
                uint[6] memory input;
                uint[1] memory output;
                output[0] = type(uint256).max;
                input[0] = 1;
                input[1] = 1;
                input[2] = 1;
                input[3] = uint(0x030507) << 232;
                bool ok;
                assembly { ok := staticcall(not(0), 5, input, 192, output, 32) }
                uint size;
                assembly { size := returndatasize() }
                require(ok && size == 1);
                return output[0];
            }
        }"#;
    run(src, &((BigUint::from(6u8) << 248usize) - 1u8));
    let word = src
        .replace("not(0)", "gas()")
        .replace("= 1;", "= 32;")
        .replace("size == 1", "size == 32")
        .replace(
            "uint(0x030507) << 232;",
            "type(uint256).max; input[4]=3; input[5]=type(uint256).max-2;",
        );
    run(&word, &BigUint::from(8u8));
    for (from, to) in [
        ("not(0)", "not(1)"),
        ("uint[6]", "uint[7]"),
        ("input, 192", "input, 191"),
        ("uint[1]", "uint[2]"),
    ] {
        let changed = src.replace(from, to);
        let art = &compile_contracts(&changed, false, 2).unwrap()[0];
        assert!(
            art.warnings
                .iter()
                .any(|w| w.message.contains("compiled as no-op")),
            "{to}"
        );
    }
}

#[test]
fn named_array_results_are_allocated_with_independent_rows() {
    run(
        r#"pragma solidity ^0.8.24;
        contract C {
            function rows() private pure returns (uint[2][3] memory matrix) {
                matrix[0][0] = 7;
                matrix[2][0] = 5;
            }
            function run() external pure returns (uint) {
                uint[2][3] memory a = rows();
                return a[0][0]*100 + a[1][0]*10 + a[2][0];
            }
        }"#,
        &BigUint::from(705u16),
    );
}
