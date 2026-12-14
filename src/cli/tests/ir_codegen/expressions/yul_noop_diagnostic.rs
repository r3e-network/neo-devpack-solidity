// The compatibility no-op warning must name what blocked the block.
//
// "the block contains unsupported Yul" on its own cannot tell a genuine
// lowering gap apart from a block that is unreachable on Neo N3 by
// construction, so the warning reports the first construct the lowering
// rejected plus the call-like builtins the block mentions.

fn no_op_warnings(source: &str) -> Vec<String> {
    let artifacts = compile_contracts(source, false, 0).expect("source should compile");
    artifacts
        .iter()
        .flat_map(|artifact| artifact.warnings.iter())
        .filter(|warning| warning.message.contains("compiled as no-op"))
        .map(|warning| warning.message.clone())
        .collect()
}

fn assert_names_construct(source: &str, function: &str, expected: &[&str]) {
    let warnings = no_op_warnings(source);
    let message = warnings
        .iter()
        .find(|message| message.contains(&format!("in '{function}'")))
        .unwrap_or_else(|| panic!("`{function}` should degrade to a no-op: {warnings:?}"));
    for fragment in expected {
        assert!(
            message.contains(fragment),
            "`{function}` warning should mention {fragment}: {message}"
        );
    }
}

#[test]
fn a_no_op_warning_names_the_first_unsupported_construct() {
    let source = r#"
        pragma solidity ^0.8.19;

        contract Probe {
            function raw(address to, bytes memory data) external returns (bool success) {
                assembly {
                    success := call(gas(), to, 0, add(data, 0x20), mload(data), 0, 0)
                }
            }
        }
    "#;
    assert_names_construct(source, "raw", &["The first unsupported construct is `call`"]);
}

#[test]
fn a_no_op_warning_separates_a_principled_builtin_from_the_first_failure() {
    // `calldatacopy` is the first construct the lowering rejects, but the
    // block is unreachable on Neo N3 regardless: a foreign implementation
    // cannot run against this contract's storage.
    let source = r#"
        pragma solidity ^0.8.19;

        contract Probe {
            address internal immutable i_impl;

            constructor(address impl_) { i_impl = impl_; }

            fallback() external {
                address impl_ = i_impl;
                assembly {
                    calldatacopy(0, 0, calldatasize())
                    let result := delegatecall(gas(), impl_, 0, calldatasize(), 0, 0)
                    returndatacopy(0, 0, returndatasize())
                    switch result
                    case 0 { revert(0, returndatasize()) }
                    default { return(0, returndatasize()) }
                }
            }
        }
    "#;
    assert_names_construct(
        source,
        "fallback",
        &[
            "The first unsupported construct is `calldatacopy`",
            "The block also uses `delegatecall`",
            "has no Neo N3 counterpart",
        ],
    );
}

#[test]
fn a_no_op_warning_does_not_repeat_the_first_construct() {
    // `calldatacopy` merely contains `call` as a substring; the two must not
    // be conflated when deciding what the warning already named.
    let source = r#"
        pragma solidity ^0.8.19;

        contract Probe {
            function rebuild(address to) external returns (bool ok) {
                assembly {
                    let scratch := mload(0x40)
                    calldatacopy(add(scratch, 0x04), 0x04, sub(calldatasize(), 0x04))
                    ok := call(gas(), to, 0, scratch, calldatasize(), 0, 0)
                }
            }
        }
    "#;
    let warnings = no_op_warnings(source);
    let message = warnings
        .iter()
        .find(|message| message.contains("in 'rebuild'"))
        .unwrap_or_else(|| panic!("`rebuild` should degrade to a no-op: {warnings:?}"));
    assert!(
        message.contains("The first unsupported construct is `calldatacopy`"),
        "{message}"
    );
    assert!(
        message.contains("The block also uses `call`"),
        "`call` is a separate construct and must still be reported: {message}"
    );
}

#[test]
fn a_lowered_block_emits_no_construct_detail() {
    // A block that lowers must not gain a diagnostic, and a failed block
    // must not leak its recorded construct into the next one.
    let source = r#"
        pragma solidity ^0.8.19;

        contract Probe {
            function skip(address to, bytes memory data) external returns (bool success) {
                assembly {
                    success := delegatecall(gas(), to, add(data, 0x20), mload(data), 0, 0)
                }
            }

            function lower(uint256 value) external pure returns (uint256 out) {
                assembly {
                    out := add(value, 1)
                }
            }
        }
    "#;
    let warnings = no_op_warnings(source);
    assert!(
        !warnings.iter().any(|message| message.contains("in 'lower'")),
        "a lowered block must emit no no-op warning: {warnings:?}"
    );
    assert_names_construct(source, "skip", &["`delegatecall`"]);
}
