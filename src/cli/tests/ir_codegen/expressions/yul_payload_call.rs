// Opaque Yul CALL over one complete `bytes` operand.
//
// `call(gas, to, value, add(data, 0x20), mload(data), 0, 0)` names a whole
// ABI payload, so the selector is only known at run time. `payload_call`
// dispatches it against the declared method table. The shapes below pin
// which operand sources are accepted and which must still fail closed.

fn payload_call_no_ops(source: &str) -> Vec<String> {
    let artifacts = compile_contracts(source, false, 0).expect("source should compile");
    artifacts
        .iter()
        .flat_map(|artifact| artifact.warnings.iter())
        .filter(|warning| warning.message.contains("compiled as no-op"))
        .filter_map(|warning| {
            let rest = warning.message.split("in '").nth(1)?;
            Some(rest.split('\'').next()?.to_owned())
        })
        .collect()
}

fn assert_payload_lowers(source: &str, expected: &[&str]) {
    let skipped = payload_call_no_ops(source);
    for name in expected {
        assert!(
            !skipped.iter().any(|entry| entry == name),
            "`{name}` should lower, but its assembly block degraded to a no-op: {skipped:?}"
        );
    }
}

fn assert_payload_skipped(source: &str, expected: &[&str]) {
    let skipped = payload_call_no_ops(source);
    for name in expected {
        assert!(
            skipped.iter().any(|entry| entry == name),
            "`{name}` must stay unsupported: {skipped:?}"
        );
    }
}

#[test]
fn a_parameter_payload_call_lowers() {
    // The Chainlink `_callWithExactGas` shape: an explicit gas argument that
    // Neo cannot honour, a parameter receiver and a parameter payload.
    let source = r#"
        pragma solidity ^0.8.20;

        interface IToken {
            function transfer(address to, uint256 amount) external returns (bool);
        }

        contract ParameterPayload {
            function callWithExactGas(uint256 gasAmount, address target, bytes memory data)
                external
                returns (bool success)
            {
                assembly {
                    success := call(gasAmount, target, 0, add(data, 0x20), mload(data), 0, 0)
                }
            }

            function send(address target, address to, uint256 amount) external returns (bool) {
                return callWithExactGas(50000, target, abi.encodeCall(IToken.transfer, (to, amount)));
            }
        }
    "#;

    assert_payload_lowers(source, &["callWithExactGas"]);
}

#[test]
fn a_local_payload_call_lowers() {
    // The OpenZeppelin `ERC2771Forwarder._execute` shape: the receiver, the
    // value and the payload are Solidity locals, not parameters.
    let source = r#"
        pragma solidity ^0.8.20;

        interface IToken {
            function transfer(address to, uint256 amount) external returns (bool);
        }

        contract LocalPayload {
            function execute(address to, uint256 value, bytes memory data)
                external
                returns (bool success)
            {
                address dest = to;
                uint256 amount = value;
                bytes memory payload = data;
                assembly {
                    success := call(gas(), dest, amount, add(payload, 0x20), mload(payload), 0, 0)
                }
            }

            function send(address target, address to, uint256 amount) external returns (bool) {
                return execute(target, 0, abi.encodeCall(IToken.transfer, (to, amount)));
            }
        }
    "#;

    assert_payload_lowers(source, &["execute"]);
}

#[test]
fn a_static_payload_call_lowers() {
    let source = r#"
        pragma solidity ^0.8.20;

        interface IToken {
            function balanceOf(address owner) external view returns (uint256);
        }

        contract StaticPayload {
            function query(address target, bytes memory data) external view returns (bool ok) {
                assembly {
                    ok := staticcall(gas(), target, add(data, 0x20), mload(data), 0, 0)
                }
            }

            function read(address target, address owner) external view returns (bool) {
                return query(target, abi.encodeCall(IToken.balanceOf, (owner)));
            }
        }
    "#;

    assert_payload_lowers(source, &["query"]);
}

#[test]
fn a_yul_local_receiver_stays_unsupported() {
    // A Yul word carries no Solidity type, so it cannot be proven to be an
    // address. Dispatching it would call an unvalidated frame.
    let source = r#"
        pragma solidity ^0.8.20;

        interface IToken {
            function transfer(address to, uint256 amount) external returns (bool);
        }

        contract YulLocalReceiver {
            function execute(address target, bytes memory data) external returns (bool success) {
                assembly {
                    let t := target
                    success := call(gas(), t, 0, add(data, 0x20), mload(data), 0, 0)
                }
            }

            function send(address target, address to, uint256 amount) external returns (bool) {
                return execute(target, abi.encodeCall(IToken.transfer, (to, amount)));
            }
        }
    "#;

    assert_payload_skipped(source, &["execute"]);
}

#[test]
fn a_value_carrying_call_in_a_view_function_stays_unsupported() {
    // A view or pure function cannot transfer value, so the seven-argument
    // form must not reach the dispatch table.
    let source = r#"
        pragma solidity ^0.8.20;

        interface IToken {
            function transfer(address to, uint256 amount) external returns (bool);
        }

        contract ViewValue {
            function execute(address target, uint256 value, bytes memory data)
                external
                view
                returns (bool success)
            {
                assembly {
                    success := call(gas(), target, value, add(data, 0x20), mload(data), 0, 0)
                }
            }

            function send(address target, address to, uint256 amount) external returns (bool) {
                return execute(target, 0, abi.encodeCall(IToken.transfer, (to, amount)));
            }
        }
    "#;

    assert_payload_skipped(source, &["execute"]);
}
