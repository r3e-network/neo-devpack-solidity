//! Memory `bytes` / `string` values are mutable in Solidity: element writes
//! (`x[i] = v`, `bytes(s)[i] = v`) must persist, and memory assignments alias
//! (a copy-on-load from storage / literal / `abi.decode` / external calldata
//! must not alias the source).
//!
//! Previously those values were stored as immutable NeoVM `ByteString`s, so
//! every element write faulted with
//! `SETITEM: cannot modify immutable ByteString`. All memory bindings now
//! normalize with `Convert→Buffer` (copies an immutable ByteString, preserves
//! the identity of an existing Buffer).
use neo_devpack_solidity::cli::compile_contracts;
use neo_devpack_solidity::runtime::types::StackItem;
use neo_devpack_solidity::runtime::{NeoRuntime, RuntimeConfig};

const PRE: &str = "// SPDX-License-Identifier: MIT\npragma solidity ^0.8.19;\n";

fn call_with(src: &str, method: &str, args: &[StackItem]) -> Vec<u8> {
    let arts = compile_contracts(src, false, 2).expect("compile");
    let art = &arts[0];
    let mut rt = NeoRuntime::new(RuntimeConfig::default()).expect("rt");
    let r = rt
        .call_method(&art.bytecode, &art.tokens, &art.manifest, method, args)
        .expect("call");
    assert!(
        r.success,
        "{method} must succeed; exc={:?}",
        r.exception.as_ref().map(|e| &e.message)
    );
    r.return_data
}

fn run(body: &str, method: &str) -> Vec<u8> {
    call_with(&format!("{PRE}{body}"), method, &[])
}

fn run_args(body: &str, method: &str, args: &[StackItem]) -> Vec<u8> {
    call_with(&format!("{PRE}{body}"), method, args)
}

#[test]
fn memory_bytes_literal_is_writable() {
    let src = r#"contract C {
        function go() external pure returns (bytes memory) {
            bytes memory x = hex"deadbeef";
            x[0] = 0xaa;
            return x;
        }
    }"#;
    assert_eq!(run(src, "go"), vec![0xaa, 0xad, 0xbe, 0xef]);
}

#[test]
fn memory_bytes_copy_from_storage_is_writable_and_does_not_alias() {
    let src = r#"contract C {
        mapping(uint256 => bytes) m;
        function go() external returns (bytes memory) {
            m[1] = hex"deadbeef";
            bytes memory x = m[1];
            x[0] = 0xaa;
            return x;
        }
        function orig() external returns (bytes memory) {
            m[1] = hex"deadbeef";
            bytes memory x = m[1];
            x[0] = 0xaa;
            return m[1];
        }
        function later() external returns (bytes memory) {
            m[1] = hex"deadbeef";
            bytes memory x;
            x = m[1];
            x[0] = 0xaa;
            return x;
        }
    }"#;
    assert_eq!(run(src, "go"), vec![0xaa, 0xad, 0xbe, 0xef]);
    assert_eq!(run(src, "orig"), vec![0xde, 0xad, 0xbe, 0xef]);
    assert_eq!(run(src, "later"), vec![0xaa, 0xad, 0xbe, 0xef]);
}

#[test]
fn memory_bytes_local_alias_and_internal_param_alias() {
    let src = r#"contract C {
        function helper(bytes memory x) internal pure {
            x[0] = 0xaa;
        }
        function viaLocal() external pure returns (bytes memory) {
            bytes memory a = hex"deadbeef";
            bytes memory b = a;
            b[0] = 0xaa;
            return a;
        }
        function viaParam() external pure returns (bytes memory) {
            bytes memory a = hex"deadbeef";
            helper(a);
            return a;
        }
    }"#;
    assert_eq!(run(src, "viaLocal"), vec![0xaa, 0xad, 0xbe, 0xef]);
    assert_eq!(run(src, "viaParam"), vec![0xaa, 0xad, 0xbe, 0xef]);
}

#[test]
fn external_bytes_parameter_is_writable() {
    let src = r#"contract C {
        function go(bytes memory x) external pure returns (bytes memory) {
            x[0] = 0xaa;
            return x;
        }
    }"#;
    let args = [StackItem::byte_array(vec![0xde, 0xad, 0xbe, 0xef])];
    assert_eq!(run_args(src, "go", &args), vec![0xaa, 0xad, 0xbe, 0xef]);
}

#[test]
fn memory_string_is_writable_through_bytes_cast() {
    let src = r#"contract C {
        function go() external pure returns (bytes memory) {
            string memory s = "abc";
            bytes(s)[0] = 0x41;
            return bytes(s);
        }
    }"#;
    assert_eq!(run(src, "go"), b"Abc".to_vec());
}

#[test]
fn memory_struct_and_array_bytes_fields_are_writable() {
    let src = r#"contract C {
        struct S { bytes b; }
        function named() external pure returns (bytes memory) {
            S memory s = S({b: hex"deadbeef"});
            s.b[0] = 0xaa;
            return s.b;
        }
        function positional() external pure returns (bytes memory) {
            S memory s = S(hex"deadbeef");
            s.b[0] = 0xaa;
            return s.b;
        }
        function fieldAssign() external pure returns (bytes memory) {
            S memory s;
            s.b = hex"deadbeef";
            s.b[0] = 0xaa;
            return s.b;
        }
        function arrayElement() external pure returns (bytes memory) {
            bytes[] memory arr = new bytes[](1);
            arr[0] = hex"deadbeef";
            bytes memory x = arr[0];
            x[0] = 0xaa;
            return arr[0];
        }
    }"#;
    assert_eq!(run(src, "named"), vec![0xaa, 0xad, 0xbe, 0xef]);
    assert_eq!(run(src, "positional"), vec![0xaa, 0xad, 0xbe, 0xef]);
    assert_eq!(run(src, "fieldAssign"), vec![0xaa, 0xad, 0xbe, 0xef]);
    assert_eq!(run(src, "arrayElement"), vec![0xaa, 0xad, 0xbe, 0xef]);
}

#[test]
fn abi_decode_bytes_result_is_writable() {
    let src = r#"contract C {
        function go() external pure returns (bytes memory) {
            bytes memory x = abi.decode(abi.encode(hex"deadbeef"), (bytes));
            x[0] = 0xaa;
            return x;
        }
    }"#;
    assert_eq!(run(src, "go"), vec![0xaa, 0xad, 0xbe, 0xef]);
}

#[test]
fn memory_struct_copy_from_storage_normalizes_bytes_fields() {
    // Copying a storage struct into memory must deep-copy and materialize
    // every `bytes` field as an independent mutable Buffer: mutating the
    // memory copy must not fault on an immutable ByteString and must not
    // touch storage.
    let src = r#"contract C {
        struct S { bytes b; uint256 n; }
        S s;
        function src() external returns (bytes memory) {
            s.b = hex"dead"; s.n = 7;
            S memory m = s;
            m.b[0] = 0xaa;
            return s.b;
        }
        function dst() external returns (bytes memory) {
            s.b = hex"dead"; s.n = 7;
            S memory m = s;
            m.b[0] = 0xaa;
            return m.b;
        }
        function assignedDst() external returns (bytes memory) {
            s.b = hex"dead"; s.n = 7;
            S memory m; m = s;
            m.b[0] = 0xaa;
            return m.b;
        }
        function assignedSrc() external returns (bytes memory) {
            s.b = hex"dead"; s.n = 7;
            S memory m; m = s;
            m.b[0] = 0xaa;
            return s.b;
        }
    }"#;
    assert_eq!(run(src, "src"), vec![0xde, 0xad]);
    assert_eq!(run(src, "dst"), vec![0xaa, 0xad]);
    assert_eq!(run(src, "assignedDst"), vec![0xaa, 0xad]);
    assert_eq!(run(src, "assignedSrc"), vec![0xde, 0xad]);
}

#[test]
fn abi_decode_struct_bytes_field_is_mutable() {
    let src = r#"contract C {
        struct S { bytes b; }
        function go() external pure returns (bytes memory) {
            S memory m = abi.decode(abi.encode(S(hex"dead")), (S));
            m.b[0] = 0xaa;
            return m.b;
        }
    }"#;
    assert_eq!(run(src, "go"), vec![0xaa, 0xad]);
}

#[test]
fn memory_struct_array_copy_from_storage_normalizes_bytes_fields() {
    let src = r#"contract C {
        struct S { bytes b; }
        S[] arr;
        function src() external returns (bytes memory) {
            arr.push();
            arr[0].b = hex"dead";
            S[] memory m = arr;
            m[0].b[0] = 0xaa;
            return arr[0].b;
        }
        function dst() external returns (bytes memory) {
            arr.push();
            arr[0].b = hex"dead";
            S[] memory m = arr;
            m[0].b[0] = 0xaa;
            return m[0].b;
        }
    }"#;
    assert_eq!(run(src, "src"), vec![0xde, 0xad]);
    assert_eq!(run(src, "dst"), vec![0xaa, 0xad]);
}

#[test]
fn external_struct_parameter_bytes_field_is_writable() {
    let src = r#"contract C {
        struct S { bytes b; }
        function go(S memory s) external pure returns (bytes memory) {
            s.b[0] = 0xaa;
            return s.b;
        }
    }"#;
    let arg = StackItem::array(vec![StackItem::byte_array(vec![0xde, 0xad])]);
    assert_eq!(run_args(src, "go", &[arg]), vec![0xaa, 0xad]);
}

#[test]
fn external_bytes_array_parameter_elements_are_writable() {
    let src = r#"contract C {
        function go(bytes[] memory xs) external pure returns (bytes memory) {
            xs[0][0] = 0xaa;
            return xs[0];
        }
    }"#;
    let arg = StackItem::array(vec![StackItem::byte_array(vec![0xde, 0xad])]);
    assert_eq!(run_args(src, "go", &[arg]), vec![0xaa, 0xad]);
}
