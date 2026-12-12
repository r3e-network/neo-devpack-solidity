//! The expected results are also checked by scripts/check_version_evm.mjs.
#![cfg(feature = "runtime")]
use neo_devpack_solidity::cli::compile_contracts;
use neo_devpack_solidity::runtime::{NeoRuntime, RuntimeConfig};
use num_bigint::BigUint;
use std::collections::BTreeMap;

#[test]
fn declared_versions_match_reference_arithmetic() {
    let cases: BTreeMap<String, BTreeMap<String, Option<u64>>> =
        serde_json::from_str(include_str!("fixtures/solidity_compat/version_cases.json")).unwrap();
    let body = include_str!("fixtures/solidity_compat/VersionMath.sol");
    let mut failures = Vec::new();
    for (version, methods) in cases {
        for level in [0, 2] {
            let source = format!("pragma solidity {version};\n{body}");
            let art = &compile_contracts(&source, false, level).unwrap()[0];
            for (method, expected) in &methods {
                let mut rt = NeoRuntime::new(RuntimeConfig::default()).unwrap();
                let r = rt
                    .call_method(&art.bytecode, &art.tokens, &art.manifest, method, &[])
                    .unwrap();
                let value = r.success.then(|| BigUint::from_bytes_le(&r.return_data));
                if value != expected.map(BigUint::from) {
                    failures.push(format!("{version} -O{level} {method}: expected {expected:?}, got {value:?}, fault {:?}",r.exception));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn legacy_now_and_bare_assembly_environment_instructions() {
    let source = r#"pragma solidity =0.5.16;
        contract C {
            function check() public view returns(uint) {
                uint t;
                uint h;
                assembly {
                    t := timestamp
                    h := number
                }
                require(t == block.timestamp && h == block.number);
                require(t == now);
                return 42;
            }
        }"#;
    let art = &compile_contracts(source, false, 2).unwrap()[0];
    assert!(!art
        .warnings
        .iter()
        .any(|w| w.message.contains("compiled as no-op")));
    let mut rt = NeoRuntime::new(RuntimeConfig::default()).unwrap();
    let r = rt
        .call_method(&art.bytecode, &art.tokens, &art.manifest, "check", &[])
        .unwrap();
    assert!(r.success, "{:?}", r.exception);
    assert_eq!(BigUint::from_bytes_le(&r.return_data), BigUint::from(42u8));
}

#[test]
fn flat_struct_words_preserve_numeric_fields_and_reject_unaligned_reads() {
    let source = r#"pragma solidity 0.8.12;
        contract C {
            struct Flag { bool ok; uint256 x; bytes more; }
            function run() external pure returns(uint x) {
                Flag memory data=Flag(true, 41, "");
                assembly { x := add(mload(data), mload(add(data, 32))) }
            }
        }"#;
    let art = &compile_contracts(source, false, 2).unwrap()[0];
    let mut rt = NeoRuntime::new(RuntimeConfig::default()).unwrap();
    let r = rt
        .call_method(&art.bytecode, &art.tokens, &art.manifest, "run", &[])
        .unwrap();
    assert!(r.success, "{:?}", r.exception);
    assert_eq!(BigUint::from_bytes_le(&r.return_data), BigUint::from(42u8));
    for offset in ["31", "64", "96"] {
        let bad = source.replace("data, 32", &format!("data, {offset}"));
        assert!(compile_contracts(&bad, false, 2).unwrap()[0]
            .warnings
            .iter()
            .any(|w| w.message.contains("compiled as no-op")));
    }
}

#[test]
fn struct_word_reads_fixed_bytes_in_abi_order_without_mutation() {
    let source = r#"pragma solidity 0.8.24;
        type Pointer is bytes32;
        contract C {
            struct Pair { Pointer head; bytes2 marker; }
            function run() external pure returns(uint x) {
                Pair memory pair = Pair(Pointer.wrap(bytes32(uint256(18))), hex"f801");
                assembly {
                    x := add(mload(pair), shr(240, mload(add(pair, 0x20))))
                }
                require(Pointer.unwrap(pair.head) == bytes32(uint256(18)));
                require(pair.marker == hex"f801");
            }
        }"#;
    for level in [0, 2] {
        let art = &compile_contracts(source, false, level).unwrap()[0];
        assert!(!art
            .warnings
            .iter()
            .any(|w| w.message.contains("compiled as no-op")));
        let mut rt = NeoRuntime::new(RuntimeConfig::default()).unwrap();
        let r = rt
            .call_method(&art.bytecode, &art.tokens, &art.manifest, "run", &[])
            .unwrap();
        assert!(r.success, "{:?}", r.exception);
        assert_eq!(
            BigUint::from_bytes_le(&r.return_data),
            BigUint::from(0xf813u32)
        );
    }
}
