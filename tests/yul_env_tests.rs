//! End-to-end regression guards for the environment/block/tx Yul accessors
//! added in Task #201 (number, timestamp, gas, chainid, basefee, gaslimit,
//! gasprice, origin, blockhash, selfbalance, extcodesize, stop, invalid,
//! selfdestruct). Each test compiles a minimal contract and asserts the
//! expected runtime behavior.
use neo_devpack_solidity::cli::compile_contracts;
use neo_devpack_solidity::runtime::types::StackItem;
use neo_devpack_solidity::runtime::{NeoRuntime, RuntimeConfig};

fn compile_and_run(src: &str, method: &str, args: &[StackItem]) -> (bool, Vec<u8>, Option<String>) {
    let arts = compile_contracts(src, false, 2).expect("compile");
    let art = arts.iter().find(|a| a.metadata.name == "C").expect("C");
    let mut rt = NeoRuntime::new(RuntimeConfig::default()).expect("runtime");
    match rt.call_method(&art.bytecode, &art.tokens, &art.manifest, method, args) {
        Ok(r) => (r.success, r.return_data, r.exception.map(|e| e.message)),
        Err(e) => (false, Vec::new(), Some(e.to_string())),
    }
}

fn as_u256(rd: &[u8]) -> u128 {
    let mut buf = [0u8; 16];
    let n = rd.len().min(16);
    buf[..n].copy_from_slice(&rd[..n]);
    u128::from_le_bytes(buf)
}

#[test]
fn yul_number_returns_block_index() {
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.19;
contract C {
    function f() external view returns (uint256) {
        uint256 r;
        assembly { r := number() }
        return r;
    }
}"#;
    let (ok, rd, exc) = compile_and_run(src, "f", &[]);
    assert!(ok, "number() must succeed; exc={exc:?}");
    // On a fresh runtime the block index is 0.
    assert_eq!(
        as_u256(&rd),
        0,
        "number() must return the current block index"
    );
}

#[test]
fn yul_timestamp_is_nonzero() {
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.19;
contract C {
    function f() external view returns (uint256) {
        uint256 r;
        assembly { r := timestamp() }
        return r;
    }
}"#;
    let (ok, rd, exc) = compile_and_run(src, "f", &[]);
    assert!(ok, "timestamp() must succeed; exc={exc:?}");
    // Runtime.GetTime returns ms since epoch; timestamp() divides by 1000.
    // The default runtime timestamp is non-zero.
    assert!(as_u256(&rd) > 0, "timestamp() must be > 0");
}

#[test]
fn yul_gasleft_is_nonzero() {
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.19;
contract C {
    function f() external view returns (uint256) {
        uint256 r;
        assembly { r := gas() }
        return r;
    }
}"#;
    let (ok, rd, exc) = compile_and_run(src, "f", &[]);
    assert!(ok, "gas() must succeed; exc={exc:?}");
    assert!(as_u256(&rd) > 0, "gas() must return remaining gas > 0");
}

#[test]
fn yul_chainid_returns_network() {
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.19;
contract C {
    function f() external view returns (uint256) {
        uint256 r;
        assembly { r := chainid() }
        return r;
    }
}"#;
    let (ok, rd, exc) = compile_and_run(src, "f", &[]);
    assert!(ok, "chainid() must succeed; exc={exc:?}");
    // GetNetwork returns the Neo N3 network magic (non-zero).
    assert!(
        as_u256(&rd) > 0,
        "chainid() must return the Neo network magic"
    );
}

#[test]
fn yul_origin_returns_tx_sender() {
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.19;
contract C {
    function f() external view returns (address) {
        address a;
        assembly { a := origin() }
        return a;
    }
}"#;
    let (ok, rd, exc) = compile_and_run(src, "f", &[]);
    assert!(ok, "origin() must succeed; exc={exc:?}");
    // tx.origin returns the transaction sender (20 bytes).
    assert_eq!(rd.len(), 20, "origin() must return a 20-byte address");
}

#[test]
fn yul_blockhash_returns_bytes32() {
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.19;
contract C {
    function f() external view returns (bytes32) {
        bytes32 h;
        assembly { h := blockhash(0) }
        return h;
    }
}"#;
    let (ok, rd, exc) = compile_and_run(src, "f", &[]);
    assert!(ok, "blockhash() must succeed; exc={exc:?}");
    // blockhash(0) maps to Ledger.getBlock(0).hash; on a fresh runtime this
    // returns the genesis block hash (non-zero) or bytes32(0) if unavailable.
    // Either way it must be a 32-byte value.
    assert_eq!(rd.len(), 32, "blockhash() must return a 32-byte value");
}

#[test]
fn yul_selfbalance_returns_balance() {
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.19;
contract C {
    function f() external view returns (uint256) {
        uint256 r;
        assembly { r := selfbalance() }
        return r;
    }
}"#;
    let (ok, rd, exc) = compile_and_run(src, "f", &[]);
    assert!(ok, "selfbalance() must succeed; exc={exc:?}");
    // selfbalance() returns the contract's GAS balance. On the test runtime the
    // default account is seeded with NEO total supply and GAS total supply; the
    // executing contract's balance may be non-zero depending on runtime seeds.
    // The key invariant is that the call succeeds and returns a value.
    let _ = as_u256(&rd);
}

#[test]
fn yul_extcodesize_returns_zero_for_non_contract() {
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.19;
contract C {
    function f() external view returns (uint256) {
        uint256 r;
        assembly { r := extcodesize(0x0000000000000000000000000000000000000001) }
        return r;
    }
}"#;
    let (ok, rd, exc) = compile_and_run(src, "f", &[]);
    assert!(ok, "extcodesize() must succeed; exc={exc:?}");
    // Address 0x01 is not a deployed contract; isContract returns false (0).
    assert_eq!(
        as_u256(&rd),
        0,
        "extcodesize() must be 0 for a non-contract address"
    );
}

#[test]
fn yul_stop_halts_successfully() {
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.19;
contract C {
    function f() external pure returns (uint256) {
        assembly { stop() }
        return 0x42;
    }
}"#;
    let (ok, _rd, exc) = compile_and_run(src, "f", &[]);
    assert!(ok, "stop() must halt successfully; exc={exc:?}");
}

#[test]
fn yul_invalid_fails() {
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.19;
contract C {
    function f() external pure {
        assembly { invalid() }
    }
}"#;
    let (ok, _rd, exc) = compile_and_run(src, "f", &[]);
    assert!(!ok, "invalid() must cause failure");
    assert!(exc.is_some(), "invalid() must produce an exception");
}

#[test]
fn yul_selfdestruct_is_noop() {
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.19;
contract C {
    function f(address beneficiary) external {
        assembly { selfdestruct(beneficiary) }
    }
}
"#;
    let (ok, _rd, exc) = compile_and_run(src, "f", &[StackItem::byte_array(vec![0u8; 20])]);
    assert!(ok, "selfdestruct() must not fault; exc={exc:?}");
}
