// Self-delegating `delegatecall` / `callcode` lowering.
//
// These pin the shape described in `ir_expressions::calls::self_delegate`:
// a runtime self-check, a per-selector dispatch table built from the current
// contract's own external methods, one `TRY` per entry so a reverting
// sub-call becomes `(false, revertData)`, and a single `ABORTMSG` that still
// traps a non-self target.

/// Collect every instruction of one lowered function.
fn lowered(name: &str, source: &str) -> Vec<ir::Instruction> {
    let metadata = analyse_source(source).expect("analysis failed");
    let module = ir::Module::from_contract(&metadata).expect("IR lowering failed");
    module
        .functions
        .iter()
        .find(|function| function.name == name)
        .unwrap_or_else(|| panic!("expected a `{name}` function"))
        .basic_blocks
        .iter()
        .flat_map(|block| block.instructions.iter().cloned())
        .collect()
}

fn count_abort_msg(instrs: &[ir::Instruction]) -> usize {
    instrs
        .iter()
        .filter(|instr| matches!(instr, ir::Instruction::AbortMsg))
        .count()
}

fn has_executing_script_hash(instrs: &[ir::Instruction]) -> bool {
    instrs.iter().any(|instr| {
        matches!(
            instr,
            ir::Instruction::CallBuiltin {
                builtin: ir::BuiltinCall::Syscall(name),
                arg_count: 0,
            } if name == "System.Runtime.GetExecutingScriptHash"
        )
    })
}

fn count_try(instrs: &[ir::Instruction]) -> usize {
    instrs
        .iter()
        .filter(|instr| matches!(instr, ir::Instruction::Try { .. }))
        .count()
}

#[test]
fn self_delegate_dispatches_in_the_same_frame() {
    let source = r#"
    pragma solidity ^0.8.20;

    contract SelfDelegate {
        uint256 public value;

        function bump(uint256 n) external returns (uint256) {
            value += n;
            return value;
        }

        function batch(address target, bytes calldata data)
            external
            returns (bool ok, bytes memory ret)
        {
            (ok, ret) = target.delegatecall(data);
        }
    }
    "#;

    let instrs = lowered("batch", source);

    assert!(
        has_executing_script_hash(&instrs),
        "the self-check must compare the target against the executing script hash"
    );
    assert_eq!(
        count_abort_msg(&instrs),
        1,
        "only the non-self branch may trap; the self branch must dispatch"
    );
    assert!(
        count_try(&instrs) >= 2,
        "each dispatchable own method needs its own TRY, got {}",
        count_try(&instrs)
    );
    assert!(
        instrs.iter().any(|instr| matches!(
            instr,
            ir::Instruction::CallFunction { name, arg_count: 1 } if name.starts_with("bump")
        )),
        "the dispatch table must invoke `bump` through an internal CALL_L"
    );
}

#[test]
fn self_delegate_in_a_view_function_keeps_the_runtime_trap() {
    // `delegatecall` is state-modifying, so a read-only method must not be
    // able to reach a mutating one through a same-frame dispatch.
    let source = r#"
    pragma solidity ^0.8.20;

    contract ViewDelegate {
        uint256 public value;

        function bump(uint256 n) external returns (uint256) {
            value += n;
            return value;
        }

        function peek(address target, bytes calldata data)
            external
            view
            returns (bool ok, bytes memory ret)
        {
            (ok, ret) = target.delegatecall(data);
        }
    }
    "#;

    let instrs = lowered("peek", source);

    assert_eq!(
        count_abort_msg(&instrs),
        1,
        "a view function must keep the historical ABORTMSG trap"
    );
    assert_eq!(count_try(&instrs), 0, "a view function must not dispatch");
    assert!(
        !has_executing_script_hash(&instrs),
        "a view function must not emit the self-check"
    );
}

#[test]
fn self_delegate_reports_the_documented_deviation() {
    let source = r#"
    pragma solidity ^0.8.20;

    contract SelfDelegate {
        uint256 public value;

        function bump(uint256 n) external returns (uint256) {
            value += n;
            return value;
        }

        function batch(address target, bytes calldata data)
            external
            returns (bool ok, bytes memory ret)
        {
            (ok, ret) = target.delegatecall(data);
        }
    }
    "#;

    let artifacts = compile_contracts(source, false, 0).expect("self-delegation should compile");
    let warnings: Vec<String> = artifacts
        .iter()
        .flat_map(|artifact| artifact.warnings.iter().map(|w| w.message.clone()))
        .collect();
    let combined = warnings.join("\n").to_lowercase();

    assert!(
        combined.contains("same-frame internal dispatch"),
        "expected the self-delegation warning; got: {warnings:?}"
    );
    assert!(
        !combined.contains("delegatecall is not supported"),
        "a self-delegating site must not also report the unsupported-delegatecall trap: {warnings:?}"
    );
}

#[test]
fn self_delegate_dispatches_when_every_own_method_takes_an_array() {
    // OpenZeppelin `Multicall` exposes nothing but `multicall(bytes[])`, and
    // every Uniswap `Multicall_v4` overload takes an array. A contract whose
    // whole method table is array-parameter methods must still dispatch rather
    // than fall back to the trap.
    let source = r#"
    pragma solidity ^0.8.20;

    contract ArrayOnly {
        function multicall(bytes[] calldata data) external returns (bytes[] memory results) {
            results = new bytes[](data.length);
            for (uint256 i = 0; i < data.length; i++) {
                (bool ok, bytes memory ret) = address(this).delegatecall(data[i]);
                require(ok, "batch failed");
                results[i] = ret;
            }
        }
    }
    "#;

    let instrs = lowered("multicall", source);

    assert!(
        has_executing_script_hash(&instrs),
        "an array-only contract must still emit the self-check"
    );
    assert_eq!(
        count_abort_msg(&instrs),
        1,
        "only the non-self branch may trap; the self branch must dispatch"
    );
    assert!(
        instrs.iter().any(|instr| matches!(
            instr,
            ir::Instruction::CallFunction { name, arg_count: 1 } if name.starts_with("multicall")
        )),
        "the array-parameter method itself must be dispatchable"
    );
    assert!(
        instrs
            .iter()
            .any(|instr| matches!(instr, ir::Instruction::Pack)),
        "decoded array elements must be packed back into a Neo array"
    );
    assert!(
        instrs
            .iter()
            .any(|instr| matches!(instr, ir::Instruction::Jump { .. })),
        "element decoding must loop over the runtime length"
    );
}

#[test]
fn self_delegate_dispatches_mixed_scalar_and_array_parameters() {
    let source = r#"
    pragma solidity ^0.8.20;

    contract Mixed {
        function weighted(uint256 scale, address who, uint256[] calldata xs)
            external
            returns (uint256 total)
        {
            for (uint256 i = 0; i < xs.length; i++) {
                total += xs[i] * scale;
            }
            return total;
        }

        function batch(address target, bytes calldata data)
            external
            returns (bool ok, bytes memory ret)
        {
            (ok, ret) = target.delegatecall(data);
        }
    }
    "#;

    let instrs = lowered("batch", source);

    assert!(
        instrs.iter().any(|instr| matches!(
            instr,
            ir::Instruction::CallFunction { name, arg_count: 3 } if name.starts_with("weighted")
        )),
        "a method mixing scalars and an array tail must stay in the dispatch table"
    );
}

#[test]
fn bubbling_a_bytes_payload_through_yul_revert_skips_the_pointer_arithmetic() {
    // `revert(add(32, ptr), mload(ptr))` is how OpenZeppelin's
    // `Address._revert` forwards a callee's revert reason. NeoVM holds such a
    // value as one ByteString, so `add` would try to convert it to an integer
    // and fault at runtime; the payload must be thrown directly.
    let source = r#"
    pragma solidity ^0.8.20;

    contract BubbleRevert {
        function run(bytes memory returndata) public pure {
            assembly ("memory-safe") {
                revert(add(32, returndata), mload(returndata))
            }
        }
    }
    "#;

    let instrs = lowered("run", source);

    assert!(
        !instrs.iter().any(|instr| matches!(
            instr,
            ir::Instruction::CallFunction { name, .. } if name == "#yul_add"
        )),
        "the pointer arithmetic must not be emitted for a `bytes memory` payload"
    );
    assert!(
        instrs
            .iter()
            .any(|instr| matches!(instr, ir::Instruction::Throw)),
        "the payload must still terminate the invocation with THROW"
    );
}
