//! Fixed-size arrays whose leaf element type is dynamic (`bytes[2]`,
//! `string[2]`, `bytes[2][2]`, struct fields declared `bytes[2]`) are dynamic
//! ABI types: they take a single head offset word and their tail has NO
//! length prefix — just `dims[0]` element-offset words followed by element
//! tails. Previously `abi.encode` fell back to a malformed runtime encoding
//! and `abi.decode` failed.
use neo_devpack_solidity::cli::compile_contracts;
use neo_devpack_solidity::runtime::types::StackItem;
use neo_devpack_solidity::runtime::{NeoRuntime, RuntimeConfig};

const PRE: &str = "// SPDX-License-Identifier: MIT\npragma solidity ^0.8.19;\n";

fn run(body: &str, method: &str) -> Vec<u8> {
    let src = format!("{PRE}{body}");
    let arts = compile_contracts(&src, false, 2).expect("compile");
    let art = &arts[0];
    let mut rt = NeoRuntime::new(RuntimeConfig::default()).expect("rt");
    let r = rt
        .call_method(&art.bytecode, &art.tokens, &art.manifest, method, &[])
        .expect("call");
    assert!(
        r.success,
        "{method} failed: {:?}",
        r.exception.as_ref().map(|e| &e.message)
    );
    r.return_data
}

fn run_u256(body: &str, method: &str) -> num_bigint::BigInt {
    let mut le = run(body, method);
    le.resize(32, 0);
    num_bigint::BigInt::from_bytes_le(num_bigint::Sign::Plus, &le)
}

#[test]
fn abi_encode_fixed_array_of_bytes_matches_solc() {
    let src = r#"contract C {
        function go() external pure returns (bytes memory) {
            bytes[2] memory a; a[0]=hex"aa"; a[1]=hex"bbcc";
            return abi.encode(a);
        }
    }"#;
    // solc 0.8.30 payload for abi.encode(bytes[2]{hex"aa", hex"bbcc"}):
    //   outer offset 0x20, element offsets [0x40, 0x80], then both byte tails.
    let expected = hex::decode(
        "0000000000000000000000000000000000000000000000000000000000000020\
         0000000000000000000000000000000000000000000000000000000000000040\
         0000000000000000000000000000000000000000000000000000000000000080\
         0000000000000000000000000000000000000000000000000000000000000001\
         aa00000000000000000000000000000000000000000000000000000000000000\
         0000000000000000000000000000000000000000000000000000000000000002\
         bbcc000000000000000000000000000000000000000000000000000000000000",
    )
    .expect("hex");
    assert_eq!(run(src, "go"), expected);
}

#[test]
fn fixed_array_of_dynamic_elements_roundtrips() {
    let src = r#"contract C {
        function bytesArr() external pure returns (bytes memory) {
            bytes[2] memory a; a[0]=hex"aa"; a[1]=hex"bbcc";
            bytes[2] memory b = abi.decode(abi.encode(a), (bytes[2]));
            return bytes.concat(b[0], b[1]);
        }
        function stringArr() external pure returns (bytes memory) {
            string[2] memory a; a[0]="hi"; a[1]="yo";
            string[2] memory b = abi.decode(abi.encode(a), (string[2]));
            return bytes.concat(bytes(b[0]), bytes(b[1]));
        }
        function nested() external pure returns (uint256) {
            bytes[2][2] memory a;
            a[0][0]=hex"aa"; a[0][1]=hex""; a[1][0]=hex"bb"; a[1][1]=hex"ccdd";
            bytes[2][2] memory b = abi.decode(abi.encode(a), (bytes[2][2]));
            return uint256(b[0][0].length) * 1000 + uint256(b[0][1].length) * 100
                + uint256(b[1][0].length) * 10 + uint256(b[1][1].length);
        }
        function tupleMember() external pure returns (uint256) {
            bytes[2] memory a; a[0]=hex"aa"; a[1]=hex"bbcc";
            (uint256 x, bytes[2] memory b) =
                abi.decode(abi.encode(uint256(7), a), (uint256, bytes[2]));
            return x * 10000 + uint256(b[0].length) * 100 + uint256(b[1].length);
        }
    }"#;
    assert_eq!(run(src, "bytesArr"), hex::decode("aabbcc").unwrap());
    assert_eq!(run(src, "stringArr"), b"hiyo".to_vec());
    assert_eq!(run_u256(src, "nested"), num_bigint::BigInt::from(1012));
    assert_eq!(
        run_u256(src, "tupleMember"),
        num_bigint::BigInt::from(70102)
    );
}

#[test]
fn struct_with_fixed_dynamic_array_field_roundtrips() {
    let src = r#"contract C {
        struct S { bytes[2] b; uint256 n; }
        function go() external pure returns (uint256) {
            S memory s;
            s.b[0] = hex"aa";
            s.b[1] = hex"bbcc";
            s.n = 7;
            S memory d = abi.decode(abi.encode(s), (S));
            d.b[0][0] = 0x11;
            return uint256(d.b[0].length) * 10000 + uint256(d.b[1].length) * 100
                + d.n + uint256(uint8(d.b[0][0]));
        }
    }"#;
    // 1*10000 + 2*100 + 7 + 0x11(17) = 10224.
    assert_eq!(run_u256(src, "go"), num_bigint::BigInt::from(10224));
}

#[test]
fn fixed_dynamic_array_expressions_resolve_declared_dims() {
    let expected = hex::decode(
        "0000000000000000000000000000000000000000000000000000000000000020\
         0000000000000000000000000000000000000000000000000000000000000040\
         0000000000000000000000000000000000000000000000000000000000000080\
         0000000000000000000000000000000000000000000000000000000000000001\
         aa00000000000000000000000000000000000000000000000000000000000000\
         0000000000000000000000000000000000000000000000000000000000000002\
         bbcc000000000000000000000000000000000000000000000000000000000000",
    )
    .expect("hex");
    let src = r#"contract C {
        struct S { bytes[2] b; }
        S s;
        function field() external returns (bytes memory) {
            s.b[0] = hex"aa"; s.b[1] = hex"bbcc";
            return abi.encode(s.b);
        }
        function subArray() external pure returns (uint256) {
            bytes[2][2] memory a;
            a[0][0] = hex"aa"; a[0][1] = hex"bbcc";
            bytes memory enc = abi.encode(a[0]);
            bytes[2] memory b = abi.decode(enc, (bytes[2]));
            return uint256(b[0].length) * 100 + uint256(b[1].length);
        }
    }"#;
    assert_eq!(run(src, "field"), expected);
    assert_eq!(run_u256(src, "subArray"), num_bigint::BigInt::from(102));
}

#[test]
fn state_and_mapping_fixed_arrays_encode_like_solc() {
    // A fixed array with a static leaf is a static ABI type: inline words, no
    // offset or length word.
    let static_src = r#"contract C {
        uint256[2] arr;
        function go() external returns (bytes memory) {
            arr[0] = 1; arr[1] = 2;
            return abi.encode(arr);
        }
    }"#;
    let expected_static = hex::decode(
        "0000000000000000000000000000000000000000000000000000000000000001\
         0000000000000000000000000000000000000000000000000000000000000002",
    )
    .expect("hex");
    assert_eq!(run(static_src, "go"), expected_static);

    // State fixed array and mapping fixed-array value with dynamic leaf use
    // the dynamic fixed-array layout (no length prefix).
    let expected_dynamic = hex::decode(
        "0000000000000000000000000000000000000000000000000000000000000020\
         0000000000000000000000000000000000000000000000000000000000000040\
         0000000000000000000000000000000000000000000000000000000000000080\
         0000000000000000000000000000000000000000000000000000000000000001\
         aa00000000000000000000000000000000000000000000000000000000000000\
         0000000000000000000000000000000000000000000000000000000000000002\
         bbcc000000000000000000000000000000000000000000000000000000000000",
    )
    .expect("hex");
    let state_src = r#"contract C {
        bytes[2] arr;
        function go() external returns (bytes memory) {
            arr[0] = hex"aa"; arr[1] = hex"bbcc";
            return abi.encode(arr);
        }
    }"#;
    assert_eq!(run(state_src, "go"), expected_dynamic);
    let mapping_src = r#"contract C {
        mapping(uint256 => bytes[2]) m;
        function go() external returns (bytes memory) {
            m[1][0] = hex"aa"; m[1][1] = hex"bbcc";
            return abi.encode(m[1]);
        }
    }"#;
    assert_eq!(run(mapping_src, "go"), expected_dynamic);
}

#[test]
fn fixed_array_returning_call_keeps_declared_dims_in_encode() {
    let static_src = r#"contract C {
        function makeArr() internal pure returns (uint256[2] memory) {
            uint256[2] memory a; a[0] = 1; a[1] = 2; return a;
        }
        function go() external pure returns (bytes memory) {
            return abi.encode(makeArr());
        }
    }"#;
    let expected_static = hex::decode(
        "0000000000000000000000000000000000000000000000000000000000000001\
         0000000000000000000000000000000000000000000000000000000000000002",
    )
    .expect("hex");
    assert_eq!(run(static_src, "go"), expected_static);

    let dynamic_src = r#"contract C {
        function makeArr() internal pure returns (bytes[2] memory) {
            bytes[2] memory a; a[0] = hex"aa"; a[1] = hex"bb"; return a;
        }
        function go() external pure returns (uint256) {
            bytes memory enc = abi.encode(makeArr());
            bytes[2] memory b = abi.decode(enc, (bytes[2]));
            return uint256(b[0].length) * 100 + uint256(b[1].length);
        }
    }"#;
    assert_eq!(run_u256(dynamic_src, "go"), num_bigint::BigInt::from(101));
}

fn run_args(body: &str, method: &str, args: &[StackItem]) -> Vec<u8> {
    let src = format!("{PRE}{body}");
    let arts = compile_contracts(&src, false, 2).expect("compile");
    let art = &arts[0];
    let mut rt = NeoRuntime::new(RuntimeConfig::default()).expect("rt");
    let r = rt
        .call_method(&art.bytecode, &art.tokens, &art.manifest, method, args)
        .expect("call");
    assert!(
        r.success,
        "{method} failed: {:?}",
        r.exception.as_ref().map(|e| &e.message)
    );
    r.return_data
}

#[test]
fn fixed_dynamic_array_parameters_keep_declared_dims() {
    let src = r#"contract C {
        function enc(bytes[2] memory a) external pure returns (bytes memory) {
            return abi.encode(a);
        }
        function sub(bytes[2][2] memory a) external pure returns (bytes memory) {
            return abi.encode(a[0]);
        }
        function len(bytes[2] calldata a) external pure returns (uint256) {
            return a.length;
        }
    }"#;
    let expected = hex::decode(
        "0000000000000000000000000000000000000000000000000000000000000020\
         0000000000000000000000000000000000000000000000000000000000000040\
         0000000000000000000000000000000000000000000000000000000000000080\
         0000000000000000000000000000000000000000000000000000000000000001\
         aa00000000000000000000000000000000000000000000000000000000000000\
         0000000000000000000000000000000000000000000000000000000000000002\
         bbcc000000000000000000000000000000000000000000000000000000000000",
    )
    .expect("hex");
    let arr = StackItem::array(vec![
        StackItem::byte_array(vec![0xaa]),
        StackItem::byte_array(vec![0xbb, 0xcc]),
    ]);
    assert_eq!(run_args(src, "enc", std::slice::from_ref(&arr)), expected);
    let nested = StackItem::array(vec![arr.clone(), arr.clone()]);
    assert_eq!(run_args(src, "sub", &[nested]), expected);
    let len = run_args(src, "len", &[arr]);
    let mut le = len;
    le.resize(32, 0);
    assert_eq!(
        num_bigint::BigInt::from_bytes_le(num_bigint::Sign::Plus, &le),
        num_bigint::BigInt::from(2)
    );
}

#[test]
fn array_literals_and_fixed_array_of_dynamic_array_encode() {
    let static_src = r#"contract C {
        function go() external pure returns (bytes memory) {
            return abi.encode([uint256(1), 2]);
        }
    }"#;
    let expected_static = hex::decode(
        "0000000000000000000000000000000000000000000000000000000000000001\
         0000000000000000000000000000000000000000000000000000000000000002",
    )
    .expect("hex");
    assert_eq!(run(static_src, "go"), expected_static);

    let bytes_src = r#"contract C {
        function go() external pure returns (bytes memory) {
            bytes memory a = hex"aa"; bytes memory b = hex"bbcc";
            return abi.encode([a, b]);
        }
    }"#;
    let expected_bytes = hex::decode(
        "0000000000000000000000000000000000000000000000000000000000000020\
         0000000000000000000000000000000000000000000000000000000000000040\
         0000000000000000000000000000000000000000000000000000000000000080\
         0000000000000000000000000000000000000000000000000000000000000001\
         aa00000000000000000000000000000000000000000000000000000000000000\
         0000000000000000000000000000000000000000000000000000000000000002\
         bbcc000000000000000000000000000000000000000000000000000000000000",
    )
    .expect("hex");
    assert_eq!(run(bytes_src, "go"), expected_bytes);

    let dyn_src = r#"contract C {
        function encodeOne() external pure returns (bytes memory) {
            uint256[] memory a = new uint256[](1); a[0] = 7;
            return abi.encode([a]);
        }
        function roundtrip() external pure returns (uint256) {
            uint256[][2] memory a;
            a[0] = new uint256[](1); a[0][0] = 7;
            a[1] = new uint256[](2); a[1][0] = 8; a[1][1] = 9;
            uint256[][2] memory b = abi.decode(abi.encode(a), (uint256[][2]));
            return b[0][0] * 10 + b[1][0] + b[1][1];
        }
    }"#;
    let expected_one = hex::decode(
        "0000000000000000000000000000000000000000000000000000000000000020\
         0000000000000000000000000000000000000000000000000000000000000020\
         0000000000000000000000000000000000000000000000000000000000000001\
         0000000000000000000000000000000000000000000000000000000000000007",
    )
    .expect("hex");
    assert_eq!(run(dyn_src, "encodeOne"), expected_one);
    assert_eq!(run_u256(dyn_src, "roundtrip"), num_bigint::BigInt::from(87));
}
