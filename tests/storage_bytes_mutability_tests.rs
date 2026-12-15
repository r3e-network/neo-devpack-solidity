//! Storage `bytes` is a single immutable NeoVM `ByteString` slot, so every
//! mutation (`.push`/`.pop`, element write, compound-assign element write,
//! `delete b[i]`) must be a read-modify-write through the resolved storage
//! reference. These tests cover the generalized reference shapes: mapping
//! values, mapping-of-mapping values (with a side-effecting key evaluated
//! once), struct fields, array elements, and `bytes storage` aliases.
use neo_devpack_solidity::cli::compile_contracts;
use neo_devpack_solidity::runtime::types::StackItem;
use neo_devpack_solidity::runtime::{NeoRuntime, RuntimeConfig};

const PRE: &str = "// SPDX-License-Identifier: MIT\npragma solidity ^0.8.19;\n";

struct Call {
    success: bool,
    return_data: Vec<u8>,
}

fn call_with(
    art: &neo_devpack_solidity::cli::CompilationArtifacts,
    rt: &mut NeoRuntime,
    method: &str,
    args: &[StackItem],
) -> Call {
    let r = rt
        .call_method(&art.bytecode, &art.tokens, &art.manifest, method, args)
        .expect("call");
    Call {
        success: r.success,
        return_data: r.return_data,
    }
}

fn run_ok(src: &str, method: &str) -> Vec<u8> {
    let arts = compile_contracts(&format!("{PRE}{src}"), false, 2).expect("compile");
    let art = &arts[0];
    let mut rt = NeoRuntime::new(RuntimeConfig::default()).expect("rt");
    let out = call_with(art, &mut rt, method, &[]);
    assert!(
        out.success,
        "{method} must succeed; ret={}",
        hex::encode(&out.return_data)
    );
    out.return_data
}

#[test]
fn storage_mapping_bytes_element_write_push_pop() {
    let src = r#"contract C {
        mapping(uint256 => bytes) m;
        function go() external returns (bytes memory) {
            m[1] = hex"010203";
            m[1][1] = 0xaa;
            m[1].push(0x04);
            m[2] = hex"aabb";
            m[2].pop();
            return m[1];
        }
    }"#;
    assert_eq!(run_ok(src, "go"), vec![0x01, 0xaa, 0x03, 0x04]);
}

#[test]
fn storage_bytes_element_compound_and_delete() {
    let src = r#"contract C {
        bytes b;
        function go() external returns (bytes memory) {
            b = hex"010203";
            b[1] |= 0x80;
            b[0] <<= 4;
            delete b[2];
            b[1] &= 0x0f;
            return b;
        }
    }"#;
    assert_eq!(run_ok(src, "go"), vec![0x10, 0x02, 0x00]);
}

#[test]
fn storage_struct_field_bytes_and_alias_mutation() {
    let src = r#"contract C {
        struct S { bytes b; }
        S s;
        function go() external returns (bytes memory) {
            s.b = hex"010203";
            s.b[1] = 0xaa;
            bytes storage p = s.b;
            p[0] = 0xbb;
            p.push(0x04);
            p.pop();
            return s.b;
        }
    }"#;
    assert_eq!(run_ok(src, "go"), vec![0xbb, 0xaa, 0x03]);
}

#[test]
fn storage_array_element_bytes_mutation() {
    let src = r#"contract C {
        bytes[2] arr;
        function go() external returns (bytes memory) {
            arr[0] = hex"010203";
            arr[0][1] = 0xaa;
            arr[0].push(0x04);
            return arr[0];
        }
    }"#;
    assert_eq!(run_ok(src, "go"), vec![0x01, 0xaa, 0x03, 0x04]);
}

#[test]
fn nested_mapping_bytes_write_evaluates_side_effecting_key_once() {
    let src = r#"contract C {
        mapping(uint256 => mapping(uint256 => bytes)) mm;
        uint256 public calls;
        function key() internal returns (uint256) { calls += 1; return 1; }
        function go() external returns (bytes memory) {
            mm[1][2] = hex"010203";
            mm[key()][2][0] = 0xaa;
            return mm[1][2];
        }
        function count() external view returns (uint256) { return calls; }
    }"#;
    let arts = compile_contracts(&format!("{PRE}{src}"), false, 2).expect("compile");
    let art = &arts[0];
    let mut rt = NeoRuntime::new(RuntimeConfig::default()).expect("rt");
    let out = call_with(art, &mut rt, "go", &[]);
    assert!(out.success, "go must succeed");
    assert_eq!(out.return_data, vec![0xaa, 0x02, 0x03]);
    let count = call_with(art, &mut rt, "count", &[]);
    assert!(count.success, "count must succeed");
    assert_eq!(
        count.return_data.first().copied(),
        Some(1),
        "the side-effecting key expression must evaluate exactly once across load/store"
    );
}

#[test]
fn storage_bytes_element_write_out_of_bounds_reverts() {
    let src = r#"contract C {
        bytes b;
        function go() external {
            b = hex"0102";
            b[2] = 0xaa;
        }
    }"#;
    let arts = compile_contracts(&format!("{PRE}{src}"), false, 2).expect("compile");
    let art = &arts[0];
    let mut rt = NeoRuntime::new(RuntimeConfig::default()).expect("rt");
    let out = call_with(art, &mut rt, "go", &[]);
    assert!(
        !out.success,
        "writing past the storage bytes length must revert"
    );
}

#[test]
fn storage_string_bytes_cast_is_a_mutable_storage_reference() {
    let src = r#"contract C {
        struct S { string s; }
        S st;
        mapping(uint256 => string) m;
        string top;

        function elementWrite() external returns (bytes memory) {
            top = "abc";
            bytes(top)[1] = 0x58;
            return bytes(top);
        }
        function aliasPush() external returns (bytes memory) {
            top = "abc";
            bytes storage b = bytes(top);
            b.push(0x64);
            return bytes(top);
        }
        function directPush() external returns (bytes memory) {
            top = "abc";
            bytes(top).push(0x64);
            return bytes(top);
        }
        function directPop() external returns (bytes memory) {
            top = "abc";
            bytes(top).pop();
            return bytes(top);
        }
        function structField() external returns (bytes memory) {
            st.s = "abc";
            bytes(st.s)[0] = 0x58;
            return bytes(st.s);
        }
        function mappingValue() external returns (bytes memory) {
            m[1] = "abc";
            bytes(m[1])[2] = 0x58;
            return bytes(m[1]);
        }
    }"#;
    assert_eq!(run_ok(src, "elementWrite"), vec![0x61, 0x58, 0x63]);
    assert_eq!(run_ok(src, "aliasPush"), b"abcd".to_vec());
    assert_eq!(run_ok(src, "directPush"), b"abcd".to_vec());
    assert_eq!(run_ok(src, "directPop"), b"ab".to_vec());
    assert_eq!(run_ok(src, "structField"), vec![0x58, 0x62, 0x63]);
    assert_eq!(run_ok(src, "mappingValue"), vec![0x61, 0x62, 0x58]);
}

#[test]
fn storage_bytes_to_string_cast_alias_reads_same_slot() {
    let src = r#"contract C {
        bytes b;
        function len() external returns (uint256) {
            b = hex"6162";
            string storage s = string(b);
            return bytes(s).length;
        }
        function sameSlot() external returns (bytes memory) {
            b = hex"6162";
            string storage s = string(b);
            b[0] = 0x58;
            return bytes(s);
        }
    }"#;
    let arts = compile_contracts(&format!("{PRE}{src}"), false, 2).expect("compile");
    let art = &arts[0];
    let mut rt = NeoRuntime::new(RuntimeConfig::default()).expect("rt");
    let out = call_with(art, &mut rt, "len", &[]);
    assert!(out.success, "len failed");
    assert_eq!(out.return_data, vec![2, 0, 0, 0, 0, 0, 0, 0]);
    let out = call_with(art, &mut rt, "sameSlot", &[]);
    assert!(out.success, "sameSlot failed");
    assert_eq!(out.return_data, vec![0x58, 0x62]);
}
