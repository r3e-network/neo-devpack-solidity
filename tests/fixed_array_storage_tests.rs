//! Fixed-size storage arrays reached through mappings (`mapping(K => T[N])`)
//! must behave like fixed arrays: in-range reads/writes use the declared
//! bound, `.length` reports `N`, out-of-range reads panic 0x32, and element
//! `delete` zeroes in place. Previously the bound was only parsed from a
//! trailing `[N]` on the state type string, so the enclosing `mapping(...)`
//! hid it, `.length` read the nonexistent length slot as 0 and in-range
//! accesses panicked.
use neo_devpack_solidity::cli::compile_contracts;
use neo_devpack_solidity::runtime::{NeoRuntime, RuntimeConfig};

fn run_u256(src: &str, method: &str) -> num_bigint::BigInt {
    let arts = compile_contracts(src, false, 2).expect("compile");
    let art = &arts[0];
    let mut rt = NeoRuntime::new(RuntimeConfig::default()).expect("rt");
    let r = rt
        .call_method(&art.bytecode, &art.tokens, &art.manifest, method, &[])
        .expect("call");
    assert!(
        r.success,
        "{method} faulted: {:?}",
        r.exception.as_ref().map(|e| &e.message)
    );
    let mut le = r.return_data.clone();
    le.resize(32, 0);
    num_bigint::BigInt::from_bytes_le(num_bigint::Sign::Plus, &le)
}

fn expect(value: i64) -> num_bigint::BigInt {
    num_bigint::BigInt::from(value)
}

#[test]
fn mapping_fixed_array_read_write_and_length() {
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.20;
contract C {
    mapping(uint256 => uint256[2]) m;
    function len() external returns (uint256) {
        m[1][0] = 7;
        return m[1].length * 100 + m[1][0];
    }
    function rw() external returns (uint256) {
        m[3][1] = 7;
        m[3][0] = 8;
        return m[3][0] * 10 + m[3][1];
    }
}"#;
    assert_eq!(run_u256(src, "len"), expect(207));
    assert_eq!(run_u256(src, "rw"), expect(87));
}

#[test]
fn mapping_fixed_array_out_of_bounds_panics() {
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.20;
contract C {
    mapping(uint256 => uint256[2]) m;
    function oob() external returns (uint256) {
        return m[3][2];
    }
}"#;
    let arts = compile_contracts(src, false, 2).expect("compile");
    let art = &arts[0];
    let mut rt = NeoRuntime::new(RuntimeConfig::default()).expect("rt");
    let r = rt
        .call_method(&art.bytecode, &art.tokens, &art.manifest, "oob", &[])
        .expect("call");
    assert!(
        !r.success,
        "mapping fixed-array index 2 of [2] must panic, got {:?}",
        r.return_data
    );
    let message = format!("{:?}", r.exception);
    assert!(
        message.contains('2') || message.contains("THROW"),
        "expected Panic(0x32), got {message}"
    );
}

#[test]
fn mapping_fixed_array_element_delete_zeros_in_place() {
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.20;
contract C {
    mapping(uint256 => uint256[2]) m;
    function test() external returns (uint256) {
        m[1][0] = 7;
        m[1][1] = 8;
        delete m[1][0];
        return m[1].length * 100 + m[1][0] * 10 + m[1][1];
    }
}"#;
    assert_eq!(run_u256(src, "test"), expect(208));
}

#[test]
fn nested_mapping_fixed_array_length_and_access() {
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.20;
contract C {
    mapping(uint256 => mapping(uint256 => uint256[2])) n;
    function test() external returns (uint256) {
        n[1][2][1] = 9;
        return n[1][2].length * 100 + n[1][2][1];
    }
}"#;
    assert_eq!(run_u256(src, "test"), expect(209));
}

#[test]
fn mapping_struct_fixed_array_field_roundtrips() {
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.20;
contract C {
    struct S { uint256[2] b; uint256 x; }
    mapping(uint256 => S) ms;
    function test() external returns (uint256) {
        ms[1].b[0] = 6;
        ms[1].b[1] = 9;
        ms[1].x = 5;
        return ms[1].b[0] * 100 + ms[1].b[1] * 10 + ms[1].x;
    }
}"#;
    assert_eq!(run_u256(src, "test"), expect(695));
}
