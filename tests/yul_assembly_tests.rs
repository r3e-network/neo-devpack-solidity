//! End-to-end regression guards for the extended Yul (inline assembly) subset.
//!
//! Covers the newly-added opcodes: mstore8, caller, callvalue, calldatasize,
//! calldatacopy, keccak256, sload, sstore, revert, log0. Each test compiles
//! a minimal contract and asserts the expected runtime behavior (or that the
//! block is no longer silently skipped).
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

#[test]
fn yul_mstore8_writes_low_byte() {
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.19;
contract C {
    function f() external pure returns (bytes32) {
        bytes32 r;
        assembly {
            mstore8(0x00, 0xab)
            r := mload(0x00)
        }
        return r;
    }
}"#;
    let (ok, rd, exc) = compile_and_run(src, "f", &[]);
    assert!(ok, "mstore8 must succeed; exc={exc:?}");
    // mstore8(0x00, 0xab) writes 0xab into memory[0], leaving memory[1..32]=0.
    // mload(0x00) reads 32 bytes BE: [0xab, 0x00, ..., 0x00] (31 zeros).
    // Read the entire slot to verify all 31 neighboring bytes.
    assert_eq!(
        rd[0], 0xab,
        "mstore8(0x00,0xab) then mload must put 0xab at byte 0"
    );
    assert!(
        rd[1..].iter().all(|&b| b == 0),
        "mstore8 must leave the rest of the 32-byte slot zero"
    );
    assert_eq!(rd.len(), 32, "mload(0x00) returns a 32-byte BE slot");
}

#[test]
fn yul_mstore8_keeps_neighbors_and_uses_the_low_byte_of_fixed_words() {
    let src = r#"pragma solidity ^0.8.24;
    contract C {
        function f() external pure returns (bytes32 word) {
            bytes32 full = hex"0102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1fde";
            bytes1 short = 0xfa;
            assembly {
                mstore(0, not(0))
                mstore8(2, full)
                mstore8(0, 0x1ab)
                mstore8(1, short)
                word := mload(0)
            }
        }
    }"#;
    let (ok, rd, exc) = compile_and_run(src, "f", &[]);
    assert!(ok, "fault: {exc:?}");
    let mut expected = [255u8; 32];
    expected[..3].copy_from_slice(&[0xab, 0, 0xde]);
    assert_eq!(rd, expected);
}

#[test]
fn yul_caller_returns_calling_script_hash() {
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.19;
contract C {
    function f() external view returns (address) {
        address a;
        assembly {
            a := caller()
        }
        return a;
    }
}"#;
    let (ok, rd, exc) = compile_and_run(src, "f", &[]);
    assert!(ok, "caller() must succeed; exc={exc:?}");
    // caller() in a top-level call returns the calling script hash (20 bytes).
    assert_eq!(rd.len(), 20, "caller() must return a 20-byte address");
}

#[test]
fn yul_callvalue_returns_zero() {
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.19;
contract C {
    function f() external pure returns (uint256) {
        uint256 v;
        assembly {
            v := callvalue()
        }
        return v;
    }
}"#;
    let (ok, rd, exc) = compile_and_run(src, "f", &[]);
    assert!(ok, "callvalue() must succeed; exc={exc:?}");
    let v = i64::from_le_bytes(rd[..8].try_into().unwrap());
    assert_eq!(v, 0, "callvalue() must return 0 on Neo");
}

#[test]
fn yul_calldatasize_returns_zero() {
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.19;
contract C {
    function f() external pure returns (uint256) {
        uint256 s;
        assembly {
            s := calldatasize()
        }
        return s;
    }
}"#;
    let (ok, rd, exc) = compile_and_run(src, "f", &[]);
    assert!(ok, "calldatasize() must succeed; exc={exc:?}");
    let v = i64::from_le_bytes(rd[..8].try_into().unwrap());
    assert_eq!(v, 0, "calldatasize() must return 0 on Neo");
}

#[test]
fn yul_keccak256_hashes_memory() {
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.19;
contract C {
    function f() external pure returns (bytes32) {
        bytes32 h;
        assembly {
            mstore(0x00, 0x1234)
            h := keccak256(0x00, 0x20)
        }
        return h;
    }
}"#;
    let (ok, rd, exc) = compile_and_run(src, "f", &[]);
    assert!(ok, "keccak256 must succeed; exc={exc:?}");
    // keccak256 of the 32-byte BE encoding of 0x1234.
    let expected = {
        use sha3::{Digest, Keccak256};
        let mut buf = [0u8; 32];
        buf[30] = 0x12;
        buf[31] = 0x34;
        let d = Keccak256::digest(buf);
        d.to_vec()
    };
    assert_eq!(
        rd, expected,
        "keccak256(0x00,0x20) must hash the BE-encoded 0x1234"
    );
}

#[test]
fn yul_sstore_sload_roundtrip() {
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.19;
contract C {
    function f(uint256 v) external returns (uint256) {
        uint256 r;
        assembly {
            sstore(0x01, v)
            r := sload(0x01)
        }
        return r;
    }
}"#;
    let (ok, rd, exc) = compile_and_run(src, "f", &[StackItem::Integer(42)]);
    assert!(ok, "sstore/sload must succeed; exc={exc:?}");
    let v = i64::from_le_bytes(rd[..8].try_into().unwrap());
    assert_eq!(v, 42, "sstore(0x01,42) then sload(0x01) must return 42");
}

#[test]
fn yul_revert_throws() {
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.19;
contract C {
    function f() external pure {
        assembly {
            mstore(0x00, 0xdeadbeef)
            revert(0x00, 0x20)
        }
    }
}"#;
    let (ok, _rd, exc) = compile_and_run(src, "f", &[]);
    assert!(!ok, "revert must cause failure");
    assert!(exc.is_some(), "revert must produce an exception");
}

#[test]
fn yul_log0_emits_notification() {
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.19;
contract C {
    function f() external {
        assembly {
            mstore(0x00, 0xcafebabe)
            log0(0x00, 0x20)
        }
    }
}"#;
    let (ok, _rd, exc) = compile_and_run(src, "f", &[]);
    assert!(ok, "log0 must succeed; exc={exc:?}");
}

#[test]
fn yul_calldatacopy_zero_len_is_noop() {
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.19;
contract C {
    function f() external pure returns (uint256) {
        uint256 r;
        assembly {
            calldatacopy(0x00, 0x00, 0x00)
            r := 0x42
        }
        return r;
    }
}"#;
    let (ok, rd, exc) = compile_and_run(src, "f", &[]);
    assert!(ok, "calldatacopy len=0 must succeed; exc={exc:?}");
    let v = i64::from_le_bytes(rd[..8].try_into().unwrap());
    assert_eq!(v, 0x42, "calldatacopy(_,_,0) is a no-op");
}

#[test]
fn storage_alias_slot_round_trips_across_helpers() {
    let src = r#"pragma solidity ^0.8.24;
    contract C {
        struct Word { uint256 value; }
        mapping(uint256 => Word) items;
        function read(uint k) private view returns (uint slot, uint v) {
            Word storage w = items[k];
            assembly { slot := w.slot v := sload(slot) }
        }
        function f() external returns (uint) {
            items[3].value = 11;
            items[4].value = 77;
            (uint slot,uint v) = read(3);
            require(v == 11);
            assembly { sstore(slot, 0) }
            require(items[3].value == 0 && items[4].value == 77);
            Word storage other = items[4];
            assembly { sstore(other.slot, 42) }
            return items[4].value;
        }
    }"#;
    let (ok, rd, exc) = compile_and_run(src, "f", &[]);
    assert!(ok, "{exc:?}");
    assert_eq!(rd.first(), Some(&42));
}

#[test]
fn assignment_values_in_loop_conditions_evaluate_each_side_once() {
    let src = r#"pragma solidity ^0.8.24;
    contract C {
        mapping(uint => uint) data;
        function f() external returns(uint) {
            uint i = 1;
            uint j = 6;
            uint v = (data[i++] = ++j);
            require(i == 2 && j == 7 && data[1] == v);
            uint n = 3;
            while ((v = data[n]) == 0) --n;
            return (v = n + v) + 34;
        }
    }"#;
    let (ok, rd, exc) = compile_and_run(src, "f", &[]);
    assert!(ok, "{exc:?}");
    assert_eq!(rd.first(), Some(&42));
}

#[test]
fn yul_address_slot_preserves_high_bit_and_hash160_width() {
    let src = r#"pragma solidity ^0.8.24;
    contract C {
        struct Holder { address owner; }
        mapping(uint => Holder) items;
        function f() external returns(uint v) {
            Holder storage h=items[9];
            address high=address(type(uint160).max);
            h.owner=high;
            assembly {
                let key := h.slot
                v := sload(key)
                sstore(key,42)
            }
            require(v==uint160(high));
            require(h.owner==address(42));
            assembly { v := sload(h.slot) }
        }
    }"#;
    let (ok, rd, exc) = compile_and_run(src, "f", &[]);
    assert!(ok, "{exc:?}");
    assert_eq!(rd.first(), Some(&42));
}

#[test]
fn yul_functions_match_solc() {
    let cases: std::collections::BTreeMap<String, u64> =
        serde_json::from_str(include_str!("fixtures/solidity_compat/yul_cases.json")).unwrap();
    let src = include_str!("fixtures/solidity_compat/YulFunctions.sol");
    let mut failures = Vec::new();
    for level in [0, 2] {
        let art = &compile_contracts(src, false, level).unwrap()[0];
        assert!(
            !art.warnings
                .iter()
                .any(|w| w.message.contains("compiled as no-op")),
            "{:?}",
            art.warnings
        );
        assert!(!art.manifest.to_string().contains("#yul:"));
        for (name, expected) in &cases {
            let mut rt = NeoRuntime::new(RuntimeConfig::default()).unwrap();
            let r = rt
                .call_method(&art.bytecode, &art.tokens, &art.manifest, name, &[])
                .unwrap();
            let value = num_bigint::BigUint::from_bytes_le(&r.return_data);
            if !r.success || value != (*expected).into() {
                failures.push(format!(
                    "{name} -O{level}: got {value}, expected {expected}, fault {:?}",
                    r.exception
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn unsupported_yul_helper_rolls_back_only_its_own_block() {
    let src = r#"pragma solidity ^0.8.24;
        contract C {
            function f() external pure returns (uint n) {
                assembly {
                    function increment(x) -> y { y := add(x, 1) }
                    n := increment(4)
                }
                assembly {
                    function overwrite() -> y { y := 33 }
                    function unknown() -> y { y := create2(0, 0, 0, 0) }
                    n := overwrite()
                    n := unknown()
                }
                assembly {
                    function unused() -> y { y := create2(0, 0, 0, 0) }
                    function increment(x) -> y { y := add(x, 2) }
                    n := increment(n)
                }
            }
        }"#;
    let art = &compile_contracts(src, false, 2).unwrap()[0];
    assert_eq!(
        art.warnings
            .iter()
            .filter(|w| w.message.contains("compiled as no-op"))
            .count(),
        1
    );
    let (ok, data, exc) = compile_and_run(src, "f", &[]);
    assert!(ok, "{exc:?}");
    assert_eq!(num_bigint::BigUint::from_bytes_le(&data), 7u32.into());
}

#[test]
fn helper_variables_and_loop_targets_stay_in_their_own_frames() {
    for bad in [
        "function f() -> y { y := outside } n := f()",
        "function f() -> y { y := n } n := f()",
        "let v := 4 function f() -> y { y := v } n := f()",
        "function f() { break } for {} 1 {} { f() }",
        "{ function f() -> y { y := 2 } } n := f()",
        "function f() -> y { y := 4 } let a, b := f()",
        "function f(x) -> y { y := x } n := f()",
        "for { let i := 0 } lt(i, 3) { i := add(i, 1) } {} n := i",
    ] {
        let src = format!("pragma solidity ^0.8.24; contract C {{function run(uint outside) external pure returns(uint n) {{ assembly {{ {bad} }} }} }}");
        let art = &compile_contracts(&src, false, 2).unwrap()[0];
        assert!(
            art.warnings
                .iter()
                .any(|w| w.message.contains("compiled as no-op")),
            "{bad}"
        );
    }
}

#[test]
fn calldata_views_keep_offsets_and_copy_to_independent_memory() {
    let source = include_str!("fixtures/solidity_compat/WordView.sol");
    let cases: std::collections::BTreeMap<String, Vec<(String, String, Option<u64>)>> =
        serde_json::from_str(include_str!("fixtures/solidity_compat/view_cases.json")).unwrap();
    for level in [0, 2] {
        let art = &compile_contracts(source, false, level).unwrap()[0];
        assert!(!art
            .warnings
            .iter()
            .any(|w| w.message.contains("compiled as no-op")));
        for (method, hex, expected) in &cases["WordView"] {
            let data = StackItem::byte_array(hex::decode(hex).unwrap());
            let mut runtime = NeoRuntime::new(RuntimeConfig::default()).unwrap();
            let r = runtime
                .call_method(&art.bytecode, &art.tokens, &art.manifest, method, &[data])
                .unwrap();
            assert!(r.success, "{method}: {:?}", r.exception);
            assert_eq!(
                num_bigint::BigUint::from_bytes_le(&r.return_data),
                expected.unwrap().into(),
                "{method}"
            );
        }
    }
}

#[test]
fn indexed_struct_field_writes_evaluate_the_index_once() {
    let src = r#"pragma solidity ^0.8.24;
        contract C {
            struct Row { uint value; bytes4 tag; }
            function run() external pure returns (uint) {
                Row[] memory rows = new Row[](2);
                rows[0] = Row(8, 0x00000000);
                rows[1] = Row(9, 0x00000000);
                uint i;
                rows[i++].value = 21;
                rows[i++].value += 3;
                rows[0].tag = 0x11223344;
                require(rows[0].tag[0] == 0x11);
                return i * 10000 + rows[0].value * 100 + rows[1].value;
            }
        }"#;
    let (ok, data, exc) = compile_and_run(src, "run", &[]);
    assert!(ok, "{exc:?}");
    assert_eq!(num_bigint::BigUint::from_bytes_le(&data), 22112u32.into());
}

#[test]
fn calldata_pointer_aliases_keep_the_root_through_loops_and_copies() {
    let src = r#"
    pragma solidity ^0.8.24;
    contract C {
        function run(bytes calldata data) external pure returns (uint256 result) {
            bytes memory out = new bytes(3);
            assembly {
                let cursor := data.offset
                let end := add(data.length, cursor)
                for {} lt(cursor,end) { cursor := add(cursor,32) } {
                    let word := calldataload(cursor)
                    result := add(result,byte(0,word))
                }
                let copyFrom := add(1, data.offset)
                calldatacopy(add(out,32), copyFrom,3)
                result := add(mul(result,100),sub(cursor,end))
            }
            return result*1000 + uint256(uint8(out[0]))*10 + uint8(out[2]);
        }
        function read(bytes calldata data) external pure returns (uint256) {
            bytes calldata slice;
            assembly {
                let base := data.offset
                let header := add(base, calldataload(base))
                let len := calldataload(header)
                slice.length := len
                slice.offset := add(header,32)
                if lt(add(base,data.length),add(slice.offset,slice.length)) { revert(0,0) }
            }
            return slice.length*1000+uint8(slice[0]);
        }
    }"#;
    let mut scan = vec![0; 33];
    scan[0] = 3;
    scan[1] = 9;
    scan[3] = 5;
    scan[32] = 7;
    let mut record = vec![0; 66];
    record[31] = 32;
    record[63] = 2;
    record[64] = 255;
    for level in 0..=3 {
        let artifact = &compile_contracts(src, false, level).unwrap()[0];
        assert!(!artifact
            .warnings
            .iter()
            .any(|w| w.message.contains("compiled as no-op")));
        for (name, data, expected) in [
            ("run", scan.clone(), 1_031_095u64),
            ("run", vec![1, 3], 130_030),
            ("read", record.clone(), 2255),
        ] {
            let mut rt = NeoRuntime::new(RuntimeConfig::default()).unwrap();
            let r = rt
                .call_method(
                    &artifact.bytecode,
                    &artifact.tokens,
                    &artifact.manifest,
                    name,
                    &[StackItem::byte_array(data)],
                )
                .unwrap();
            assert!(r.success, "{name} -O{level}: {:?}", r.exception);
            assert_eq!(
                num_bigint::BigUint::from_bytes_le(&r.return_data),
                expected.into()
            );
        }
    }
}

#[test]
fn independent_calldata_buffers_cannot_share_an_absolute_pointer() {
    for body in [
        "let p := a.offset let q := b.offset value := sub(p,q)",
        "let p := a.offset if b.length { p := b.offset } value := calldataload(p)",
        "let p := a.offset value := p",
        "let p := a.offset value := lt(p, b.offset)",
    ] {
        let src = format!("pragma solidity ^0.8.24; contract C {{ function read(bytes calldata a, bytes calldata b) external pure returns(uint value) {{ assembly {{ {body} }} }} }}");
        let artifact = &compile_contracts(&src, false, 2).unwrap()[0];
        assert!(
            artifact
                .warnings
                .iter()
                .any(|w| w.message.contains("compiled as no-op")),
            "{body}"
        );
    }
}

#[test]
fn merged_library_constants_keep_solidity_and_yul_scope() {
    let src = include_str!("fixtures/solidity_compat/LibraryScopes.sol");
    let cases: Vec<(String, u64)> =
        serde_json::from_str(include_str!("fixtures/solidity_compat/scope_cases.json")).unwrap();
    let left = src.find("library Left").unwrap();
    let right = src.find("library Right").unwrap();
    let host = src.find("contract LibraryScopes").unwrap();
    let reversed = [
        &src[..left],
        &src[right..host],
        &src[left..right],
        &src[host..],
    ]
    .concat();
    for source in [src, &reversed] {
        for level in 0..=3 {
            let artifact = &compile_contracts(source, false, level).unwrap()[0];
            assert!(
                !artifact
                    .warnings
                    .iter()
                    .any(|warning| warning.message.contains("compiled as no-op")
                        || warning.message.contains("conflicting duplicate constant")),
                "{:?}",
                artifact.warnings
            );
            for (method, expected) in &cases {
                let mut rt = NeoRuntime::new(RuntimeConfig::default()).unwrap();
                let result = rt
                    .call_method(
                        &artifact.bytecode,
                        &artifact.tokens,
                        &artifact.manifest,
                        method,
                        &[],
                    )
                    .unwrap();
                assert!(result.success, "{method} -O{level}: {:?}", result.exception);
                assert_eq!(
                    num_bigint::BigUint::from_bytes_le(&result.return_data),
                    (*expected).into(),
                    "{method} -O{level}"
                );
            }
        }
    }
}

#[test]
fn a_missing_library_constant_cannot_resolve_to_host_state() {
    let source = r#"pragma solidity ^0.8.24;
        library L { uint constant OTHER = 3; }
        contract C {
            uint constant VALUE = 7;
            function bad() external pure returns(uint) { return L.VALUE; }
        }"#;
    assert!(compile_contracts(source, false, 2).is_err());
}

#[test]
fn library_merging_keeps_file_constants_and_storage_separate() {
    for decl in [
        "uint256 constant VALUE = 5; contract C {",
        "contract C { uint256 public VALUE;",
    ] {
        let source = format!(
            r#"pragma solidity ^0.8.24;
            library L {{
                uint256 constant VALUE = 7;
                function read() internal pure returns(uint256) {{ return VALUE; }}
            }}
            {decl}
                function run() external view returns(uint256) {{
                    return VALUE * 100 + L.read() * 10 + L.VALUE;
                }}
            }}"#
        );
        let (success, data, error) = compile_and_run(&source, "run", &[]);
        assert!(success, "{error:?}");
        let expected = if decl.contains("public") { 77u32 } else { 577 };
        assert_eq!(num_bigint::BigUint::from_bytes_le(&data), expected.into());
    }
}

#[test]
fn library_error_selectors_and_reverts_keep_the_declared_abi() {
    use sha3::{Digest, Keccak256};
    let source = r#"pragma solidity ^0.8.24;
        library First {
            error Problem(uint8 code);
            function first() internal pure returns(bytes4) { return Problem.selector; }
            function fail() internal pure { revert Problem(9); }
        }
        library Second {
            error Problem(address who, bytes4 operation, bytes reason, bytes details);
            function second() internal pure returns(bytes4) { return Problem.selector; }
        }
        contract C {
            error Problem(uint256 code);
            function selectors() external pure returns(bool) {
                return First.first() == First.Problem.selector &&
                    Second.second() == Second.Problem.selector &&
                    First.Problem.selector == bytes4(keccak256("Problem(uint8)")) &&
                    Second.Problem.selector == bytes4(keccak256("Problem(address,bytes4,bytes,bytes)")) &&
                    Problem.selector == bytes4(keccak256("Problem(uint256)"));
            }
            function failFirst() external pure { First.fail(); }
            function failQualified() external pure { revert First.Problem(9); }
        }"#;
    let (success, result, err) = compile_and_run(source, "selectors", &[]);
    assert!(success, "{err:?}");
    assert_eq!(result.first(), Some(&1));
    for method in ["failFirst", "failQualified"] {
        let (success, result, _) = compile_and_run(source, method, &[]);
        assert!(!success);
        assert_eq!(
            result.get(..4),
            Some(&Keccak256::digest(b"Problem(uint8)")[..4])
        );
        assert_eq!(result.len(), 36);
        assert_eq!(result.last(), Some(&9));
    }
}

#[test]
fn raw_boolean_return_slices_preserve_non_word_lengths() {
    let source = r#"pragma solidity ^0.8.24;
        contract C {
            function raw(uint256 length) external pure returns(bool) {
                assembly { mstore(0, not(0)) mstore(32, 1) return(0, length) }
            }
        }"#;
    let mut expected = vec![255; 32];
    expected.extend([0; 31]);
    expected.push(1);
    for length in [0u8, 1, 31, 33, 64] {
        let (success, raw, exception) =
            compile_and_run(source, "raw", &[StackItem::Integer(length.into())]);
        assert!(success, "{exception:?}");
        assert_eq!(raw, expected[..length as usize], "length {length}");
    }
}

#[test]
fn unrecognized_token_frames_are_not_dispatched_as_transfers() {
    let src = r#"pragma solidity ^0.8.24;
        contract C {
            function run(address token, address to, uint256 amount) external returns(bool ok) {
                bytes memory data = abi.encodeWithSelector(0xa9059cbb, to, amount);
                assembly { ok := call(gas(), token, 0, add(data,32), mload(data), 0, 32) }
            }
        }"#;
    let skipped = |s: &str| {
        compile_contracts(s, false, 2).unwrap()[0]
            .warnings
            .iter()
            .any(|w| w.message.contains("compiled as no-op"))
    };
    assert!(!skipped(src));
    for changed in [
        src.replace("0xa9059cbb", "0xa9059cbc"),
        src.replace("add(data,32)", "add(data,31)"),
        src.replace("token, 0,", "token, 1,"),
        src.replace("to, amount);", "amount, to);"),
        src.replace("mload(data)", "mload(0x40)"),
    ] {
        assert!(skipped(&changed), "{changed}");
    }
}

#[test]
fn mapping_assembly_and_typed_access_share_nested_signed_keys() {
    let src = r#"pragma solidity ^0.8.24;
    contract C {
        mapping(uint256 => mapping(int16 => uint256)) data;
        function f() external returns (uint256 result) {
            mapping(int16 => uint256) storage words = data[9];
            words[-2] = 42;
            data[8][-2] = 90;
            assembly {
                mstore(0, sub(0, 2))
                mstore(32, words.slot)
                let p := keccak256(0, 64)
                sstore(p, xor(sload(p), 4))
            }
            assembly {
                mstore(0, sub(0, 2))
                mstore(32, words.slot)
                let p := keccak256(0, 64)
                result := sload(p)
            }
            require(data[9][-2] == 46 && data[8][-2] == 90);
        }
    }"#;
    let (ok, bytes, error) = compile_and_run(src, "f", &[]);
    assert!(ok, "{error:?}");
    assert_eq!(i64::from_le_bytes(bytes[..8].try_into().unwrap()), 46);
}

#[test]
fn packed_slot_roundtrip_preserves_sign_and_next_field() {
    let src = r#"pragma solidity ^0.8.24;
    contract C {
        struct Entry { int64 low; uint64 mid; int128 high; uint256 next; }
        mapping(uint256 => Entry) data;
        function f() external returns (uint256) {
            Entry storage item = data[2];
            item.next = 77;
            assembly { sstore(item.slot, or(shl(128, sub(0, 3)), 0xffffffffffffffff)) }
            require(item.low == -1 && item.mid == 0 && item.high == -3);
            item.mid = 17;
            uint256 matched;
            assembly {
                let expected := or(shl(128, sub(0, 3)), or(shl(64, 17), 0xffffffffffffffff))
                matched := eq(sload(item.slot), expected)
            }
            return matched * 100 + item.next;
        }
    }"#;
    let (ok, bytes, error) = compile_and_run(src, "f", &[]);
    assert!(ok, "{error:?}");
    assert_eq!(i64::from_le_bytes(bytes[..8].try_into().unwrap()), 177);
}

#[test]
fn saved_and_inline_static_tuple_payloads_have_identical_heads_and_tails() {
    let src = r#"pragma solidity ^0.8.24;
    struct Pair { int24 tick; bool flag; }
    interface I { function run(Pair calldata p, bytes calldata tail) external; }
    contract C {
        function f() external pure returns (uint256) {
            Pair memory p = Pair(-3, false);
            bytes memory saved = abi.encodeCall(I.run, (p, hex"0102"));
            require(keccak256(saved) == keccak256(abi.encodeCall(I.run, (p, hex"0102"))));
            require(saved[35] == 0xfd && saved[67] == 0 && saved[99] == 0x60 && saved[131] == 0x02);
            return saved.length;
        }
    }"#;
    let (ok, bytes, error) = compile_and_run(src, "f", &[]);
    assert!(ok, "{error:?}");
    assert_eq!(i64::from_le_bytes(bytes[..8].try_into().unwrap()), 164);
}

#[test]
fn interface_field_uses_library_extension_when_callback_has_different_arity() {
    let src = r#"pragma solidity ^0.8.24;
    interface I { function notify(address sender, uint256 val) external; }
    struct Key { I receiver; }
    library L {
        function notify(I self, uint256 val) internal pure returns (bytes memory) {
            require(address(self) == address(7) && val == 43);
            return hex"001122ff";
        }
    }
    contract C {
        using L for I;
        function f() external pure returns (uint256) {
            Key memory key = Key(I(address(7)));
            bytes memory result = key.receiver.notify(43);
            return result.length;
        }
    }"#;
    let (ok, bytes, error) = compile_and_run(src, "f", &[]);
    assert!(ok, "{error:?}");
    assert_eq!(i64::from_le_bytes(bytes[..8].try_into().unwrap()), 4);
}

#[test]
fn yul_struct_hash_matches_abi_and_packed_bytes_keep_leading_zeroes() {
    let src = r#"pragma solidity ^0.8.24;
    contract C {
        struct Key { address target; uint24 fee; int24 spacing; }
        bytes32 value;
        function f() external returns (uint256 result) {
            Key memory key = Key(address(1), 3000, -60);
            bytes32 id;
            assembly { id := keccak256(key, 96) }
            require(id == keccak256(abi.encode(key.target, key.fee, key.spacing)));
            bytes32 word;
            assembly { word := or(shl(208, 3000), 42) }
            value = word;
            return unpack(value);
        }
        function unpack(bytes32 word) internal pure returns (uint256 result) {
            assembly { result := add(shr(208, word), and(word, 255)) }
        }
    }"#;
    let (ok, bytes, error) = compile_and_run(src, "f", &[]);
    assert!(ok, "{error:?}");
    assert_eq!(i64::from_le_bytes(bytes[..8].try_into().unwrap()), 3042);
}

#[test]
fn tuple_assignments_update_memory_fields_and_elements() {
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.26;
contract C {
    struct Step { uint256 amount; bool initialized; }
    function step() internal pure returns (uint256, bool, uint256) {
        return (17, true, 25);
    }
    function f() external pure returns (uint256) {
        Step memory s;
        uint256[] memory values = new uint256[](2);
        (s.amount, s.initialized, values[1]) = step();
        require(s.initialized && values[0] == 0);
        return s.amount + values[1];
    }
}"#;
    let (ok, rd, exc) = compile_and_run(src, "f", &[]);
    assert!(ok, "{exc:?}");
    assert_eq!(i64::from_le_bytes(rd[..8].try_into().unwrap()), 42);
}

#[test]
fn nested_mapping_struct_copy_and_delete_use_the_same_field_slots() {
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.26;
contract C {
    struct Tick { uint256 gross; int256 net; }
    struct Pool { mapping(int24 => Tick) ticks; }
    mapping(uint256 => Pool) pools;
    int24 index;
    function next() internal returns (int24) { ++index; return index; }
    function f() external returns (uint256) {
        pools[5].ticks[next()] = Tick(45, -3);
        pools[5].ticks[2].gross = 17;
        Tick memory snapshot = pools[5].ticks[1];
        require(snapshot.net == -3 && pools[5].ticks[1].gross == 45);
        index = 0;
        delete pools[5].ticks[next()];
        require(index == 1 && pools[5].ticks[2].gross == 17);
        require(pools[5].ticks[1].net == 0 && pools[5].ticks[1].gross == 0);
        return snapshot.gross - 3;
    }
}"#;
    let (ok, rd, exc) = compile_and_run(src, "f", &[]);
    assert!(ok, "{exc:?}");
    assert_eq!(i64::from_le_bytes(rd[..8].try_into().unwrap()), 42);
}

#[test]
fn addresses_sort_as_unsigned_words_after_transient_loads() {
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.26;
contract C {
    function f() external returns (uint256) {
        address high;
        assembly {
            tstore(1, shl(159, 1))
            high := tload(1)
        }
        address low = address(7);
        require(low < high && high > low && high >= low && low <= high);
        return 42;
    }
}"#;
    let (ok, rd, exc) = compile_and_run(src, "f", &[]);
    assert!(ok, "{exc:?}");
    assert_eq!(i64::from_le_bytes(rd[..8].try_into().unwrap()), 42);
}

#[test]
fn yul_memory_array_length_shrinks_aliases_and_rejects_growth() {
    let src = r#"pragma solidity ^0.8.24;
contract C {
    function trim(uint[] memory values, uint used) internal pure returns (uint afterSize) {
        assembly {
            mstore(values, used)
            afterSize := mload(values)
        }
    }
    function run(uint used) external pure returns (uint) {
        uint[] memory values = new uint[](4);
        values[0] = 9;
        uint[] memory other = values;
        uint beforeSize;
        assembly { beforeSize := mload(other) }
        uint current = trim(values, used);
        uint first = used == 0 ? 0 : other[0];
        return beforeSize * 1000 + current * 100 + other.length * 10 + first;
    }
}"#;
    for (n, expect) in [(4, 4449u64), (2, 4229), (0, 4000)] {
        let (ok, bytes, err) = compile_and_run(src, "run", &[StackItem::Integer(n)]);
        assert!(ok, "trim to {n} failed: {err:?}");
        assert_eq!(num_bigint::BigUint::from_bytes_le(&bytes), expect.into());
    }
    for n in [5, -1] {
        assert!(!compile_and_run(src, "run", &[StackItem::Integer(n)]).0);
    }
}

#[test]
fn yul_word_assignments_restore_solidity_hash160() {
    let src = r#"pragma solidity ^0.8.20;
    contract C {
        function unpack(bytes32 args) external pure returns(address user) {
            assembly { user := and(shr(32, args), 0xffffffffffffffffffffffffffffffffffffffff) }
        }
        function raw(bytes32 args) external pure returns(address user) {
            assembly { user := args }
        }
        function pair() external pure returns(address user) {
            uint n;
            assembly {
                function decode() -> x, y { x := not(0) y := 3 }
                user, n := decode()
            }
            require(n == 3);
        }
        function replace(address input) external pure returns(address) {
            assembly { input := 7 }
            return input;
        }
    }"#;
    let mut arg = [0u8; 32];
    for (i, v) in arg.iter_mut().enumerate() {
        *v = i as u8;
    }
    for high in [0, 1, 127, 128, 255] {
        arg[8] = high;
        arg[12] = high;
        for (method, start) in [("unpack", 8), ("raw", 12)] {
            let (ok, out, err) =
                compile_and_run(src, method, &[StackItem::byte_array(arg.to_vec())]);
            assert!(ok, "{method}: {err:?}");
            let expected: Vec<_> = arg[start..start + 20].iter().rev().copied().collect();
            assert_eq!(out, expected, "{method} high byte {high}");
        }
    }
    let (ok, out, err) = compile_and_run(src, "pair", &[]);
    assert!(ok, "{err:?}");
    assert_eq!(out, [255; 20]);
    let (ok, out, err) = compile_and_run(src, "replace", &[StackItem::byte_array(vec![0; 20])]);
    assert!(ok, "{err:?}");
    let mut expected = [0; 20];
    expected[0] = 7;
    assert_eq!(out, expected);
}
