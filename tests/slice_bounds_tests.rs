//! Solidity slices (`b[start:end]` on `bytes`/`string` calldata, and
//! `a[start:end]` on `T[] calldata`) are bounds-checked and revert with EMPTY
//! returndata when `start > end`, `end > length` or a bound is past the end
//! (verified against solc 0.8.30: `4..2`, `2..9` and `7..7` on length 6, and
//! `2..9`, `4..2`, `5..5` on a length-4 array, all revert bare — unlike array
//! indexing which panics 0x32).
//!
//! Previously the lowering clamped bounds into `[0, len]`, so out-of-range
//! slices silently returned a truncated tail / empty value instead of
//! reverting, string calldata slices were emitted as an element-wise Integer
//! array instead of a contiguous ByteString, and calldata array slices clamped
//! the same way.
use neo_devpack_solidity::cli::compile_contracts;
use neo_devpack_solidity::runtime::types::StackItem;
use neo_devpack_solidity::runtime::{NeoRuntime, RuntimeConfig};

const SRC: &str = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.19;
contract C {
    function full(bytes calldata b) external pure returns (bytes memory) { return b[:]; }
    function sub(bytes calldata b, uint256 s, uint256 e) external pure returns (bytes memory) { return b[s:e]; }
    function tail(bytes calldata b, uint256 s) external pure returns (bytes memory) { return b[s:]; }
    function head(bytes calldata b, uint256 e) external pure returns (bytes memory) { return b[:e]; }
    function ssub(string calldata s, uint256 a, uint256 b) external pure returns (string memory) { return s[a:b]; }
    function aslice(uint256[] calldata a, uint256 s, uint256 e) external pure returns (uint256[] memory) { return a[s:e]; }
}"#;

fn uint(v: i64) -> StackItem {
    let mut bytes = v.to_le_bytes().to_vec();
    bytes.resize(32, 0);
    StackItem::byte_array(bytes)
}

fn bytes(b: &[u8]) -> StackItem {
    StackItem::byte_array(b.to_vec())
}

struct Outcome {
    success: bool,
    return_data: Vec<u8>,
}

fn call(method: &str, args: &[StackItem]) -> Outcome {
    let arts = compile_contracts(SRC, false, 2).expect("compile");
    let art = &arts[0];
    let mut rt = NeoRuntime::new(RuntimeConfig::default()).expect("rt");
    let r = rt
        .call_method(&art.bytecode, &art.tokens, &art.manifest, method, args)
        .expect("call");
    Outcome {
        success: r.success,
        return_data: r.return_data,
    }
}

fn assert_ok(method: &str, args: &[StackItem], expected: &[u8]) {
    let out = call(method, args);
    assert!(out.success, "{method} must succeed");
    assert_eq!(
        out.return_data,
        expected,
        "{method} payload mismatch: {}",
        hex::encode(&out.return_data)
    );
}

fn assert_empty_revert(method: &str, args: &[StackItem]) {
    let out = call(method, args);
    assert!(
        !out.success,
        "{method} must revert, got {}",
        hex::encode(&out.return_data)
    );
    assert!(
        out.return_data.is_empty(),
        "{method} must revert with empty returndata, got {}",
        hex::encode(&out.return_data)
    );
}

const DATA: &[u8] = b"abcdef";

#[test]
fn in_range_bytes_and_string_slices_match_solc() {
    assert_ok("full", &[bytes(DATA)], DATA);
    assert_ok("sub", &[bytes(DATA), uint(1), uint(4)], b"bcd");
    assert_ok("sub", &[bytes(DATA), uint(2), uint(2)], b"");
    assert_ok("sub", &[bytes(DATA), uint(6), uint(6)], b"");
    assert_ok("sub", &[bytes(DATA), uint(0), uint(6)], DATA);
    assert_ok("tail", &[bytes(DATA), uint(3)], b"def");
    assert_ok("head", &[bytes(DATA), uint(3)], b"abc");
    assert_ok("ssub", &[bytes(DATA), uint(1), uint(4)], b"bcd");
}

#[test]
fn out_of_bounds_and_inverted_bytes_slices_revert_empty() {
    assert_empty_revert("sub", &[bytes(DATA), uint(4), uint(2)]);
    assert_empty_revert("sub", &[bytes(DATA), uint(2), uint(9)]);
    assert_empty_revert("sub", &[bytes(DATA), uint(7), uint(7)]);
    assert_empty_revert("sub", &[bytes(DATA), uint(6), uint(7)]);
    assert_empty_revert("sub", &[bytes(DATA), uint(0), uint(7)]);
    assert_empty_revert("sub", &[bytes(DATA), uint(7), uint(6)]);
    assert_empty_revert("tail", &[bytes(DATA), uint(9)]);
    assert_empty_revert("head", &[bytes(DATA), uint(9)]);
    assert_empty_revert("ssub", &[bytes(DATA), uint(4), uint(2)]);
    assert_empty_revert("ssub", &[bytes(DATA), uint(2), uint(9)]);
    assert_empty_revert("ssub", &[bytes(DATA), uint(7), uint(7)]);
}

fn uint_array_arg(values: &[i64]) -> StackItem {
    StackItem::array(values.iter().map(|v| uint(*v)).collect())
}

#[test]
fn calldata_array_slices_match_solc() {
    let arr = uint_array_arg(&[10, 20, 30, 40]);
    let slice_one_to_three = |s: i64, e: i64| {
        vec![arr.clone(), uint(s), uint(e)]
    };

    fn word(v: u64) -> [u8; 32] {
        let mut w = [0u8; 32];
        w[24..].copy_from_slice(&v.to_be_bytes());
        w
    }

    let out = call("aslice", &slice_one_to_three(1, 3));
    assert!(out.success, "aslice 1..3 must succeed");
    let expected = [word(0x20), word(2), word(20), word(30)].concat();
    assert_eq!(out.return_data, expected, "aslice 1..3 encoding");

    for (s, e) in [(2, 9), (4, 2), (5, 5), (3, 2)] {
        assert_empty_revert("aslice", &slice_one_to_three(s, e));
    }
    // Empty in-range slice 4..4 is valid.
    let out = call("aslice", &slice_one_to_three(4, 4));
    assert!(out.success, "aslice 4..4 must succeed");
    assert_eq!(out.return_data, [word(0x20), word(0)].concat());
}
