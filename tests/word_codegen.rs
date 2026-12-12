//! Regression cases for private arithmetic helpers and low-level CALL frames.
#![cfg(feature = "runtime")]

use neo_devpack_solidity::cli::compile_contracts;
use neo_devpack_solidity::runtime::{types::StackItem, NeoRuntime, RuntimeConfig};

#[test]
fn repeated_arithmetic_only_grows_by_call_sites() {
    for level in [0, 2] {
        let mut sizes = Vec::new();
        for count in [1, 16] {
            let ops = "x = (((x + 6) * 3 - 4) / 2) % 71;".repeat(count);
            let source = format!("pragma solidity ^0.8.24; contract C {{ function run(uint x) external pure returns (uint) {{ {ops} return x; }} }}");
            let art = compile_contracts(&source, false, level).unwrap().remove(0);
            sizes.push(art.bytecode.len());
            let methods = art.manifest["abi"]["methods"].as_array().unwrap();
            assert!(methods.iter().any(|m| m["name"] == "run"));
            assert!(
                methods
                    .iter()
                    .all(|m| matches!(m["name"].as_str(), Some("run" | "_deploy"))),
                "{methods:?}"
            );
            let mut runtime = NeoRuntime::new(RuntimeConfig::default()).unwrap();
            let result = runtime
                .call_method(
                    &art.bytecode,
                    &art.tokens,
                    &art.manifest,
                    "run",
                    &[StackItem::Integer(11)],
                )
                .unwrap();
            assert!(result.success, "{:?}", result.exception);
            let expected = (0..count).fold(11u64, |x, _| (((x + 6) * 3 - 4) / 2) % 71);
            assert_eq!(
                num_bigint::BigUint::from_bytes_le(&result.return_data),
                expected.into()
            );
        }
        assert!(sizes[1] < sizes[0] + 15 * 200, "{sizes:?}");
    }
}

#[test]
fn empty_selector_table_resets_call_success() {
    let source = r#"
    pragma solidity ^0.8.24;
    contract C {
        function attempt(address target, uint amount, bytes memory data) internal returns(bool ok) {
            ok = true;
            assembly { ok := call(gas(), target, amount, add(data, 32), mload(data), 0, 0) }
        }
        function run(uint amount) external returns (uint) {
            return attempt(address(1), amount, "") ? 12 : 7;
        }
    }"#;
    let art = compile_contracts(source, false, 2).unwrap().remove(0);
    assert!(
        art.warnings
            .iter()
            .any(|w| w.message.contains("CALL has no declared ABI selectors")),
        "{:?}",
        art.warnings
    );
    for value in [0, 3] {
        let mut runtime = NeoRuntime::new(RuntimeConfig::default()).unwrap();
        let result = runtime
            .call_method(
                &art.bytecode,
                &art.tokens,
                &art.manifest,
                "run",
                &[StackItem::Integer(value)],
            )
            .unwrap();
        assert!(result.success, "{:?}", result.exception);
        assert_eq!(
            num_bigint::BigUint::from_bytes_le(&result.return_data),
            7u32.into()
        );
    }
}

#[test]
fn compact_masks_preserve_the_sign_bit_and_limb_boundaries() {
    use num_bigint::BigUint;
    for bits in [63usize, 64, 96, 127, 128, 160, 192, 254, 255] {
        let power = BigUint::from(1u8) << bits;
        for literal in [&power - 1u8, power] {
            let source = format!("pragma solidity ^0.8.24; contract C {{ function run() external pure returns (uint) {{ return {literal}; }} }}");
            let art = compile_contracts(&source, false, 2).unwrap().remove(0);
            let mut runtime = NeoRuntime::new(RuntimeConfig::default()).unwrap();
            let result = runtime
                .call_method(&art.bytecode, &art.tokens, &art.manifest, "run", &[])
                .unwrap();
            assert!(result.success, "{:?}", result.exception);
            assert_eq!(BigUint::from_bytes_le(&result.return_data), literal);
        }
    }
}
