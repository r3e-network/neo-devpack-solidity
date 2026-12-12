use super::*;

#[test]
fn non_builtin_libraries_are_merged_for_internal_calls() {
    let source = r#"
    pragma solidity ^0.8.19;

    library MathLib {
        function double(uint256 x) internal pure returns (uint256) {
            return x * 2;
        }
    }

    contract UsesLib {
        function f(uint256 x) public pure returns (uint256) {
            return MathLib.double(x);
        }
    }
    "#;

    let artifacts = compile_contracts(source, false, 2).expect("compilation failed");
    assert_eq!(artifacts.len(), 1);
}

#[test]
fn non_builtin_libraries_allow_external_static_calls() {
    let source = r#"
    pragma solidity ^0.8.19;

    library MathLib {
        function bump(uint256 x) external pure returns (uint256) {
            return x + 1;
        }
    }

    contract UsesLib {
        function f(uint256 x) public pure returns (uint256) {
            return MathLib.bump(x);
        }
    }
    "#;

    let artifacts = compile_contracts(source, false, 2).expect("compilation failed");
    assert_eq!(artifacts.len(), 1);
}

#[test]
fn non_builtin_libraries_allow_external_member_calls_via_using() {
    let source = r#"
    pragma solidity ^0.8.19;

    library MathLib {
        function bump(uint256 self, uint256 delta) external pure returns (uint256) {
            return self + delta;
        }
    }

    contract UsesLib {
        using MathLib for uint256;

        function f(uint256 x) public pure returns (uint256) {
            return x.bump(1);
        }
    }
    "#;

    let artifacts = compile_contracts(source, false, 2).expect("compilation failed");
    assert_eq!(artifacts.len(), 1);
}

#[test]
fn builtin_libraries_are_not_merged_into_contract_metadata() {
    let source = r#"
    pragma solidity ^0.8.19;

    library Syscalls {
        // Even if a Solidity source provides an implementation, `Syscalls.*` is treated as a
        // compiler intrinsic and should not be merged into the user contract.
        function getTime() internal view returns (uint256) {
            return 123;
        }
    }

    contract UsesSyscalls {
        function nowTs() public view returns (uint256) {
            return Syscalls.getTime();
        }
    }
    "#;

    let artifacts = compile_contracts(source, false, 2).expect("compilation failed");
    assert_eq!(artifacts.len(), 1);

    let method_names: Vec<_> = artifacts[0]
        .metadata
        .methods
        .iter()
        .map(|m| m.name.as_str())
        .collect();

    assert!(
        method_names.contains(&"nowTs"),
        "expected user method to remain present"
    );
    assert!(
        !method_names.contains(&"getTime"),
        "expected Syscalls.getTime to not be merged into contract metadata"
    );
}

#[test]
fn using_for_typed_receiver_enforces_type_compatibility() {
    let source = r#"
    pragma solidity ^0.8.19;

    library UintLib {
        function bump(uint256 self, uint256 delta) internal pure returns (uint256) {
            return self + delta;
        }
    }

    contract UsesTypedUsing {
        using UintLib for uint256;

        function ok(uint256 x) public pure returns (uint256) {
            return x.bump(1);
        }

        function bad(bool flag) public pure returns (uint256) {
            return flag.bump(1);
        }
    }
    "#;

    let err = compile_contracts(source, false, 2).expect_err("expected receiver type mismatch");
    match err {
        CompileError::Ir(messages) => {
            assert!(
                messages
                    .iter()
                    .any(|diag| diag.message.contains("not available for receiver type")),
                "unexpected diagnostics: {messages:?}"
            );
        }
        other => panic!("unexpected error variant: {other:?}"),
    }
}

#[test]
fn using_function_list_restricts_member_names() {
    let source = r#"
    pragma solidity ^0.8.19;

    library MathLib {
        function add(uint256 self, uint256 rhs) internal pure returns (uint256) {
            return self + rhs;
        }

        function sub(uint256 self, uint256 rhs) internal pure returns (uint256) {
            return self - rhs;
        }
    }

    contract UsesFunctionList {
        using {MathLib.add} for uint256;

        function ok(uint256 x) public pure returns (uint256) {
            return x.add(1);
        }

        function bad(uint256 x) public pure returns (uint256) {
            return x.sub(1);
        }
    }
    "#;

    let err = compile_contracts(source, false, 2).expect_err("expected function-list rejection");
    match err {
        CompileError::Ir(messages) => {
            assert!(
                messages.iter().any(|diag| diag
                    .message
                    .contains("not allowed by `using {...} for ...` function lists")),
                "unexpected diagnostics: {messages:?}"
            );
        }
        other => panic!("unexpected error variant: {other:?}"),
    }
}

#[test]
fn member_style_library_calls_require_using_directive() {
    let source = r#"
    pragma solidity ^0.8.19;

    library MathLib {
        function add(uint256 self, uint256 rhs) internal pure returns (uint256) {
            return self + rhs;
        }
    }

    contract MissingUsing {
        function bad(uint256 x) public pure returns (uint256) {
            return x.add(1);
        }
    }
    "#;

    let err = compile_contracts(source, false, 2).expect_err("expected missing-using failure");
    match err {
        CompileError::Ir(messages) => {
            assert!(
                messages.iter().any(|diag| diag
                    .message
                    .contains("requires an explicit `using` directive")),
                "unexpected diagnostics: {messages:?}"
            );
        }
        other => panic!("unexpected error variant: {other:?}"),
    }
}

#[test]
fn library_helpers_follow_expanded_calls_initializers_and_cycles() {
    let source = r#"
        pragma solidity ^0.8.20;
        library L {
            function initial() internal pure returns (uint) { return 7; }
            function pass(uint x) internal pure returns (bool) { return x > 0; }
            function pick(uint x) internal pure returns (uint) { return x == 0 ? 0 : step(x-1); }
            function step(uint x) internal pure returns (uint) { return pick(x); }
            function unused() internal pure returns (uint) { return L.MISSING; }
        }
        contract C {
            using L for uint;
            uint value = L.initial();
            modifier valid() { require(L.pass(value)); _; }
            function run() public view valid returns (uint) { return 1 + value.pick(); }
        }
    "#;
    let artifacts = compile_contracts(source, false, 2).expect("unused body is not lowered");
    let names: Vec<_> = artifacts[0]
        .metadata
        .methods
        .iter()
        .map(|m| m.name.as_str())
        .collect();
    for name in ["initial", "pass", "pick", "step"] {
        assert!(names.contains(&name), "missing {name} in {names:?}");
    }
    assert!(!names.contains(&"unused"));

    let called = source.replace("value.pick()", "L.unused()");
    let err = compile_contracts(&called, false, 2).expect_err("reachable error");
    assert!(format!("{err:?}").contains("L::MISSING"));
}

#[test]
fn standalone_libraries_can_call_peer_helpers_and_constants() {
    let source = r#"
        pragma solidity ^0.8.20;
        library Numbers {
            uint internal constant ONE = 1;
            function inc(uint x) internal pure returns (uint) { return x + ONE; }
        }
        library Client {
            using Numbers for uint;
            function run() internal pure returns (uint) { return Numbers.ONE.inc(); }
        }
    "#;
    let artifacts = compile_contracts(source, false, 2).expect("library-only unit");
    let client = artifacts
        .iter()
        .find(|a| a.metadata.name == "Client")
        .unwrap();
    assert_eq!(
        client
            .metadata
            .methods
            .iter()
            .filter(|m| m.name == "inc")
            .count(),
        1
    );
    assert!(client
        .metadata
        .state_variables
        .iter()
        .any(|v| v.name.as_deref() == Some("ONE")));
}

#[test]
fn library_pointer_must_belong_to_the_declaring_namespace() {
    let source = r#"
        pragma solidity ^0.8.20;
        library A { function less(uint a, uint b) internal pure returns (bool) { return a < b; } }
        library B { function more(uint a, uint b) internal pure returns (bool) { return a > b; } }
        contract C {
            function run() public pure returns (bool) {
                function(uint,uint) internal pure returns (bool) cmp = B.less;
                return cmp(1,2);
            }
        }
    "#;
    let err = compile_contracts(source, false, 2).expect_err("wrong library");
    assert!(format!("{err:?}").contains("B::less"));
}
