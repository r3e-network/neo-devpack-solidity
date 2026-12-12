//! End-to-end regression guards for user-defined operators
//! (`using { f as <op> } for T`, Solidity 0.8.19+).
//!
//! `a + b` must lower to `add(a, b)` (the bound function) when the operand's
//! user-defined value type matches a binding — not run raw arithmetic on the
//! underlying int256/uint256 representation.
use neo_devpack_solidity::cli::compile_contracts;
use neo_devpack_solidity::runtime::types::StackItem;
use neo_devpack_solidity::runtime::{NeoRuntime, RuntimeConfig};

fn run(src: &str, method: &str, args: &[StackItem]) -> Vec<u8> {
    let arts = compile_contracts(src, false, 2).expect("compile");
    let art = arts
        .iter()
        .find(|a| a.metadata.name == "C")
        .expect("contract C");
    let mut rt = NeoRuntime::new(RuntimeConfig::default()).expect("runtime");
    let res = rt
        .call_method(&art.bytecode, &art.tokens, &art.manifest, method, args)
        .expect("call");
    assert!(
        res.success,
        "{method} must succeed; exc={:?}",
        res.exception
    );
    res.return_data
}

fn int(v: i64) -> StackItem {
    StackItem::Integer(v)
}

#[test]
fn udo_add_int_via_bound_function() {
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.19;
type Int is int256;
using {addI as +} for Int global;
function addI(Int a, Int b) pure returns (Int) { return Int.wrap(Int.unwrap(a) + Int.unwrap(b)); }
contract C {
    function f(Int a, Int b) external pure returns (Int) { return a + b; }
}"#;
    let rd = run(src, "f", &[int(3), int(4)]);
    // addI(3,4) == 7
    let v: i64 = i64::from_le_bytes(rd[..8].try_into().unwrap());
    assert_eq!(
        v, 7,
        "`a + b` must dispatch to addI(a,b), not raw int256 add"
    );
}

#[test]
fn udo_eq_int_returns_bool() {
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.19;
type Int is int256;
using {eqI as ==} for Int global;
function eqI(Int a, Int b) pure returns (bool) { return Int.unwrap(a) == Int.unwrap(b); }
contract C {
    function f(Int a, Int b) external pure returns (bool) { return a == b; }
}"#;
    // equal
    let rd = run(src, "f", &[int(5), int(5)]);
    assert_eq!(rd, vec![1], "`a == b` must dispatch to eqI and return true");
    // not equal
    let rd = run(src, "f", &[int(5), int(6)]);
    assert_eq!(
        rd,
        vec![0],
        "`a == b` must dispatch to eqI and return false"
    );
}

// Bind `*` to a function that ADDS: raw 2*3=6, bound mulI(2,3)=2+3=5.
// Expect 5 -> dispatch happened (not raw multiply).
#[test]
fn udo_mul_dispatches_not_raw_multiply() {
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.19;
type Int is int256;
using {mulI as *} for Int global;
function mulI(Int a, Int b) pure returns (Int) { return Int.wrap(Int.unwrap(a) + Int.unwrap(b)); }
contract C {
    function f(Int a, Int b) external pure returns (Int) { return a * b; }
}"#;
    let rd = run(src, "f", &[int(2), int(3)]);
    let v: i64 = i64::from_le_bytes(rd[..8].try_into().unwrap());
    assert_eq!(
        v, 5,
        "`a * b` must dispatch to mulI(a,b)=5, not raw multiply=6"
    );
}

#[test]
fn udo_parenthesized_unwrap_uses_builtin_addition() {
    let src = r#"pragma solidity ^0.8.24;
type Int is int256;
using {sum as +} for Int global;
function sum(Int a, Int b) pure returns (Int) {
    return Int.wrap((Int.unwrap(a)) + (Int.unwrap(b)) - 1);
}
contract C {
    function f(Int a, Int b) external pure returns (Int) { return a + b; }
}"#;
    let rd = run(src, "f", &[int(9), int(3)]);
    assert_eq!(i64::from_le_bytes(rd[..8].try_into().unwrap()), 11);
}
