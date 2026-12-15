//! Zero-argument storage array `.push()` yields a storage reference to the
//! newly appended element in Solidity: `arr.push() = v`, `arr.push().field = v`,
//! `arr.push()[i] = v`, compound/`++`/`--` forms, and reads through it are all
//! valid. Previously the push call lowering returned a throwaway Boolean, so
//! assignments to it were dropped (silently reading 0), direct assignment hit
//! an out-of-bounds slot, and zero-arg `.push()` through a storage reference
//! (`m[k].push()`) failed to compile.
use neo_devpack_solidity::cli::compile_contracts;
use neo_devpack_solidity::runtime::{NeoRuntime, RuntimeConfig};

const PRE: &str = "// SPDX-License-Identifier: MIT\npragma solidity ^0.8.20;\n";

fn run(src: &str, method: &str) -> Vec<u8> {
    let arts = compile_contracts(&format!("{PRE}{src}"), false, 2).expect("compile");
    let art = &arts[0];
    let mut rt = NeoRuntime::new(RuntimeConfig::default()).expect("rt");
    let r = rt
        .call_method(&art.bytecode, &art.tokens, &art.manifest, method, &[])
        .expect("call");
    assert!(
        r.success,
        "{method} must succeed; exc={:?}",
        r.exception.as_ref().map(|e| &e.message)
    );
    r.return_data
}

fn le_u64(bytes: &[u8]) -> u64 {
    bytes
        .iter()
        .take(8)
        .enumerate()
        .fold(0u64, |acc, (i, &b)| acc | ((b as u64) << (8 * i)))
}

#[test]
fn zero_arg_push_on_storage_reference_arrays() {
    let src = r#"contract C {
        mapping(uint256 => uint256[]) m;
        function len() external returns (uint256) { m[1].push(); return m[1].length; }
        function write() external returns (uint256) { m[1].push(); m[1][0] = 9; return m[1][0]; }
    }"#;
    assert_eq!(le_u64(&run(src, "len")), 1);
    assert_eq!(le_u64(&run(src, "write")), 9);
}

#[test]
fn push_lvalue_values_land_in_appended_elements() {
    let src = r#"contract C {
        struct S { uint256 x; }
        S[] arr;
        uint256[] nums;
        function structField() external returns (uint256) {
            arr.push().x = 7;
            return arr[0].x;
        }
        function scalar() external returns (uint256) {
            nums.push() = 5;
            return nums[0];
        }
        function compound() external returns (uint256) {
            nums.push() += 3;
            return nums[0];
        }
        function readBack() external returns (uint256) {
            arr.push().x = 7;
            uint256 next = arr.push().x;
            return arr[0].x * 10 + next;
        }
        function sequence() external returns (uint256) {
            nums.push();
            nums.push() = 5;
            nums.push();
            nums[2] = 6;
            return nums[0] * 100 + nums[1] * 10 + nums[2];
        }
        function incDec() external returns (uint256) {
            nums.push();
            nums[0]++;
            nums.push() = 5;
            nums[1]--;
            return nums[0] * 10 + nums[1];
        }
    }"#;
    assert_eq!(le_u64(&run(src, "structField")), 7);
    assert_eq!(le_u64(&run(src, "scalar")), 5);
    assert_eq!(le_u64(&run(src, "compound")), 3);
    assert_eq!(le_u64(&run(src, "readBack")), 70);
    assert_eq!(le_u64(&run(src, "sequence")), 56);
    assert_eq!(le_u64(&run(src, "incDec")), 14);
}

#[test]
fn push_lvalue_through_storage_references() {
    let src = r#"contract C {
        struct S { uint256 x; }
        mapping(uint256 => S[]) m;
        struct W { S[] arr; }
        W w;
        mapping(uint256 => mapping(uint256 => S[])) mm;

        function mapValue() external returns (uint256) {
            m[1].push().x = 7;
            return m[1][0].x;
        }
        function structField() external returns (uint256) {
            w.arr.push().x = 7;
            return w.arr[0].x;
        }
        function nestedMapping() external returns (uint256) {
            mm[1][2].push().x = 7;
            return mm[1][2][0].x;
        }
        function fieldCompound() external returns (uint256) {
            w.arr.push().x = 4;
            w.arr[0].x += 3;
            w.arr.push().x += 9;
            return w.arr[0].x * 100 + w.arr[1].x;
        }
    }"#;
    assert_eq!(le_u64(&run(src, "mapValue")), 7);
    assert_eq!(le_u64(&run(src, "structField")), 7);
    assert_eq!(le_u64(&run(src, "nestedMapping")), 7);
    assert_eq!(le_u64(&run(src, "fieldCompound")), 709);
}

#[test]
fn nested_array_push_lvalue_and_bytesn_canonicalization() {
    let src = r#"contract C {
        uint256[][] m;
        bytes2[] raw;
        mapping(uint256 => bytes2[]) mr;

        function nestedFirst() external returns (uint256) {
            m.push().push() = 5;
            return m.length * 100 + m[0][0];
        }
        function nestedSecond() external returns (uint256) {
            m.push();
            m.push().push() = 5;
            return m.length * 100 + m[1][0];
        }
        function bytesnElement() external returns (bytes2) {
            raw.push() = 0x0102;
            return raw[0];
        }
        function bytesnReferenceLiteral() external returns (bytes2) {
            mr[1].push(0x0102);
            return mr[1][0];
        }
    }"#;
    assert_eq!(le_u64(&run(src, "nestedFirst")), 105);
    assert_eq!(le_u64(&run(src, "nestedSecond")), 205);
    assert_eq!(run(src, "bytesnElement"), vec![0x01, 0x02]);
    assert_eq!(run(src, "bytesnReferenceLiteral"), vec![0x01, 0x02]);
}
