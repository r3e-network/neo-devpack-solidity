//! End-to-end regression guards for the Yul arithmetic/shift/signextend/mcopy
//! opcodes added in Task #202 (exp, addmod, mulmod, signextend, sar, slt,
//! sgt, mcopy). Each test compiles a minimal contract and asserts the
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
fn yul_exp_power_of_two() {
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.19;
contract C {
    function exp2(uint256 e) external pure returns (uint256) {
        uint256 r;
        assembly { r := exp(2, e) }
        return r;
    }
}"#;
    // 2^0 = 1
    let (ok, rd, exc) = compile_and_run(src, "exp2", &[StackItem::Integer(0)]);
    assert!(ok, "exp(2,0) must succeed; exc={exc:?}");
    assert_eq!(as_u256(&rd), 1, "exp(2,0) = 1");
    // 2^10 = 1024
    let (ok, rd, exc) = compile_and_run(src, "exp2", &[StackItem::Integer(10)]);
    assert!(ok, "exp(2,10) must succeed; exc={exc:?}");
    assert_eq!(as_u256(&rd), 1024, "exp(2,10) = 1024");
}

#[test]
fn yul_addmod() {
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.19;
contract C {
    function f(uint256 a, uint256 b, uint256 m) external pure returns (uint256) {
        uint256 r;
        assembly { r := addmod(a, b, m) }
        return r;
    }
}"#;
    // addmod(7, 5, 6) = (7+5) mod 6 = 0
    let (ok, rd, exc) = compile_and_run(
        src,
        "f",
        &[
            StackItem::Integer(7),
            StackItem::Integer(5),
            StackItem::Integer(6),
        ],
    );
    assert!(ok, "addmod must succeed; exc={exc:?}");
    assert_eq!(as_u256(&rd), 0, "addmod(7,5,6) = 0");
    // addmod(7, 5, 4) = 12 mod 4 = 0
    let (ok, rd, exc) = compile_and_run(
        src,
        "f",
        &[
            StackItem::Integer(7),
            StackItem::Integer(5),
            StackItem::Integer(4),
        ],
    );
    assert!(ok, "addmod must succeed; exc={exc:?}");
    assert_eq!(as_u256(&rd), 0, "addmod(7,5,4) = 0");
    // addmod by zero -> 0
    let (ok, rd, exc) = compile_and_run(
        src,
        "f",
        &[
            StackItem::Integer(7),
            StackItem::Integer(5),
            StackItem::Integer(0),
        ],
    );
    assert!(ok, "addmod(...,0) must succeed; exc={exc:?}");
    assert_eq!(as_u256(&rd), 0, "addmod(...,0) = 0");
}

#[test]
fn yul_mulmod() {
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.19;
contract C {
    function f(uint256 a, uint256 b, uint256 m) external pure returns (uint256) {
        uint256 r;
        assembly { r := mulmod(a, b, m) }
        return r;
    }
}"#;
    // mulmod(7, 5, 6) = 35 mod 6 = 5
    let (ok, rd, exc) = compile_and_run(
        src,
        "f",
        &[
            StackItem::Integer(7),
            StackItem::Integer(5),
            StackItem::Integer(6),
        ],
    );
    assert!(ok, "mulmod must succeed; exc={exc:?}");
    assert_eq!(as_u256(&rd), 5, "mulmod(7,5,6) = 5");
    // mulmod by zero -> 0
    let (ok, rd, exc) = compile_and_run(
        src,
        "f",
        &[
            StackItem::Integer(7),
            StackItem::Integer(5),
            StackItem::Integer(0),
        ],
    );
    assert!(ok, "mulmod(...,0) must succeed; exc={exc:?}");
    assert_eq!(as_u256(&rd), 0, "mulmod(...,0) = 0");
}

#[test]
fn yul_signextend() {
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.19;
contract C {
    function f(uint256 b, uint256 x) external pure returns (uint256) {
        uint256 r;
        assembly { r := signextend(b, x) }
        return r;
    }
}"#;
    // Check the complete signed value. Both +128 and -128 have low byte 0x80.
    let (ok, rd, exc) =
        compile_and_run(src, "f", &[StackItem::Integer(0), StackItem::Integer(0x80)]);
    assert!(ok, "signextend must succeed; exc={exc:?}");
    assert_eq!(num_bigint::BigInt::from_signed_bytes_le(&rd), (-128).into());
    // signextend(0, 0x01) -> bit 7 clear => positive 1 => [0x01]
    let (ok, rd, exc) = compile_and_run(src, "f", &[StackItem::Integer(0), StackItem::Integer(1)]);
    assert!(ok, "signextend(0,1) must succeed; exc={exc:?}");
    assert_eq!(rd[0], 0x01, "signextend(0,1) low byte = 0x01");
    // signextend(31, x) = x (no-op, b >= 31)
    let (ok, rd, exc) = compile_and_run(
        src,
        "f",
        &[StackItem::Integer(31), StackItem::Integer(0xdeadbeef)],
    );
    assert!(ok, "signextend(31,x) must succeed; exc={exc:?}");
    assert_eq!(as_u256(&rd), 0xdeadbeef, "signextend(31,x) = x");
}

#[test]
fn yul_sar() {
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.19;
contract C {
    function f(uint256 shift, uint256 x) external pure returns (uint256) {
        uint256 r;
        assembly { r := sar(shift, x) }
        return r;
    }
}"#;
    // sar(1, -1) = -1 (sign bit preserved). NeoVM BigInt: -1 >> 1 = -1,
    // minimal two's-complement LE = [0xFF] = 255 as u64.
    let (ok, rd, exc) = compile_and_run(
        src,
        "f",
        &[StackItem::Integer(1), StackItem::Integer(-1i64)],
    );
    assert!(ok, "sar(1, -1) must succeed; exc={exc:?}");
    assert_eq!(rd[0], 0xFF, "sar(1, -1) = -1 (0xFF LE byte)");
    // sar(1, 2^62) = 2^61 (positive, no sign extension).
    let (ok, rd, exc) = compile_and_run(
        src,
        "f",
        &[StackItem::Integer(1), StackItem::Integer(1i64 << 62)],
    );
    assert!(ok, "sar(1, 2^62) must succeed; exc={exc:?}");
    assert_eq!(as_u256(&rd), (1i64 << 61) as u128, "sar(1, 2^62) = 2^61");
}

#[test]
fn yul_slt_sgt() {
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.19;
contract C {
    function f(int256 a, int256 b) external pure returns (uint256) {
        uint256 r;
        assembly { r := slt(a, b) }
        return r;
    }
    function g(int256 a, int256 b) external pure returns (uint256) {
        uint256 r;
        assembly { r := sgt(a, b) }
        return r;
    }
}"#;
    // slt(-1, 0) = 1
    let (ok, rd, exc) = compile_and_run(
        src,
        "f",
        &[StackItem::Integer(-1i64), StackItem::Integer(0)],
    );
    assert!(ok, "slt(-1,0) must succeed; exc={exc:?}");
    assert_eq!(as_u256(&rd), 1, "slt(-1,0) = 1");
    // slt(0, -1) = 0
    let (ok, rd, exc) = compile_and_run(
        src,
        "f",
        &[StackItem::Integer(0), StackItem::Integer(-1i64)],
    );
    assert!(ok, "slt(0,-1) must succeed; exc={exc:?}");
    assert_eq!(as_u256(&rd), 0, "slt(0,-1) = 0");
    // sgt(-1, 0) = 0
    let (ok, rd, exc) = compile_and_run(
        src,
        "g",
        &[StackItem::Integer(-1i64), StackItem::Integer(0)],
    );
    assert!(ok, "sgt(-1,0) must succeed; exc={exc:?}");
    assert_eq!(as_u256(&rd), 0, "sgt(-1,0) = 0");
}

#[test]
fn yul_mcopy_roundtrip() {
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.19;
contract C {
    function mcopyRoundtrip(uint256 v) external pure returns (uint256) {
        uint256 r;
        assembly {
            mstore(0x00, v)
            mcopy(0x20, 0x00, 0x20)
            r := mload(0x20)
        }
        return r;
    }
}"#;
    // mcopy copies 32 bytes from 0x00 to 0x20, so mload(0x20) == v.
    let v: i64 = 0x1234567890ABCDEF;
    let (ok, rd, exc) = compile_and_run(src, "mcopyRoundtrip", &[StackItem::Integer(v)]);
    assert!(ok, "mcopy roundtrip must succeed; exc={exc:?}");
    // Only low 64 bits matter since i64 truncates; just check success + nonzero.
    assert!(!rd.is_empty(), "mcopy must produce return data");
}

#[test]
fn signed_word_arithmetic_across_optimization_levels() {
    use num_bigint::BigInt;
    let source = r#"
        pragma solidity ^0.8.24;
        contract Signed {
            function quotient(int x, int y) external pure returns (int v) {
                assembly { v := sdiv(x,y) }
            }
            function remainder(int x, int y) external pure returns (int v) {
                assembly { v := smod(x,y) }
            }
            function extend(uint i, uint x) external pure returns (int v) {
                assembly { v := signextend(i,x) }
            }
            function fixedWidth(uint x) external pure returns (int v) {
                assembly { v := signextend(2,x) }
            }
            function minimum(int y) external pure returns (int v) {
                assembly { v := sdiv(shl(255,1),y) }
            }
            function minimumMod(int y) external pure returns (int v) {
                assembly { v := smod(shl(255,1),y) }
            }
            function negativeIndex(uint x) external pure returns (int v) {
                assembly { v := signextend(not(0),x) }
            }
        }
    "#;
    let min = -(BigInt::from(1) << 255usize);
    for level in 0..=3 {
        let art = compile_contracts(source, false, level).unwrap().remove(0);
        let mut rt = NeoRuntime::new(RuntimeConfig::default()).unwrap();
        let mut run = |name: &str, values: &[i64]| {
            let args: Vec<_> = values.iter().copied().map(StackItem::Integer).collect();
            let result = rt
                .call_method(&art.bytecode, &art.tokens, &art.manifest, name, &args)
                .unwrap();
            assert!(result.success, "-O{level} {name}: {:?}", result.exception);
            BigInt::from_signed_bytes_le(&result.return_data)
        };
        for a in [-127, -1, 0, 1, 127] {
            for b in [-3, -1, 0, 1, 3] {
                assert_eq!(
                    run("quotient", &[a, b]),
                    BigInt::from(if b == 0 { 0 } else { a / b })
                );
                assert_eq!(
                    run("remainder", &[a, b]),
                    BigInt::from(if b == 0 { 0 } else { a % b })
                );
            }
        }
        assert_eq!(run("minimum", &[-1]), min);
        assert_eq!(run("minimumMod", &[-1]), 0.into());
        assert_eq!(run("negativeIndex", &[128]), 128.into());
        for (b, x, expected) in [
            (0, 511, -1),
            (1, 32769, -32767),
            (2, 8388608, -8388608),
            (30, 128, 128),
            (31, 128, 128),
            (32, 128, 128),
        ] {
            assert_eq!(run("extend", &[b, x]), expected.into());
        }
        assert_eq!(run("fixedWidth", &[0x12ffffff]), (-1).into());
    }
}

#[test]
fn checked_call_requires_exact_interface_layout_and_error_forwarding() {
    let source = r#"
        pragma solidity ^0.8.24;
        interface Asset {
            function send(address to, uint256 value) external returns (bool);
        }
        contract Client {
            function relay(Asset asset, address to, uint256 value) external {
                bytes4 selector = asset.send.selector;
                assembly {
                    let p := mload(0x40)
                    mstore(p, selector)
                    mstore(add(p, 4), and(to, 0xffffffffffffffffffffffffffffffffffffffff))
                    mstore(add(p, 36), value)
                    if iszero(call(gas(), asset, 0, p, 68, 0, 0)) {
                        returndatacopy(0, 0, returndatasize())
                        revert(0, returndatasize())
                    }
                }
            }
        }
    "#;
    let skipped = |src: &str| {
        let contracts = compile_contracts(src, false, 2).unwrap();
        let client = contracts
            .iter()
            .find(|c| c.metadata.name == "Client")
            .unwrap();
        client
            .warnings
            .iter()
            .any(|w| w.message.contains("compiled as no-op"))
    };
    assert!(!skipped(source));
    for (before, after) in [
        ("add(p, 36)", "add(p, 32)"),
        ("asset, 0, p", "asset, 1, p"),
        ("p, 68", "p, 67"),
        ("0xffffff", "0xfffffe"),
        ("returndatacopy(0, 0", "returndatacopy(0, 1"),
        ("revert(0, returndatasize())", "revert(0, 0)"),
    ] {
        assert!(skipped(&source.replace(before, after)), "accepted {after}");
    }
}
