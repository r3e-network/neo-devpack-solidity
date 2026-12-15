//! ABI decoding of Solidity enums validates the variant range like solc
//! 0.8.30: valid variant indices decode, while an index `>= variant_count`
//! reverts with EMPTY returndata (not a `Panic(uint256)` envelope).
//!
//! Covered shapes: direct `(E)`, tuple member `(uint256, E)`, scalar enum
//! struct fields `struct S { E e; uint256 n; }`, and enum fields inside a
//! dynamic struct (`bytes` member) whose tail decoder walks the head/tail.
use neo_devpack_solidity::cli::compile_contracts;
use neo_devpack_solidity::runtime::types::StackItem;
use neo_devpack_solidity::runtime::{NeoRuntime, RuntimeConfig};

struct Outcome {
    success: bool,
    return_data: Vec<u8>,
}

fn call(src: &str, method: &str) -> Outcome {
    call_args(src, method, &[])
}

fn call_args(src: &str, method: &str, args: &[StackItem]) -> Outcome {
    let arts = compile_contracts(src, false, 2).expect("compile");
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

const PRE: &str = "// SPDX-License-Identifier: MIT\npragma solidity ^0.8.19;\n";

fn source(body: &str) -> String {
    format!(
        "{PRE}contract C {{
            enum E {{ A, B, C }}
            struct S {{ E e; uint256 n; }}
            struct D {{ E e; bytes b; }}
            {body}
        }}"
    )
}

fn assert_ok(body: &str, method: &str, expected: u8) {
    let out = call(&source(body), method);
    assert!(
        out.success,
        "{method} must succeed; ret={}",
        hex::encode(&out.return_data)
    );
    let mut le = out.return_data.clone();
    le.resize(32, 0);
    let got = num_bigint::BigInt::from_bytes_le(num_bigint::Sign::Plus, &le);
    assert_eq!(
        got,
        num_bigint::BigInt::from(expected),
        "{method} returned wrong u256"
    );
}

fn assert_empty_revert(body: &str, method: &str, what: &str) {
    let out = call(&source(body), method);
    assert!(!out.success, "{what}: must revert");
    assert!(
        out.return_data.is_empty(),
        "{what}: must revert with empty returndata, got {}",
        hex::encode(&out.return_data)
    );
}

#[test]
fn enum_decode_accepts_in_range_variants() {
    assert_ok(
        r#"function go() external pure returns (uint256) {
            E e = abi.decode(abi.encode(uint256(2)), (E));
            return uint256(e);
        }"#,
        "go",
        2,
    );
    assert_ok(
        r#"function go() external pure returns (uint256) {
            S memory s = abi.decode(abi.encode(uint256(1), uint256(9)), (S));
            return uint256(s.e);
        }"#,
        "go",
        1,
    );
    assert_ok(
        r#"function go() external pure returns (uint256) {
            D memory d = abi.decode(abi.encode(D(2, hex"aa")), (D));
            return uint256(d.e);
        }"#,
        "go",
        2,
    );
}

#[test]
fn enum_decode_rejects_out_of_range_direct_and_tuple() {
    assert_empty_revert(
        r#"function go() external pure returns (uint256) {
            E e = abi.decode(abi.encode(uint256(3)), (E));
            return uint256(e);
        }"#,
        "go",
        "direct enum at variant_count",
    );
    assert_empty_revert(
        r#"function go() external pure returns (uint256) {
            E e = abi.decode(abi.encode(uint256(255)), (E));
            return uint256(e);
        }"#,
        "go",
        "direct enum 255",
    );
    assert_empty_revert(
        r#"function go() external pure returns (uint256) {
            (uint256 a, E e) = abi.decode(abi.encode(uint256(7), uint256(9)), (uint256, E));
            return a + uint256(e);
        }"#,
        "go",
        "tuple enum member",
    );
}

#[test]
fn enum_decode_rejects_out_of_range_struct_fields() {
    assert_empty_revert(
        r#"function go() external pure returns (uint256) {
            S memory s = abi.decode(abi.encode(uint256(3), uint256(1)), (S));
            return uint256(s.e);
        }"#,
        "go",
        "static struct enum field",
    );
    assert_empty_revert(
        r#"function go() external pure returns (uint256) {
            S memory s = abi.decode(abi.encode(uint256(6), uint256(1)), (S));
            return uint256(s.e);
        }"#,
        "go",
        "static struct enum field far out of range",
    );
    assert_empty_revert(
        r#"function go() external pure returns (uint256) {
            D memory d = abi.decode(abi.encode(D(4, hex"aa")), (D));
            return uint256(d.e);
        }"#,
        "go",
        "dynamic struct enum field",
    );
}

#[test]
fn enum_decode_validates_dynamic_and_fixed_enum_arrays() {
    let arrays = r#"
            function dyn() external pure returns (uint256) {
                uint256[] memory raw = new uint256[](2); raw[0]=1; raw[1]=2;
                E[] memory es = abi.decode(abi.encode(raw), (E[]));
                return uint256(es[1]);
            }
            function fix() external pure returns (uint256) {
                uint256[2] memory raw; raw[0]=1; raw[1]=2;
                E[2] memory es = abi.decode(abi.encode(raw), (E[2]));
                return uint256(es[1]);
            }
            function badDyn() external pure returns (uint256) {
                uint256[] memory raw = new uint256[](2); raw[0]=1; raw[1]=5;
                E[] memory es = abi.decode(abi.encode(raw), (E[]));
                return uint256(es[1]);
            }
            function badFix() external pure returns (uint256) {
                uint256[2] memory raw; raw[0]=1; raw[1]=5;
                E[2] memory es = abi.decode(abi.encode(raw), (E[2]));
                return uint256(es[1]);
            }
            function badTuple() external pure returns (uint256) {
                uint256[] memory raw = new uint256[](2); raw[0]=1; raw[1]=5;
                (, E[] memory es) = abi.decode(abi.encode(uint256(9), raw), (uint256, E[]));
                return uint256(es[1]);
            }"#;
    let src = source(arrays);
    let out = call(&src, "dyn");
    assert!(out.success, "dynamic enum array read failed");
    let mut le = out.return_data.clone();
    le.resize(32, 0);
    assert_eq!(
        num_bigint::BigInt::from_bytes_le(num_bigint::Sign::Plus, &le),
        num_bigint::BigInt::from(2)
    );
    let out = call(&src, "fix");
    assert!(out.success, "fixed enum array read failed");
    let mut le = out.return_data.clone();
    le.resize(32, 0);
    assert_eq!(
        num_bigint::BigInt::from_bytes_le(num_bigint::Sign::Plus, &le),
        num_bigint::BigInt::from(2)
    );
    for method in ["badDyn", "badFix", "badTuple"] {
        let out = call(&src, method);
        assert!(
            !out.success,
            "{method}: out-of-range enum array must revert"
        );
        assert!(
            out.return_data.is_empty(),
            "{method}: must revert empty, got {}",
            hex::encode(&out.return_data)
        );
    }
}

#[test]
fn enum_decode_validates_enum_array_struct_fields() {
    let structs = r#"
            function sfixOk() external pure returns (uint256) {
                SA memory s = abi.decode(abi.encode(uint256(1), uint256(2), uint256(9)), (SA));
                return uint256(s.es[1]);
            }
            function sdynOk() external pure returns (uint256) {
                E[] memory es = new E[](2); es[0]=E.A; es[1]=E.B;
                DA memory d0 = DA(es, 9);
                DA memory d = abi.decode(abi.encode(d0), (DA));
                return uint256(d.es[1]);
            }
            function badSfix() external pure returns (uint256) {
                SA memory s = abi.decode(abi.encode(uint256(1), uint256(5), uint256(9)), (SA));
                return uint256(s.es[1]);
            }
            function badSdyn() external pure returns (uint256) {
                E[] memory es = new E[](2); es[0]=E.A; es[1]=E.B;
                DA memory d0 = DA(es, 9);
                bytes memory b = abi.encode(d0);
                b[32 * 5 + 31] = 0x05;
                DA memory d = abi.decode(b, (DA));
                return uint256(d.es[1]);
            }"#;
    let pre = format!(
        "{PRE}contract C {{
            enum E {{ A, B, C }}
            struct SA {{ E[2] es; uint256 n; }}
            struct DA {{ E[] es; uint256 n; }}
            {structs}
        }}"
    );
    let out = call(&pre, "sfixOk");
    assert!(out.success, "struct fixed enum array decode failed");
    let mut le = out.return_data.clone();
    le.resize(32, 0);
    assert_eq!(
        num_bigint::BigInt::from_bytes_le(num_bigint::Sign::Plus, &le),
        num_bigint::BigInt::from(2)
    );
    let out = call(&pre, "sdynOk");
    assert!(out.success, "struct dynamic enum array decode failed");
    let mut le = out.return_data.clone();
    le.resize(32, 0);
    assert_eq!(
        num_bigint::BigInt::from_bytes_le(num_bigint::Sign::Plus, &le),
        num_bigint::BigInt::from(1)
    );
    for method in ["badSfix", "badSdyn"] {
        let out = call(&pre, method);
        assert!(
            !out.success,
            "{method}: out-of-range struct enum array must revert"
        );
        assert!(
            out.return_data.is_empty(),
            "{method}: must revert empty, got {}",
            hex::encode(&out.return_data)
        );
    }
}

#[test]
fn external_enum_parameters_validate_range() {
    let src = source(
        r#"function scalar(E e) external pure returns (uint256) {
                return uint256(e);
            }
            function dyn(E[] memory es) external pure returns (uint256) {
                return uint256(es[1]);
            }
            function fix(E[2] memory es) external pure returns (uint256) {
                return uint256(es[1]);
            }
            function structParam(S memory s) external pure returns (uint256) {
                return uint256(s.e);
            }"#,
    );
    let as_u256 = |data: &[u8]| {
        let mut le = data.to_vec();
        le.resize(32, 0);
        num_bigint::BigInt::from_bytes_le(num_bigint::Sign::Plus, &le)
    };

    let out = call_args(&src, "scalar", &[StackItem::Integer(2)]);
    assert!(out.success, "valid enum arg must succeed");
    assert_eq!(as_u256(&out.return_data), num_bigint::BigInt::from(2));
    for bad in [3i64, 5, 255] {
        let out = call_args(&src, "scalar", &[StackItem::Integer(bad)]);
        assert!(!out.success, "enum arg {bad} must revert");
        assert!(
            out.return_data.is_empty(),
            "enum arg {bad} must revert empty, got {}",
            hex::encode(&out.return_data)
        );
    }

    let good_arr = StackItem::array(vec![StackItem::Integer(1), StackItem::Integer(2)]);
    let out = call_args(&src, "dyn", std::slice::from_ref(&good_arr));
    assert!(out.success, "valid enum array arg must succeed");
    assert_eq!(as_u256(&out.return_data), num_bigint::BigInt::from(2));
    let out = call_args(&src, "fix", std::slice::from_ref(&good_arr));
    assert!(out.success, "valid fixed enum array arg must succeed");
    assert_eq!(as_u256(&out.return_data), num_bigint::BigInt::from(2));

    let bad_arr = StackItem::array(vec![StackItem::Integer(1), StackItem::Integer(5)]);
    for method in ["dyn", "fix"] {
        let out = call_args(&src, method, std::slice::from_ref(&bad_arr));
        assert!(!out.success, "{method}: invalid enum array arg must revert");
        assert!(
            out.return_data.is_empty(),
            "{method}: must revert empty, got {}",
            hex::encode(&out.return_data)
        );
    }

    let good_struct = StackItem::array(vec![StackItem::Integer(1), StackItem::Integer(9)]);
    let out = call_args(&src, "structParam", &[good_struct]);
    assert!(out.success, "valid struct enum field arg must succeed");
    assert_eq!(as_u256(&out.return_data), num_bigint::BigInt::from(1));
    let bad_struct = StackItem::array(vec![StackItem::Integer(5), StackItem::Integer(9)]);
    let out = call_args(&src, "structParam", &[bad_struct]);
    assert!(!out.success, "invalid struct enum field arg must revert");
    assert!(
        out.return_data.is_empty(),
        "struct enum field arg must revert empty, got {}",
        hex::encode(&out.return_data)
    );
}

#[test]
fn enum_decode_validates_nested_enum_arrays() {
    let src = source(
        r#"function nestedDynOk() external pure returns (uint256) {
                uint256[][] memory raw = new uint256[][](2);
                raw[0] = new uint256[](1); raw[0][0] = 1;
                raw[1] = new uint256[](2); raw[1][0] = 2; raw[1][1] = 0;
                E[][] memory es = abi.decode(abi.encode(raw), (E[][]));
                return uint256(es[1][0]);
            }
            function nestedDynBad() external pure returns (uint256) {
                uint256[][] memory raw = new uint256[][](2);
                raw[0] = new uint256[](1); raw[0][0] = 1;
                raw[1] = new uint256[](2); raw[1][0] = 2; raw[1][1] = 5;
                E[][] memory es = abi.decode(abi.encode(raw), (E[][]));
                return uint256(es[1][1]);
            }
            function nestedFixOk() external pure returns (uint256) {
                uint256[2][2] memory raw; raw[0][0]=1; raw[0][1]=2; raw[1][0]=1; raw[1][1]=2;
                E[2][2] memory es = abi.decode(abi.encode(raw), (E[2][2]));
                return uint256(es[1][1]);
            }
            function nestedFixBad() external pure returns (uint256) {
                uint256[2][2] memory raw; raw[0][0]=1; raw[0][1]=2; raw[1][0]=1; raw[1][1]=5;
                E[2][2] memory es = abi.decode(abi.encode(raw), (E[2][2]));
                return uint256(es[1][1]);
            }"#,
    );
    for method in ["nestedDynOk", "nestedFixOk"] {
        let out = call(&src, method);
        assert!(out.success, "{method}: valid nested enum array must decode");
        let mut le = out.return_data.clone();
        le.resize(32, 0);
        assert_eq!(
            num_bigint::BigInt::from_bytes_le(num_bigint::Sign::Plus, &le),
            num_bigint::BigInt::from(2)
        );
    }
    for method in ["nestedDynBad", "nestedFixBad"] {
        let out = call(&src, method);
        assert!(
            !out.success,
            "{method}: invalid nested enum array must revert"
        );
        assert!(
            out.return_data.is_empty(),
            "{method}: must revert empty, got {}",
            hex::encode(&out.return_data)
        );
    }
}

#[test]
fn external_struct_array_and_nested_struct_enum_parameters_validate() {
    let src = format!(
        "{PRE}contract C {{
            enum E {{ A, B, C }}
            struct S {{ E e; uint256 n; }}
            struct Inner {{ E e; }}
            struct Outer {{ Inner inner; uint256 n; }}
            function arr(S[] memory ss) external pure returns (uint256) {{
                return uint256(ss[1].e);
            }}
            function fixarr(S[2] memory ss) external pure returns (uint256) {{
                return uint256(ss[1].e);
            }}
            function outer(Outer memory o) external pure returns (uint256) {{
                return uint256(o.inner.e);
            }}
        }}"
    );
    let s = |e: i64, n: i64| StackItem::array(vec![StackItem::Integer(e), StackItem::Integer(n)]);
    let as_u256 = |data: &[u8]| {
        let mut le = data.to_vec();
        le.resize(32, 0);
        num_bigint::BigInt::from_bytes_le(num_bigint::Sign::Plus, &le)
    };

    for method in ["arr", "fixarr"] {
        let good = StackItem::array(vec![s(1, 5), s(2, 6)]);
        let out = call_args(&src, method, &[good]);
        assert!(out.success, "{method}: valid struct array must succeed");
        assert_eq!(as_u256(&out.return_data), num_bigint::BigInt::from(2));

        let bad = StackItem::array(vec![s(1, 5), s(5, 6)]);
        let out = call_args(&src, method, &[bad]);
        assert!(
            !out.success,
            "{method}: invalid enum field in struct array must revert"
        );
        assert!(
            out.return_data.is_empty(),
            "{method}: must revert empty, got {}",
            hex::encode(&out.return_data)
        );
    }

    let good_outer = StackItem::array(vec![
        StackItem::array(vec![StackItem::Integer(2)]),
        StackItem::Integer(9),
    ]);
    let out = call_args(&src, "outer", &[good_outer]);
    assert!(
        out.success,
        "nested struct param with valid enum must succeed"
    );
    assert_eq!(as_u256(&out.return_data), num_bigint::BigInt::from(2));

    let bad_outer = StackItem::array(vec![
        StackItem::array(vec![StackItem::Integer(5)]),
        StackItem::Integer(9),
    ]);
    let out = call_args(&src, "outer", &[bad_outer]);
    assert!(
        !out.success,
        "nested struct param with invalid enum must revert"
    );
    assert!(
        out.return_data.is_empty(),
        "nested struct must revert empty, got {}",
        hex::encode(&out.return_data)
    );
}
