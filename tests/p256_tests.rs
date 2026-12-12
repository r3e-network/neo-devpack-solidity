//! P256VERIFY differential tests for Solidity and inline Yul.
#![cfg(feature = "runtime")]

use neo_devpack_solidity::cli::compile_contracts;
use neo_devpack_solidity::runtime::types::StackItem;
use neo_devpack_solidity::runtime::{NeoRuntime, RuntimeConfig};
use p256::ecdsa::{signature::hazmat::PrehashVerifier, Signature, VerifyingKey};

const SOURCE: &str = r#"
pragma solidity ^0.8.24;
contract C {
    function direct(bytes memory input) external view returns (bytes memory) {
        (bool ok, bytes memory out) = address(0x100).staticcall(input);
        require(ok);
        return out;
    }
    function encoded(bytes32 h, bytes32 r, bytes32 s, bytes32 x, bytes32 y) external view returns (bytes memory) {
        (bool ok, bytes memory out) = address(256).staticcall(abi.encode(h,r,s,x,y));
        require(ok);
        return out;
    }
    function raw(bytes32 h, bytes32 r, bytes32 s, bytes32 x, bytes32 y, uint256 size, uint256 cap) external view returns (uint256 result) {
        assembly ("memory-safe") {
            let ptr := mload(0x40)
            mstore(ptr, h)
            mstore(add(ptr, 32), r)
            mstore(add(ptr, 64), s)
            mstore(add(ptr, 96), x)
            mstore(add(ptr, 128), y)
            mstore(0, 99)
            if iszero(staticcall(gas(), 0x100, ptr, size, 0, cap)) { invalid() }
            result := add(mul(returndatasize(), 100), mload(0))
        }
    }
}"#;

type Vector = (String, Vec<String>, bool, bool, bool);

fn vectors() -> Vec<Vector> {
    serde_json::from_str(include_str!("fixtures/solidity_compat/p256_cases.json")).unwrap()
}

fn execute(level: u8) -> impl FnMut(&str, &[StackItem]) -> Vec<u8> {
    let mut arts = compile_contracts(SOURCE, false, level).unwrap();
    let art = arts.remove(0);
    let mut rt = NeoRuntime::new(RuntimeConfig::default()).unwrap();
    move |method, args| {
        let r = rt
            .call_method(&art.bytecode, &art.tokens, &art.manifest, method, args)
            .unwrap();
        assert!(r.success, "-O{level} {method}: {:?}", r.exception);
        r.return_data
    }
}

#[test]
fn precompile_matches_prehash_verification() {
    let mut run = execute(2);
    for (name, words, valid, _, _) in vectors() {
        let input = hex::decode(words.concat()).unwrap();
        let mut key = vec![4];
        key.extend_from_slice(&input[96..]);
        let expected = VerifyingKey::from_sec1_bytes(&key)
            .and_then(|k| {
                let sig = Signature::from_slice(&input[32..96])?;
                k.verify_prehash(&input[..32], &sig)
            })
            .is_ok();
        assert_eq!(expected, valid, "reference {name}");
        let bytes = run("direct", &[StackItem::byte_array(input)]);
        let mut output = vec![];
        if valid {
            output.resize(32, 0);
            output[31] = 1;
        }
        assert_eq!(bytes, output, "direct {name}");
    }
}

#[test]
fn encoded_words_and_yul_output_window() {
    let (_, words, _, _, _) = vectors().remove(1);
    let mut args: Vec<_> = words
        .iter()
        .map(|w| StackItem::byte_array(hex::decode(w).unwrap()))
        .collect();
    let mut run = execute(0);
    let mut one = vec![0; 32];
    one[31] = 1;
    assert_eq!(run("encoded", &args), one);
    for (size, cap, expected) in [
        (159, 32, 99),
        (161, 32, 99),
        (160, 0, 3299),
        (160, 31, 3299),
        (160, 64, 3201),
    ] {
        args.truncate(5);
        args.extend([StackItem::Integer(size), StackItem::Integer(cap)]);
        let result = run("raw", &args);
        assert_eq!(
            i64::from_le_bytes(result.try_into().unwrap()),
            expected,
            "{size} {cap}"
        );
    }
    for len in [0, 159, 161] {
        assert!(run("direct", &[StackItem::byte_array(vec![0; len])]).is_empty());
    }
}
