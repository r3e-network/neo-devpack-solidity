//! Solidity library and literal compatibility exercised without a node.
#![cfg(feature = "runtime")]

use neo_devpack_solidity::cli::compile_contracts;
use neo_devpack_solidity::runtime::{NeoRuntime, RuntimeConfig};
use num_bigint::BigUint;

fn check_run(source: &str, expected: u64) {
    check_contract(source, "C", expected);
}

#[test]
fn yul_selector_calls_require_matching_offsets_and_declared_abi() {
    let source = r#"
        pragma solidity ^0.8.24;
        interface ICheck {
            function check(bytes32 digest, bytes calldata data) external view returns (bytes4);
        }
        contract C {
            function verify(address recipient, bytes32 hash, bytes memory input) external view returns (bool result) {
                bytes4 id = ICheck.check.selector;
                uint n = input.length;
                assembly {
                    let p := mload(64)
                    mstore(p,id)
                    mstore(add(p,4),hash)
                    mstore(add(p,36),64)
                    mcopy(add(p,68),input,add(n,32))
                    let ok := staticcall(gas(), recipient, p, add(n,100), 0, 32)
                    result := and(ok, and(gt(returndatasize(),31), eq(mload(0),id)))
                }
            }
        }"#;
    let compile = |s: &str| {
        let contracts = compile_contracts(s, false, 2).unwrap();
        let c = contracts
            .iter()
            .find(|art| art.metadata.name == "C")
            .unwrap();
        let skipped = c
            .warnings
            .iter()
            .any(|w| w.message.contains("compiled as no-op"));
        let call = c.manifest["permissions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["methods"] == serde_json::json!(["check"]));
        (skipped, call)
    };
    assert_eq!(compile(source), (false, true));
    for (from, to) in [
        ("returns (bytes4)", "returns (uint)"),
        ("add(p,68)", "add(p,67)"),
        ("add(n,100)", "add(n,96)"),
        ("gt(returndatasize(),31)", "gt(returndatasize(),30)"),
        ("input.length", "input.length + 1"),
    ] {
        assert_eq!(compile(&source.replace(from, to)), (true, false), "{from}");
    }
}

#[test]
fn last_call_bytes_are_available_before_the_first_assembly_block() {
    check_contract(
        include_str!("fixtures/solidity_compat/CallResults.sol"),
        "CallResults",
        3286,
    );
}

#[test]
fn calldata_word_reads_and_overlapping_copies() {
    use neo_devpack_solidity::runtime::types::StackItem;
    let src = include_str!("fixtures/solidity_compat/CalldataWords.sol");
    let mut bytes: Vec<u8> = (0..32).collect();
    bytes[0] = 128;
    bytes.extend([254, 171, 255]);
    for level in [0, 2] {
        let contracts = compile_contracts(src, false, level).unwrap();
        let art = &contracts[0];
        assert!(!art
            .warnings
            .iter()
            .any(|w| w.message.contains("compiled as no-op")));
        let mut rt = NeoRuntime::new(RuntimeConfig::default()).unwrap();
        let result = rt
            .call_method(
                &art.bytecode,
                &art.tokens,
                &art.manifest,
                "inspect",
                &[StackItem::byte_array(bytes.clone()), StackItem::Integer(32)],
            )
            .unwrap();
        assert!(result.success, "fault at -O{level}: {:?}", result.exception);
        assert_eq!(
            BigUint::from_bytes_le(&result.return_data),
            BigUint::from(25435u32)
        );
    }
}

#[test]
fn pointer_loops_allocate_bytes_and_keep_adjacent_writes() {
    check_contract(
        include_str!("fixtures/solidity_compat/CursorBytes.sol"),
        "CursorBytes",
        769,
    );
}

#[test]
fn assembly_writes_are_visible_to_solidity_aliases_and_later_blocks() {
    check_contract(
        include_str!("fixtures/solidity_compat/MemoryWords.sol"),
        "MemoryWords",
        4865,
    );
}

#[test]
fn value_type_wrap_and_unwrap_preserve_fixed_byte_order() {
    check_run(
        r#"
        pragma solidity ^0.8.24;
        type Prefix is bytes2;
        library Kinds { type Word is bytes4; }
        contract C {
            function run() external pure returns (uint) {
                Prefix p = Prefix.wrap(0x1234);
                Kinds.Word w = Kinds.Word.wrap(0x89abcdef);
                require(uint16(Prefix.unwrap(p)) == 4660);
                return uint32(Kinds.Word.unwrap(w));
            }
        }"#,
        0x89abcdef,
    );
}

#[test]
fn dynamic_memory_words_read_length_and_pad_without_mutating_source() {
    check_run(
        r#"
        pragma solidity ^0.8.24;
        contract C {
            function run() external pure returns (uint) {
                bytes memory data = hex"010203ff";
                uint n;
                uint first;
                uint last;
                uint afterEnd;
                assembly {
                    n := mload(data)
                    first := byte(0, mload(add(data, 32)))
                    last := byte(0, mload(add(add(data, 32), 3)))
                    afterEnd := mload(add(add(data, 32), 4))
                }
                require(data[0] != 0 && uint8(data[3]) == 255);
                return n*10000 + first*1000 + last + afterEnd;
            }
        }"#,
        41255,
    );
}

#[test]
fn modexp_word_frame_handles_unsigned_operands_and_rejects_other_calls() {
    let source = r#"
        pragma solidity ^0.8.24;
        contract C {
            function power(uint x, uint n, uint d) private view returns (bool pass, uint word) {
                assembly {
                    let p := mload(64)
                    mstore(p, 32)
                    mstore(add(p,32),32)
                    mstore(add(p,64),32)
                    mstore(add(p,96),x)
                    mstore(add(p,128),n)
                    mstore(add(p,160),d)
                    pass := staticcall(gas(),5,p,192,0,32)
                    word := mload(0)
                }
            }
            function run() external view returns (uint) {
                (bool ok, uint value) = power(3, 4, 0);
                require(ok && value == 0);
                (, uint a) = power(type(uint256).max, 3, 97);
                (, uint b) = power(2, (uint256(1) << 255) + 13, 97);
                (, uint c) = power(123, 13, 1009);
                (, uint d) = power(2, 3, type(uint256).max);
                return a * 1000000 + b * 10000 + c * 10 + d;
            }
        }"#;
    check_run(source, 78_855_058);
    let changed = source.replace("gas(),5,p,192", "gas(),6,p,192");
    let contracts = compile_contracts(&changed, false, 2).unwrap();
    assert!(contracts[0]
        .warnings
        .iter()
        .any(|w| w.message.contains("compiled as no-op")));

    // A short call is still a valid EIP-198 input. The last byte of
    // modulus 0x0101 is absent, so 3^6 is reduced modulo 0x0100.
    let (prefix, _) = source.split_once("(bool ok, uint value)").unwrap();
    let short = prefix.replace("gas(),5,p,192", "gas(),5,p,191")
        + "(bool ok, uint value) = power(3, 6, 257); require(ok); return value; } }";
    check_run(&short, 217);
}

#[test]
fn empty_calldata_resets_the_selected_slice_only() {
    let source = r#"
        pragma solidity ^0.8.24;
        contract C {
            function empty() internal pure returns(string calldata s) {
                assembly { s.length := 0 s.offset := 0 }
            }
            function run(bytes calldata a, bytes calldata b) external pure returns(uint) {
                assembly { a.offset := 0 a.length := 0 }
                return a.length * 10 + b.length + bytes(empty()).length;
            }
        }"#;
    use neo_devpack_solidity::runtime::types::StackItem;
    for level in [0, 2] {
        let contracts = compile_contracts(source, false, level).unwrap();
        let art = &contracts[0];
        assert!(!art
            .warnings
            .iter()
            .any(|w| w.message.contains("compiled as no-op")));
        let mut runtime = NeoRuntime::new(RuntimeConfig::default()).unwrap();
        let args = [
            StackItem::byte_array(vec![1, 2]),
            StackItem::byte_array(vec![3, 4, 5]),
        ];
        let result = runtime
            .call_method(&art.bytecode, &art.tokens, &art.manifest, "run", &args)
            .unwrap();
        assert!(result.success, "{:?}", result.exception);
        assert_eq!(
            BigUint::from_bytes_le(&result.return_data),
            BigUint::from(3u8)
        );
    }
}

#[test]
fn sequential_blocks_share_slots_without_clobbering_live_loop_values() {
    let mut source = String::from(
        "pragma solidity ^0.8.24; contract C {
            function run() external pure returns (uint) {
                uint32 result = 0;
                for (uint32 i = 0; i < 2; ++i) { unchecked {",
    );
    for n in 1..=300 {
        source.push_str(&format!("{{ uint32 x = {n}; result = result ^ (x + i); }}"));
    }
    source.push_str("} } return result; } }");
    check_run(&source, 1 ^ 301);
}

#[test]
fn a_computed_slot_is_not_mistaken_for_a_transparent_pointer() {
    let source = r#"
        pragma solidity ^0.8.24;
        contract C {
            struct Cell { uint value; }
            function shifted(bytes32 key) internal pure returns (Cell storage ptr) {
                assembly { ptr.slot := add(key, 1) }
            }
            function run() external view returns (uint) {
                return shifted(bytes32(uint256(42))).value;
            }
        }"#;
    let contracts = compile_contracts(source, false, 2).unwrap();
    assert!(contracts[0]
        .warnings
        .iter()
        .any(|w| w.code.as_deref() == Some("INVALID_STORAGE_RETURN")));
}

#[test]
fn keyed_storage_views_capture_once_and_share_the_underlying_slot() {
    check_run(
        r#"
        pragma solidity ^0.8.24;
        library Views {
            struct Counter { uint value; }
            struct Other { uint amount; }
            function counter(bytes32 k) internal pure returns (Counter storage p) {
                assembly { p.slot := k }
            }
            function other(bytes32 k) internal pure returns (Other storage p) {
                assembly { p.slot := k }
            }
        }
        contract C {
            using Views for bytes32;
            uint calls;
            function key() private returns(bytes32) {
                calls++;
                return bytes32(uint256(10));
            }
            function run() external returns (uint) {
                bytes32 a = bytes32(uint256(10));
                bytes32 b = bytes32(uint256(11));
                Views.Counter storage s = Views.counter(key());
                s.value = 35;
                s.value += 7;
                b.counter().value = 9;
                Views.Other memory copy = Views.other(a);
                delete Views.counter(b).value;
                return calls * 10000 + copy.amount * 100 + a.other().amount + b.counter().value;
            }
        }"#,
        14242,
    );
}

#[test]
fn borrowed_storage_views_write_through_scalar_and_indexed_arguments() {
    check_run(
        r#"
        pragma solidity ^0.8.24;
        library Views {
            struct Text { string value; }
            function borrow(string storage x) internal pure returns (Text storage p) {
                assembly { p.slot := x.slot }
            }
            function set(string memory v, string storage x) internal {
                borrow(x).value = v;
            }
        }
        contract C {
            string label;
            mapping(uint => string) names;
            function run() external returns (uint) {
                string storage current = names[1];
                Views.set("one", current);
                current = label;
                Views.set("alpha", current);
                require(bytes(current).length == 5);
                Views.Text storage peer = Views.borrow(names[2]);
                peer.value = "xy";
                return bytes(label).length * 100 + bytes(names[1]).length * 10 + bytes(names[2]).length;
            }
        }"#,
        532,
    );
}

fn check_contract(source: &str, name: &str, expected: u64) {
    for level in [0, 2] {
        let contracts = compile_contracts(source, false, level).expect("compile");
        let art = contracts.iter().find(|a| a.metadata.name == name).unwrap();
        let mut runtime = NeoRuntime::new(RuntimeConfig::default()).unwrap();
        let result = runtime
            .call_method(&art.bytecode, &art.tokens, &art.manifest, "run", &[])
            .unwrap();
        assert!(result.success, "fault at -O{level}: {:?}", result.exception);
        assert_eq!(
            BigUint::from_bytes_le(&result.return_data),
            BigUint::from(expected)
        );
    }
}

#[test]
fn indirect_storage_slot_getter_aliases_a_literal_after_inheritance() {
    check_run(
        r#"
        pragma solidity ^0.8.24;
        abstract contract Base {
            struct Data { uint value; }
            bytes32 private constant ROOT = 0x1111111111111111111111111111111111111111111111111111111111111111;
            function root() internal pure virtual returns(bytes32) { return ROOT; }
            function data() internal pure returns (Data storage d) {
                bytes32 slot = root();
                assembly { d.slot := slot }
            }
        }
        contract C is Base {
            function root() internal pure override returns(bytes32) {
                return 0x2222222222222222222222222222222222222222222222222222222222222222;
            }
            function same() internal pure returns(Data storage d) {
                assembly { d.slot := 0x2222222222222222222222222222222222222222222222222222222222222222 }
            }
            function run() external returns(uint) {
                data().value = 73;
                return same().value;
            }
        }
    "#,
        73,
    );
}

#[test]
fn yul_overlapping_mstores_keep_bytes32_and_string_order() {
    check_run(
        r#"
        pragma solidity ^0.8.24;
        contract C {
            function run() external pure returns(uint) {
                bytes32 data = hex"1122334455667788990011223344556677889900112233445566778899001122";
                uint a; uint b;
                assembly {
                    mstore(0, hex"19_01")
                    mstore(2, data)
                    a := shr(224, mload(0))
                    mstore(0, "AB")
                    b := shr(240, mload(0))
                }
                return a + b;
            }
        }
    "#,
        0x19011122 + 0x4142,
    );
}

#[test]
fn mixed_integer_width_widens_in_nested_expressions() {
    check_run(
        r#"
        pragma solidity ^0.8.24;
        contract C {
            function run() external pure returns(uint) {
                uint8 a = 250;
                uint16 b = 400;
                uint16 c = (a + b) * 2;
                unchecked { return (a + b) * 2 + c; }
            }
        }
    "#,
        2600,
    );
}

#[test]
fn nested_yul_arithmetic_keeps_full_words_and_zero_modulus_semantics() {
    check_run(
        r#"
        pragma solidity ^0.8.24;
        contract C {
            function run() external pure returns (uint r) {
                assembly {
                    let high := add(0x7fffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff, 1)
                    let a := mulmod(high, 2, 97)
                    let b := mulmod(mulmod(sub(0,1), 2, 97), 5, 97)
                    let c := mulmod(mul(high,2), 8, 97)
                    r := add(add(mul(a, 100), b), add(c, mulmod(a,b,0)))
                }
            }
        }
    "#,
        6118,
    );
}

#[test]
fn qualified_constant_and_comparator_have_their_declared_types() {
    check_run(
        r#"
        pragma solidity ^0.8.24;
        library Helpers {
            uint internal constant A = 13;
            function lt(uint a, uint b) internal pure returns (bool) {return a < b;}
        }
        contract C {
            function choose(uint n) internal pure returns (uint) {return n;}
            function choose(int) internal pure returns (uint) {return 77;}
            function f(uint n, function(uint,uint) internal pure returns(bool) cmp)
                internal pure returns (uint) {return cmp(n, 14) ? n : 0;}
            function f(address, function(uint,uint) internal pure returns(bool))
                internal pure returns (uint) {return 88;}
            function run() external pure returns (uint) {
                return f(choose(Helpers.A), Helpers.lt);
            }
        }
    "#,
        13,
    );
}

#[test]
fn yul_byte_has_big_endian_indexes_and_zero_padding() {
    check_run(
        r#"
        pragma solidity ^0.8.24;
        contract C {
            bytes4 private constant TABLE = "0123";
            function run() external pure returns(uint r) {
                assembly {
                    r := add(byte(30, 0x1234), byte(31, 0x1234))
                    r := add(r, byte(32, 0xff))
                    r := add(r, byte(2, TABLE))
                    r := add(r, byte(4, TABLE))
                }
            }
        }
    "#,
        120,
    );
}

#[test]
fn typed_yul_buffer_writes_and_loads_cross_block_boundaries() {
    check_run(
        r#"
        pragma solidity ^0.8.24;
        contract C {
            function run() external pure returns(uint) {
                bytes memory b = new bytes(320);
                uint p;
                uint len = b.length;
                assembly { p := add(add(b, 32), len) }
                p--;
                assembly { mstore8(p, 0x1f3) }
                bytes32 tail;
                assembly { tail := mload(add(add(b, 32), 318)) }
                return uint8(tail[1]) * uint256(1000) + uint8(tail[2]);
            }
        }
    "#,
        243000,
    );
}

#[test]
fn array_cursors_work_across_internal_calls_and_do_not_alias_scratch() {
    check_run(
        r#"
        pragma solidity ^0.8.24;
        contract C {
            function first(uint[] memory a) internal pure returns(uint ptr) {
                assembly { ptr := add(a, 32) }
            }
            function copy(uint p, uint q) internal pure returns(uint r) {
                assembly { mstore(q, mload(p)) r := mload(q) }
            }
            function run() external pure returns (uint) {
                uint[] memory a = new uint[](2);
                uint[] memory b = new uint[](1);
                a[1] = 27;
                uint x = first(a);
                uint y = first(b);
                if (first(a) != x || x == y) return 100;
                uint z = copy(x + 32, y);
                return z + b[0] + copy(0, 32);
            }
        }
    "#,
        54,
    );
}

#[test]
fn array_length_alias_and_storage_snapshot_keep_mapping_keys() {
    check_run(
        r#"
        pragma solidity ^0.8.24;
        library List {
            struct Data { uint[] items; }
            function reset(uint[] storage a, uint n) internal {
                assembly { sstore(a.slot, n) }
            }
            function snapshot(Data storage d) internal view returns (uint[] memory) {
                return d.items;
            }
        }
        contract C {
            mapping(uint => List.Data) lists;
            function run() external returns(uint) {
                lists[4].items.push(19);
                lists[4].items.push(23);
                lists[7].items.push(1);
                uint[] memory saved = List.snapshot(lists[4]);
                uint[] memory other = lists[7].items;
                List.reset(lists[4].items, 0);
                if (lists[4].items.length != 0 || lists[7].items.length != 1) return 100;
                return saved[0]+saved[1]+other[0];
            }
        }
    "#,
        43,
    );
}

#[test]
fn library_pointer_and_bytes_overloads_dispatch_by_type() {
    check_run(
        r#"
        pragma solidity ^0.8.20;
        library Predicates {
            function lt(uint x, uint y) internal pure returns (bool) { return x < y; }
        }
        library Bytes {
            function count(uint) internal pure {}
            function count(bytes memory data) internal pure returns (uint) { return data.length; }
            function test(function(uint,uint) internal pure returns (bool) pred) internal pure returns (bool) {
                return pred(3,7);
            }
        }
        contract C {
            using Bytes for bytes;
            function run() external pure returns (uint) {
                bytes memory b = hex"123456";
                return Bytes.test(Predicates.lt) ? b.count() * 10 + Bytes.count(b) : 0;
            }
        }
    "#,
        33,
    );
}

#[test]
fn overloaded_storage_helpers_write_the_selected_slot() {
    check_run(
        r#"
        pragma solidity ^0.8.20;
        library Counters {
            struct Left { uint n; }
            struct Right { uint n; }
            function bump(Left storage x) internal { x.n += 2; }
            function bump(Right storage x) internal { x.n += 7; }
        }
        contract C {
            using Counters for Counters.Left;
            Counters.Left a;
            Counters.Right b;
            function run() external returns (uint) {
                a.bump();
                Counters.bump(b);
                return a.n * 10 + b.n;
            }
        }
    "#,
        27,
    );
}

#[test]
fn denominated_literals_scale_before_integer_conversion() {
    let source = r#"
        pragma solidity ^0.8.20;
        contract C {
            function run() external pure returns (uint) {
                return 1e-3 ether + .5 gwei + 1e-1 minutes + 2 wei;
            }
        }
    "#;
    check_run(source, 1_000_000_500_000_008);
    let contracts = compile_contracts(source, false, 2).unwrap();
    assert_eq!(
        contracts[0]
            .warnings
            .iter()
            .filter(|w| w.code.as_deref() == Some("W_ETHER_UNITS"))
            .count(),
        1
    );
    let fractional = source.replace("1e-3 ether + .5 gwei + 1e-1 minutes + 2 wei", "1e-1 wei");
    assert!(compile_contracts(&fractional, false, 2).is_err());
}

#[test]
fn namespaced_struct_fields_share_only_their_own_root() {
    check_contract(
        include_str!("fixtures/solidity_compat/Space.sol"),
        "Space",
        73691,
    );
}

#[test]
fn transient_scalars_and_yul_survive_internal_calls() {
    check_contract(
        include_str!("fixtures/solidity_compat/Ephemeral.sol"),
        "Ephemeral",
        654,
    );
}

#[test]
fn storage_helper_captures_dynamic_keys_once_and_restores_bindings() {
    check_run(
        r#"
        pragma solidity ^0.8.24;
        library Lists {
            struct List { uint[] values; }
            function put(List storage self, uint key) internal returns (uint result) {
                self.values.push(key);
                result = self.values.length;
            }
        }
        contract C {
            using Lists for Lists.List;
            struct Group { mapping(uint => Lists.List) lists; }
            mapping(uint => Group) groups;
            uint calls;
            function next() internal returns(uint) { return ++calls; }
            function run() external returns (uint) {
                uint key = 2;
                uint count = groups[next()].lists[key].put(9);
                Lists.List storage l = groups[1].lists[key];
                key = 3;
                l.put(7);
                return calls*1000 + count*100 + l.values[0]*10 + groups[1].lists[2].values[1];
            }
        }
    "#,
        1197,
    );
}

#[test]
fn yul_word_arrays_return_as_vm_arrays() {
    check_run(
        r#"
        pragma solidity ^0.8.24;
        contract C {
            function singleton(uint x) internal pure returns(uint[] memory values) {
                assembly {
                    values := mload(64)
                    mstore(values, 1)
                    mstore(add(values,32), x)
                    mstore(64,add(values,64))
                }
            }
            function read(uint[] memory values, uint i) internal pure returns(uint v) {
                assembly { v := mload(add(add(values,32),mul(i,32))) }
            }
            function run() external pure returns(uint) {
                uint[] memory a = singleton(42);
                return a.length * 100 + read(a,0);
            }
        }
    "#,
        142,
    );
}

#[test]
fn static_library_tuple_and_mixed_case_set_method() {
    check_run(
        r#"
        pragma solidity ^0.8.24;
        library Ops {
            struct Set { uint v; }
            function set(Set storage s, uint v) internal { s.v = v; }
            function pair(uint x) internal pure returns (bool, uint) {
                return (x == 4, x + 5);
            }
        }
        contract C {
            using Ops for Ops.Set;
            Ops.Set s;
            function run() external returns (uint) {
                s.set(4);
                (bool ok, uint n) = Ops.pair(s.v);
                return ok ? n : 0;
            }
        }
    "#,
        9,
    );
}

#[test]
fn transient_values_are_reset_between_invocations() {
    let source = r#"
        pragma solidity ^0.8.28;
        contract C {
            uint transient n;
            function run() external returns(uint) {
                uint before;
                assembly { before := tload(3) tstore(3, 9) }
                n++;
                return before + n;
            }
        }
    "#;
    let arts = compile_contracts(source, false, 2).unwrap();
    let mut runtime = NeoRuntime::new(RuntimeConfig::default()).unwrap();
    for _ in 0..2 {
        let art = &arts[0];
        let result = runtime
            .call_method(&art.bytecode, &art.tokens, &art.manifest, "run", &[])
            .unwrap();
        assert!(result.success, "{:?}", result.exception);
        assert_eq!(
            BigUint::from_bytes_le(&result.return_data),
            BigUint::from(1u8)
        );
    }
}

#[test]
fn yul_iszero_normalizes_both_boolean_values() {
    check_run(
        r#"
        pragma solidity ^0.8.24;
        contract C {
            function asUint(bool b) private pure returns (uint n) {
                assembly { n := iszero(iszero(b)) }
            }
            function run() external pure returns (uint) {
                return 10 * asUint(false) + asUint(true);
            }
        }
    "#,
        1,
    );
}

#[test]
fn qualified_library_calls_keep_their_own_overload_and_value_type() {
    check_run(
        r#"
        pragma solidity ^0.8.24;
        library Memory { type Pointer is uint256; }
        library Unsigned {
            function select(uint x) internal pure returns(uint) { return x + 1; }
        }
        library Signed {
            function select(int x) internal pure returns(int) { return x + 5; }
        }
        contract C {
            function run() external pure returns(uint) {
                Memory.Pointer p = Memory.Pointer.wrap(Unsigned.select(Unsigned.select(3)));
                return Memory.Pointer.unwrap(p) * 10 + uint(Signed.select(3));
            }
        }
    "#,
        58,
    );
}

#[test]
fn saved_interface_payload_preserves_abi_bytes_and_evaluates_arguments_once() {
    let source = r#"
        pragma solidity ^0.8.24;
        interface IToken { function approve(address who, uint amount) external returns(bool); }
        contract C {
            uint n;
            function next() internal returns(uint) { ++n; return 9; }
            function make(IToken token) internal returns(bytes memory) {
                bytes memory data = abi.encodeCall(token.approve, (address(0x1234), next()));
                return data;
            }
            function run() external returns(uint) {
                bytes memory data = make(IToken(address(this)));
                require(data.length == 68);
                require(keccak256(data) == keccak256(hex"095ea7b300000000000000000000000000000000000000000000000000000000000012340000000000000000000000000000000000000000000000000000000000000009"));
                return n;
            }
        }"#;
    check_run(
        &source.replace(
            "bytes memory data = abi.encodeCall",
            "bytes memory data; data = abi.encodeCall",
        ),
        1,
    );
    check_run(source, 1);
    check_run(
        &source.replace(
            "encodeCall(token.approve, (address(0x1234), next()))",
            "encodeWithSelector(IToken.approve.selector, address(0x1234), next())",
        ),
        1,
    );
}

#[test]
fn yul_call_checks_frame_and_interface_before_lowering() {
    let src = r#"
        pragma solidity ^0.8.24;
        interface Token { function pay(address to, uint value) external returns(bool); }
        contract C {
            function send(Token token, address to, uint value) external returns(bool ok) {
                bytes4 id = Token.pay.selector;
                assembly {
                    let p := mload(64)
                    mstore(0, id)
                    mstore(4, and(to, shr(96, not(0))))
                    mstore(36, value)
                    ok := call(gas(), token, 0, 0, 68, 0, 32)
                    mstore(64, p)
                }
            }
        }"#;
    let check = |source: &str, supported: bool| {
        let built = compile_contracts(source, false, 2).unwrap();
        let c = built.iter().find(|a| a.metadata.name == "C").unwrap();
        assert_eq!(
            c.warnings
                .iter()
                .any(|w| w.message.contains("compiled as no-op")),
            !supported,
            "{source}"
        );
        assert_eq!(
            c.manifest["permissions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|p| p["methods"] == serde_json::json!(["pay"])),
            supported
        );
    };
    check(src, true);
    for (from, to) in [
        ("token, 0, 0", "token, 1, 0"),
        ("68, 0, 32", "67, 0, 32"),
        ("shr(96,", "shr(95,"),
        ("mstore(36,", "mstore(38,"),
        ("Token token", "address token"),
        ("returns(bool);", "returns(uint);"),
    ] {
        check(&src.replace(from, to), false);
    }
}

#[test]
fn forwarded_call_rejects_invalid_abi_frames_before_dispatch() {
    check_run(
        r#"
        pragma solidity ^0.8.24;
        interface IToken { function transfer(address who, uint amount) external returns(bool); }
        contract C {
            function forward(IToken token, bytes memory data) internal returns (bool ok) {
                assembly {
                    ok := call(gas(), token, 0, add(data, 32), mload(data), 0, 32)
                }
            }
            function run() external returns(uint) {
                IToken token = IToken(address(this));
                require(!forward(token, hex"01"));
                require(!forward(token, hex"ffffffff"));
                require(!forward(token, hex"a9059cbb00"));
                // The high address padding is nonzero. No partially decoded
                // arguments may be left on the stack when this fails.
                require(!forward(token, hex"a9059cbbff000000000000000000000000000000000000000000000000000000000012340000000000000000000000000000000000000000000000000000000000000003"));
                return 19;
            }
        }"#,
        19,
    );
}

#[test]
fn low_level_results_survive_internal_calls_and_reset_after_empty_calls() {
    check_contract(
        include_str!("fixtures/solidity_compat/ReturnWindow.sol"),
        "ReturnWindow",
        492,
    );
}

#[test]
fn forwarding_uses_only_referenced_selectors_even_when_helper_precedes_caller() {
    let src = r#"
        pragma solidity ^0.8.24;
        interface Sink {
            function consume(bytes calldata) external;
            function unused(uint) external;
        }
        contract C {
            function forward(address target, bytes memory input) internal returns (bool ok) {
                assembly { ok := call(gas(), target, 0, add(input,32), mload(input), 0, 0) }
            }
            function send(address target, bytes memory value) external returns (bool) {
                return forward(target, abi.encodeCall(Sink.consume, (value)));
            }
        }"#;
    for level in [0, 2] {
        for (source, expected) in [
            (src.to_owned(), true),
            (src.replace("add(input,32)", "add(input,31)"), false),
            (src.replace("mload(input)", "64"), false),
            (src.replace("target, 0,", "target, 1,"), false),
            (
                src.replace("abi.encodeCall(Sink.consume, (value))", "value"),
                false,
            ),
        ] {
            let artifacts = compile_contracts(&source, false, level).unwrap();
            let art = artifacts.iter().find(|a| a.metadata.name == "C").unwrap();
            assert_eq!(
                art.warnings
                    .iter()
                    .any(|w| w.message.contains("compiled as no-op")),
                !expected,
                "{source}"
            );
            assert_eq!(
                art.manifest["permissions"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|p| p["methods"] == serde_json::json!(["consume"])),
                expected,
                "{source}"
            );
        }
    }
}

#[test]
fn malformed_dynamic_forwarding_frames_fail_without_dispatch() {
    use sha3::{Digest, Keccak256};
    let key = hex::encode(&Keccak256::digest(b"consume(bytes)")[..4]);
    let payloads = [
        format!("{key}{:064x}{:064x}", 0, 0),
        format!("{key}{:064x}{:064x}", 32, 1),
        format!("{key}{:064x}{}", 32, "ff".repeat(32)),
        format!("{key}{:064x}{:064x}", 32, 1u128 << 96),
        format!("{key}{:064x}{:064x}{}", 32, 1, "aa".repeat(32)),
        format!("{key}{:064x}{:064x}00", 32, 0),
    ];
    let checks = payloads
        .iter()
        .map(|s| format!("require(!forward(address(this), hex\"{s}\"));"))
        .collect::<Vec<_>>()
        .join("\n");
    let src = r#"
        pragma solidity ^0.8.24;
        interface Sink {function consume(bytes calldata) external;}
        contract C {
            function forward(address target,bytes memory input) internal returns(bool ok) {
                assembly { ok := call(gas(), target, 0, add(input, 32), mload(input), 0, 0) }
            }
            function send(address target, bytes memory value) external returns(bool) {
                return forward(target,abi.encodeCall(Sink.consume, (value)));
            }
            function run() external returns(uint) {
                CHECKS
                uint size;
                assembly { size := returndatasize() }
                return size + 33;
            }
        }"#
    .replace("CHECKS", &checks);
    check_run(&src, 33);
}

#[test]
fn raw_pointer_and_nonzero_words_keep_all_32_bytes() {
    check_run(
        r#"
        pragma solidity ^0.8.24;
        type Pointer is bytes32;
        contract C {
            function pointer() internal pure returns(Pointer p) {
                assembly { p := mload(0x40) }
            }
            function run() external pure returns(uint) {
                Pointer p = pointer();
                bytes32 word;
                assembly {
                    mstore(0x40, p)
                    mstore(96, 0x1234)
                    word := mload(96)
                }
                return uint(word);
            }
        }"#,
        0x1234,
    );
}

#[test]
fn conditional_external_tuple_is_abi_encoded_on_either_arm() {
    use neo_devpack_solidity::runtime::types::StackItem;
    let source = r#"
        pragma solidity ^0.8.24;
        contract C {
            function choose(uint n) external pure returns(bool, uint) {
                return n == 0 ? (true, uint(6)) : (false, uint(18));
            }
        }"#;
    for level in [0, 2] {
        let artifacts = compile_contracts(source, false, level).unwrap();
        let art = &artifacts[0];
        assert!(!art
            .warnings
            .iter()
            .any(|w| w.message.contains("does not match tuple")));
        for (n, flag, value) in [(0, 1, 6), (1, 0, 18)] {
            let mut runtime = NeoRuntime::new(RuntimeConfig::default()).unwrap();
            let result = runtime
                .call_method(
                    &art.bytecode,
                    &art.tokens,
                    &art.manifest,
                    "choose",
                    &[StackItem::Integer(n)],
                )
                .unwrap();
            let mut expected = vec![0; 64];
            expected[31] = flag;
            expected[63] = value;
            assert!(result.success, "{:?}", result.exception);
            assert_eq!(result.return_data, expected);
        }
    }
    assert!(compile_contracts(
        &source.replace("(false, uint(18))", "(false, uint(18), uint(1))"),
        false,
        2
    )
    .is_err());
}
