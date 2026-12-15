//! `delete` on memory values must match solc: a fixed-size array is zeroed in
//! place (its length is a compile-time constant and stays), while a dynamic
//! memory array becomes empty. Previously every local `delete` stored an empty
//! `NEWARRAY 0`, so reading any element of a deleted fixed array faulted.
use neo_devpack_solidity::cli::compile_contracts;
use neo_devpack_solidity::runtime::{NeoRuntime, RuntimeConfig};

fn run_u256(src: &str, selector: &str) -> num_bigint::BigInt {
    let arts = compile_contracts(src, false, 2).expect("compile");
    let art = &arts[0];
    let mut rt = NeoRuntime::new(RuntimeConfig::default()).expect("rt");
    let r = rt
        .call_method(&art.bytecode, &art.tokens, &art.manifest, selector, &[])
        .expect("call");
    assert!(
        r.success,
        "{selector} faulted: {:?}",
        r.exception.as_ref().map(|e| &e.message)
    );
    let mut le = r.return_data.clone();
    le.resize(32, 0);
    num_bigint::BigInt::from_bytes_le(num_bigint::Sign::Plus, &le)
}

fn expect_u256(value: i64) -> num_bigint::BigInt {
    num_bigint::BigInt::from(value)
}

#[test]
fn delete_local_fixed_array_zeroes_elements_and_keeps_length() {
    // solc 0.8.30: (0, 0, 2)
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.20;
contract C {
    function test() external pure returns (uint256) {
        uint256[2] memory a;
        a[0] = 1;
        a[1] = 2;
        delete a;
        return a[0] * 10000 + a[1] * 100 + a.length;
    }
}"#;
    assert_eq!(run_u256(src, "test"), expect_u256(2));
}

#[test]
fn delete_struct_fixed_array_field_keeps_shape() {
    // solc 0.8.30: b becomes (0, 0) with length 2; x untouched -> 9
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.20;
contract C {
    struct S { uint256[2] b; uint256 x; }
    function test() external pure returns (uint256) {
        S memory s;
        s.b[0] = 3;
        s.b[1] = 4;
        s.x = 9;
        delete s.b;
        return s.b[0] * 10000 + s.b[1] * 100 + s.x;
    }
}"#;
    assert_eq!(run_u256(src, "test"), expect_u256(9));
}

#[test]
fn delete_fixed_array_element_zeroes_inner_array_in_place() {
    // solc 0.8.30: a[0] = [0, 0], a[1][1] = 2, length 2 -> 0 + 200 + 2 = 202
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.20;
contract C {
    function test() external pure returns (uint256) {
        uint256[2][2] memory a;
        a[0][0] = 1;
        a[1][1] = 2;
        delete a[0];
        return a[0][0] * 10000 + a[1][1] * 100 + a.length;
    }
}"#;
    assert_eq!(run_u256(src, "test"), expect_u256(202));
}

#[test]
fn delete_local_dynamic_array_becomes_empty() {
    // solc 0.8.30: length 0 after delete
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.20;
contract C {
    function test() external pure returns (uint256) {
        uint256[] memory d = new uint256[](3);
        d[0] = 1;
        delete d;
        return d.length;
    }
}"#;
    assert_eq!(run_u256(src, "test"), expect_u256(0));
}
