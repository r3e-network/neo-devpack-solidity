//! Memory array element writes are range-checked (`0 <= i < size`) with the
//! EVM-canonical `Panic(0x32)` envelope like Solidity 0.8. Previously an
//! out-of-range write reached NeoVM `SETITEM` and faulted with empty
//! returndata, whereas reads already emitted the panic envelope.
//!
//! The guard must bind the receiver/index once (no double evaluation) and must
//! leave in-range writes, including dynamic arrays, intact.
use neo_devpack_solidity::cli::compile_contracts;
use neo_devpack_solidity::runtime::types::StackItem;
use neo_devpack_solidity::runtime::{NeoRuntime, RuntimeConfig};

const PRE: &str = "// SPDX-License-Identifier: MIT\npragma solidity ^0.8.19;\n";

fn call(src: &str, method: &str, args: &[StackItem]) -> (bool, Vec<u8>, String) {
    let arts = compile_contracts(src, false, 2).expect("compile");
    let art = &arts[0];
    let mut rt = NeoRuntime::new(RuntimeConfig::default()).expect("rt");
    let r = rt
        .call_method(&art.bytecode, &art.tokens, &art.manifest, method, args)
        .expect("call");
    (
        r.success,
        r.return_data,
        r.exception
            .as_ref()
            .map(|e| e.message.clone())
            .unwrap_or_default(),
    )
}

fn as_u256(data: &[u8]) -> num_bigint::BigInt {
    let mut le = data.to_vec();
    le.resize(32, 0);
    num_bigint::BigInt::from_bytes_le(num_bigint::Sign::Plus, &le)
}

fn is_panic_0x32(data: &[u8]) -> bool {
    // Panic(uint256) selector 4e487b71 + 28 zero bytes + code 0x32
    let mut expected = vec![0u8; 36];
    expected[..4].copy_from_slice(&[0x4e, 0x48, 0x7b, 0x71]);
    expected[35] = 0x32;
    data == expected
}

#[test]
fn memory_fixed_array_in_range_write_persists() {
    let src = format!(
        "{PRE}{}",
        r#"contract C {
            function go(uint256 i, uint256 v) external pure returns (uint256) {
                uint256[3] memory a;
                a[0] = 1;
                a[2] = 3;
                a[i] = v;
                return a[0] + a[1] * 10 + a[2] * 100;
            }
        }"#
    );
    let (ok, ret, msg) = call(&src, "go", &[StackItem::Integer(1), StackItem::Integer(2)]);
    assert!(ok, "in-range write must succeed: {msg}");
    assert_eq!(as_u256(&ret), num_bigint::BigInt::from(321));
}

#[test]
fn memory_fixed_array_write_out_of_bounds_panics_0x32() {
    let src = format!(
        "{PRE}{}",
        r#"contract C {
            function go(uint256 i) external pure returns (uint256) {
                uint256[2] memory a;
                a[0] = 5;
                a[i] = 7;
                return a[0];
            }
        }"#
    );
    let (ok, ret, msg) = call(&src, "go", &[StackItem::Integer(2)]);
    assert!(
        !ok,
        "out-of-range fixed-array write must panic, ret={ret:02x?}"
    );
    assert!(
        is_panic_0x32(&ret),
        "expected Panic(0x32) envelope, got ret={ret:02x?} msg={msg}"
    );
}

#[test]
fn memory_dynamic_array_write_out_of_bounds_panics_0x32() {
    let src = format!(
        "{PRE}{}",
        r#"contract C {
            function go(uint256 i) external pure returns (uint256) {
                uint256[] memory a = new uint256[](2);
                a[0] = 5;
                a[i] = 7;
                return a[0];
            }
        }"#
    );
    for i in [2i64, 3, 100] {
        let (ok, ret, msg) = call(&src, "go", &[StackItem::Integer(i)]);
        assert!(!ok, "out-of-range dynamic-array write ({i}) must panic");
        assert!(
            is_panic_0x32(&ret),
            "expected Panic(0x32) for index {i}, got ret={ret:02x?} msg={msg}"
        );
    }
}

#[test]
fn memory_array_write_evaluates_index_once() {
    // The guard binds receiver/index into locals; a side-effecting index must
    // still run exactly once (not once per guard plus the store).
    let src = format!(
        "{PRE}{}",
        r#"contract C {
            uint256 calls;
            function idx() internal returns (uint256) {
                calls += 1;
                return 1;
            }
            function go() external returns (uint256) {
                uint256[] memory a = new uint256[](2);
                a[idx()] = 9;
                return calls * 100 + a[1] + a[0];
            }
        }"#
    );
    let (ok, ret, msg) = call(&src, "go", &[]);
    assert!(ok, "call must succeed: {msg}");
    // calls == 1, a[1] == 9 -> 109
    assert_eq!(as_u256(&ret), num_bigint::BigInt::from(109));
}

#[test]
fn memory_nested_array_in_range_write_still_works() {
    let src = format!(
        "{PRE}{}",
        r#"contract C {
            function go() external pure returns (uint256) {
                uint256[][] memory m = new uint256[][](2);
                m[0] = new uint256[](2);
                m[1] = new uint256[](3);
                m[0][1] = 4;
                m[1][2] = 6;
                return m[0][1] * 10 + m[1][2];
            }
        }"#
    );
    let (ok, ret, msg) = call(&src, "go", &[]);
    assert!(ok, "nested in-range write must succeed: {msg}");
    assert_eq!(as_u256(&ret), num_bigint::BigInt::from(46));
}
