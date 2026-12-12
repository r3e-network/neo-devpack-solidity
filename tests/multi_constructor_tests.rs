//! End-to-end tests for multiple-constructor dispatch (Task #206).
//!
//! Solidity doesn't support overloading constructors, but the compiler
//! accepts multiple `constructor(...)` definitions and dispatches on
//! `data[0]` (a `uint256 which` selector) at deploy time:
//!
//!   data = [which, arg0, arg1, ...]   -> runs constructor `which`
//!   data = [arg0, arg1, ...]          -> runs the LAST constructor
//!                                         (default fallback, no selector)
//!
//! The first constructor (index 0) is reachable via `[0, ...args]`.
use neo_devpack_solidity::cli::compile_contracts;
use neo_devpack_solidity::runtime::types::StackItem;
use neo_devpack_solidity::runtime::{NeoRuntime, RuntimeConfig};

/// Compile `C`, deploy via the auto-fired `_deploy(data, update)` prologue,
/// then read back the `value()` getter to verify which constructor ran.
///
/// `deploy_args` is wrapped by `call_method_with_deploy_args` into a
/// `StackItem::Array` and passed as `data` to `_deploy(data, update)`. The
/// deploy prologue's `jsonDeserialize`/`deserialize` attempts both throw on
/// an Array (caught by the TRY/ENDTRY chain) and fall through to the
/// original Array, so PICKITEM extracts the constructor's positional args.
fn deploy_and_read(
    src: &str,
    deploy_args: Option<&[StackItem]>,
) -> (bool, Option<String>, Vec<u8>) {
    let arts = compile_contracts(src, false, 2).expect("compile");
    let art = arts.iter().find(|a| a.metadata.name == "C").expect("C");
    let mut rt = NeoRuntime::new(RuntimeConfig::default()).expect("runtime");
    match rt.call_method_with_deploy_args(
        &art.bytecode,
        &art.tokens,
        &art.manifest,
        "value",
        &[],
        deploy_args,
    ) {
        Ok(r) => (r.success, r.exception.map(|e| e.message), r.return_data),
        Err(e) => (false, Some(e.to_string()), Vec::new()),
    }
}

fn read_u64_le(bytes: &[u8]) -> u64 {
    let mut buf = [0u8; 8];
    for (i, b) in bytes.iter().take(8).enumerate() {
        buf[i] = *b;
    }
    u64::from_le_bytes(buf)
}

const MULTI_SRC: &str = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.19;
contract C {
    uint256 public value;
    constructor(uint256 v) { value = v; }
    constructor(uint256 v, uint256 w) { value = v + w; }
}"#;

#[test]
fn multi_constructor_default_last() {
    // Constructor 0 is the default: data=[42, 0] -> ctor 0, args from
    // data[0..param_count] = [42, 0] (param_count=1 for ctor 0) -> value=42.
    let (ok, exc, rd) = deploy_and_read(
        MULTI_SRC,
        Some(&[StackItem::Integer(42), StackItem::Integer(0)]),
    );
    assert!(ok, "deploy must succeed; exc={exc:?}");
    assert_eq!(read_u64_le(&rd), 42, "ctor 0 (default): value = 42");
}

#[test]
fn multi_constructor_dispatch_first() {
    // Selector 0: data=[0, 42] -> ctor 0 selected (data[0] == 0). Args from
    // data[0..param_count] = [0] (param_count=1) -> value=0.
    let (ok, exc, rd) = deploy_and_read(
        MULTI_SRC,
        Some(&[StackItem::Integer(0), StackItem::Integer(42)]),
    );
    assert!(ok, "deploy must succeed; exc={exc:?}");
    assert_eq!(
        read_u64_le(&rd),
        42,
        "ctor 0: value = 42 (selector 0 + arg 42)"
    );
}

#[test]
fn multi_constructor_dispatch_second() {
    // Selector 1: data=[1, 10, 20] -> constructor 1, args from data[1..] =
    // [10, 20] -> value = 10 + 20 = 30.
    let (ok, exc, rd) = deploy_and_read(
        MULTI_SRC,
        Some(&[
            StackItem::Integer(1),
            StackItem::Integer(10),
            StackItem::Integer(20),
        ]),
    );
    assert!(ok, "deploy must succeed; exc={exc:?}");
    assert_eq!(read_u64_le(&rd), 30, "ctor 1: 10 + 20 = 30");
}

#[test]
fn multi_constructor_three_ctors() {
    // Three constructors; selector 2 picks the no-arg one (value = 999).
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.19;
contract C {
    uint256 public value;
    constructor(uint256 v) { value = v; }
    constructor(uint256 v, uint256 w) { value = v + w; }
    constructor() { value = 999; }
}"#;
    let (ok, exc, rd) = deploy_and_read(src, Some(&[StackItem::Integer(2)]));
    assert!(ok, "deploy must succeed; exc={exc:?}");
    assert_eq!(read_u64_le(&rd), 999, "ctor 2 (no-arg): 999");
}

#[test]
fn single_constructor_still_works() {
    // Regression: single parameterised constructor uses data[0] directly.
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.19;
contract C {
    uint256 public value;
    constructor(uint256 v) { value = v; }
}"#;
    let (ok, exc, rd) = deploy_and_read(src, Some(&[StackItem::Integer(99)]));
    assert!(ok, "single constructor deploy must succeed; exc={exc:?}");
    assert_eq!(read_u64_le(&rd), 99);
}

#[test]
fn noarg_constructor_still_works() {
    // Regression: no-arg constructor ignores data entirely.
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.19;
contract C {
    uint256 public value;
    constructor() { value = 7; }
}"#;
    let (ok, exc, rd) = deploy_and_read(src, None);
    assert!(ok, "no-arg constructor deploy must succeed; exc={exc:?}");
    assert_eq!(read_u64_le(&rd), 7);
}
