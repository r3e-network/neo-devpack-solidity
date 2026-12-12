//! Unsigned 257-bit sums across the NeoVM sign boundary.
#![cfg(feature = "runtime")]

use neo_devpack_solidity::cli::compile_contracts;
use neo_devpack_solidity::runtime::{types::StackItem, NeoRuntime, RuntimeConfig};
use num_bigint::BigUint;
use sha3::{Digest, Keccak256};

#[test]
fn modular_sums_match_biguint() {
    let source = r#"
        pragma solidity ^0.8.24;
        contract C {
            function sol(uint a, uint b, uint m) external pure returns (uint) {
                return addmod(a,b,m);
            }
            function yul(uint a, uint b, uint m) external pure returns (uint r) {
                assembly { r := addmod(a,b,m) }
            }
        }
    "#;
    let arts = compile_contracts(source, false, 2).unwrap();
    let art = &arts[0];
    let mut vm = NeoRuntime::new(RuntimeConfig::default()).unwrap();
    let sign = BigUint::from(1u8) << 255usize;
    let max = (&sign << 1usize) - 1u8;
    let words = [
        BigUint::from(0u8),
        BigUint::from(1u8),
        &sign - 1u8,
        sign.clone(),
        &sign + 1u8,
        max.clone(),
    ];
    let check = |a: &BigUint, b: &BigUint, m: &BigUint, vm: &mut NeoRuntime| {
        let args = [a, b, m].map(|n| {
            let mut bytes = n.to_bytes_le();
            bytes.resize(32, 0);
            StackItem::byte_array(bytes)
        });
        for method in ["sol", "yul"] {
            let result = vm
                .call_method(&art.bytecode, &art.tokens, &art.manifest, method, &args)
                .unwrap();
            assert!(
                result.success,
                "{method}({a},{b},{m}): {:?}",
                result.exception
            );
            let bytes = result.return_data;
            let value = if bytes.len() == 8 && bytes[7] & 128 != 0 {
                // Compact negative i64 results carry the sign of the whole word.
                let mut extended = bytes;
                extended.resize(32, 255);
                BigUint::from_bytes_le(&extended)
            } else {
                BigUint::from_bytes_le(&bytes)
            };
            assert_eq!(value, (a + b) % m, "{method}({a},{b},{m})");
        }
    };
    for a in &words {
        for b in &words {
            for m in &words[1..] {
                check(a, b, m, &mut vm);
            }
        }
    }
    for i in 0..64 {
        let [a, b, m] = [0, 1, 2].map(|j| BigUint::from_bytes_le(&Keccak256::digest([i, j])));
        check(&a, &b, &m, &mut vm);
    }
}
