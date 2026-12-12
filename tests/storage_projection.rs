//! Storage returns must preserve the original keys and caller-visible writes.
#![cfg(feature = "runtime")]

use neo_devpack_solidity::cli::compile_contracts;
use neo_devpack_solidity::runtime::{NeoRuntime, RuntimeConfig};
use num_bigint::BigUint;

fn check(source: &str, expected: u64) {
    for level in [0, 2] {
        let contracts = compile_contracts(source, false, level).expect("compile");
        let art = contracts.iter().find(|a| a.metadata.name == "C").unwrap();
        assert!(
            !art.warnings
                .iter()
                .any(|w| w.message.contains("compiled as no-op")
                    || w.message.contains("treated as Any")),
            "{:?}",
            art.warnings
        );
        let mut runtime = NeoRuntime::new(RuntimeConfig::default()).unwrap();
        let result = runtime
            .call_method(&art.bytecode, &art.tokens, &art.manifest, "run", &[])
            .unwrap();
        assert!(result.success, "fault at -O{level}: {:?}", result.exception);
        assert_eq!(
            BigUint::from_bytes_le(&result.return_data),
            BigUint::from(expected),
            "-O{level}"
        );
    }
}

#[test]
fn inherits_virtual_storage_accessor_and_captures_index_once() {
    check(
        r#"
    pragma solidity ^0.8.24;
    library Ops {
        struct Data { uint x; uint y; }
        function bump(Data storage self, uint i) internal {
            self.x += i;
            self.y += self.x;
        }
    }
    abstract contract Base {
        using Ops for Ops.Data;
        function lookup(uint id) internal view virtual returns (Ops.Data storage);
        function run() external returns(uint) {
            uint i = 1;
            lookup(i++).bump(6);
            Ops.Data storage item = lookup(i++);
            item.x = 4;
            return lookup(1).y * 100 + lookup(2).x * 10 + i;
        }
    }
    contract C is Base {
        mapping(uint => Ops.Data) private entries;
        function lookup(uint id) internal view override returns (Ops.Data storage) {
            return entries[id];
        }
    }"#,
        643,
    );
}

#[test]
fn multiple_storage_arguments_including_auxiliary_mapping_and_named_tuple() {
    check(
        r#"
    pragma solidity ^0.8.24;
    library Lib {
        struct Rec { uint n; }
        function inc(Rec storage r) internal { r.n += 4; }
        function applyTo(mapping(uint=>Rec) storage left, mapping(uint=>Rec) storage right,
                         Rec storage extra, uint id) internal returns(uint first, uint second) {
            Rec storage r = left[id];
            inc(r);
            right[id].n += 5;
            extra.n += 2;
            first = r.n;
            second = right[id].n;
        }
    }
    contract C {
        mapping(uint=>Lib.Rec) left;
        mapping(uint=>Lib.Rec) right;
        function run() external returns (uint) {
            (uint x, uint y) = Lib.applyTo(right, left, left[2], 1);
            return x*10000 + y*1000 + left[1].n*100 + right[1].n*10 + left[2].n;
        }
    }"#,
        45542,
    );
}

#[test]
fn named_mapping_result_with_key_helper_and_nested_field() {
    check(
        r#"
    pragma solidity ^0.8.24;
    library Lib {
        struct Rec { uint n; }
        function key(uint a, uint b) internal pure returns(uint) { return a*10+b; }
        function get(mapping(uint=>Rec) storage self, uint a, uint b) internal view returns(Rec storage result) {
            uint k = key(a,b);
            result = self[k];
        }
        function change(Rec storage self, uint v) internal returns (uint, uint) {
            self.n += v;
            return (self.n, self.n + 1);
        }
    }
    contract C {
        using Lib for mapping(uint=>Lib.Rec);
        using Lib for Lib.Rec;
        struct Book { mapping(uint=>Lib.Rec) entries; }
        mapping(uint=>Book) books;
        function run() external returns(uint) {
            uint i = 2;
            Lib.Rec storage r = books[i++].entries.get(i++, 4);
            (uint x, uint y) = r.change(7);
            return books[2].entries[34].n*1000 + x*100 + y*10 + i;
        }
    }"#,
        7784,
    );
}

#[test]
fn unrelated_import_does_not_supply_a_missing_accessor() {
    let err = compile_contracts(
        r#"
        pragma solidity ^0.8.24;
        contract Other { function ok() public pure returns(bool) { return true; } }
        abstract contract Base {
            struct Data { uint n; }
            function lookup(uint i) internal view virtual returns(Data storage);
        }
    "#,
        false,
        2,
    )
    .unwrap_err();
    assert!(format!("{err:?}").contains("storage accessor"));
}

#[test]
fn inherited_struct_signature_matches_the_declaring_type_only() {
    check(
        r#"
    pragma solidity ^0.8.24;
    abstract contract Base {
        struct Report { uint value; }
        function process(Report memory r) internal virtual returns(uint);
        function run() external returns(uint) { return process(Report(17)); }
    }
    contract C is Base {
        function process(Report memory r) internal pure override returns(uint) { return r.value + 3; }
    }
    contract Other { struct Report { bool ok; } }
    "#,
        20,
    );
}

#[test]
fn typed_file_constants_are_visible_in_libraries_and_contract_scope_wins() {
    check(
        r#"
    pragma solidity ^0.8.24;
    interface IFeed { function latest() external view returns(uint); }
    IFeed constant FEED = IFeed(address(0x800b));
    uint constant UNIT = 12;
    uint constant BASE = 7;
    library Helpers {
        function amount() internal pure returns(uint) {
            return address(FEED) == address(0x800b) ? UNIT : 0;
        }
    }
    contract C {
        uint constant BASE = 2;
        function run() external pure returns(uint) { return Helpers.amount() + BASE; }
        function query() external view returns(uint) { return FEED.latest(); }
    }
    "#,
        14,
    );
}

#[test]
fn branches_and_late_storage_parameters_preserve_named_tuple_returns() {
    check(
        r#"
    pragma solidity ^0.8.24;
    contract C {
        struct Pair { uint x; uint y; }
        mapping(uint=>Pair) items;
        function change(bool early, Pair storage item, uint v) internal returns(uint a, uint b) {
            item.x += v;
            if (early) return (item.x, 9);
            a = item.x;
            b = 4;
        }
        function run() external returns(uint) {
            (uint a, uint b) = change(true, items[1], 3);
            (uint c, uint d) = change(false, items[1], 5);
            return a*1000 + b*100 + c*10 + d;
        }
    }"#,
        3984,
    );
}

#[test]
fn storage_books_match_reference_at_both_optimization_levels() {
    use neo_devpack_solidity::runtime::types::StackItem;
    let cases: Vec<(String, i64, u64)> =
        serde_json::from_str(include_str!("fixtures/solidity_compat/book_cases.json")).unwrap();
    for level in [0, 2] {
        let arts = compile_contracts(
            include_str!("fixtures/solidity_compat/StorageBooks.sol"),
            false,
            level,
        )
        .unwrap();
        assert_eq!(arts.len(), 1);
        let art = &arts[0];
        assert_eq!(art.metadata.name, "StorageBooks");
        let mut runtime = NeoRuntime::new(RuntimeConfig::default()).unwrap();
        for (method, arg, expected) in &cases {
            let result = runtime
                .call_method(
                    &art.bytecode,
                    &art.tokens,
                    &art.manifest,
                    method,
                    &[StackItem::Integer(*arg)],
                )
                .unwrap();
            assert!(result.success, "-O{level} {method}: {:?}", result.exception);
            assert_eq!(
                BigUint::from_bytes_le(&result.return_data),
                BigUint::from(*expected),
                "-O{level} {method}"
            );
        }
    }
}

#[test]
fn wide_masks_are_reused_in_large_methods() {
    use neo_devpack_solidity::runtime::types::StackItem;
    let source = r#"
    pragma solidity ^0.8.24;
    contract C {
        function multiply(uint x) external pure returns(uint) {
            unchecked {
                if (x > 99) x -= 2;
                x = x * x + 1;
                x = x * x + 2;
                x = x * x + 3;
                x = x * x + 4;
                return x;
            }
        }
    }"#;
    let mut sizes = vec![];
    for level in [0, 2] {
        let art = compile_contracts(source, false, level).unwrap().remove(0);
        sizes.push(art.bytecode.len());
        for x in [0i64, 5, 101, 256] {
            let mut value = BigUint::from(if x > 99 { x as u64 - 2 } else { x as u64 });
            for i in 1u32..=4 {
                value = &value * &value + i;
            }
            let mut runtime = NeoRuntime::new(RuntimeConfig::default()).unwrap();
            let result = runtime
                .call_method(
                    &art.bytecode,
                    &art.tokens,
                    &art.manifest,
                    "multiply",
                    &[StackItem::Integer(x)],
                )
                .unwrap();
            assert!(result.success, "{:?}", result.exception);
            assert_eq!(BigUint::from_bytes_le(&result.return_data), value);
        }
    }
    assert!(
        sizes[1] * 10 < sizes[0] * 9,
        "expected at least 10% reduction, got {sizes:?}"
    );
}

#[test]
fn abstract_callback_selectors_do_not_publish_unbound_methods() {
    let source = r#"
    pragma solidity ^0.8.24;
    abstract contract Callback {
        function receiveData(uint x) external { deliver(x); }
        function deliver(uint x) internal virtual;
    }
    contract Caller {
        function deliver(uint x, uint y) external pure returns(uint) { return x + y; }
        function selectorValue() external pure returns(bytes4) {
            Callback other;
            return other.receiveData.selector;
        }
    }"#;
    let arts = compile_contracts(source, false, 2).unwrap();
    let art = arts.iter().find(|a| a.metadata.name == "Caller").unwrap();
    assert!(!art
        .warnings
        .iter()
        .any(|w| w.message.contains("runtime trap")));
    assert!(!art.manifest["abi"]["methods"]
        .as_array()
        .unwrap()
        .iter()
        .any(|m| m["name"] == "receiveData"));
    let mut runtime = NeoRuntime::new(RuntimeConfig::default()).unwrap();
    let result = runtime
        .call_method(
            &art.bytecode,
            &art.tokens,
            &art.manifest,
            "selectorValue",
            &[],
        )
        .unwrap();
    assert!(result.success, "{:?}", result.exception);
    use sha3::{Digest, Keccak256};
    assert_eq!(
        result.return_data,
        &Keccak256::digest(b"receiveData(uint256)")[..4]
    );
}

#[test]
fn field_steps_and_overloaded_roots_do_not_alias() {
    check(
        r#"
    pragma solidity ^0.8.24;
    contract C {
        struct Item { uint x; }
        struct Book { mapping(uint => Item) items; }
        mapping(uint => Book) byId;
        mapping(bool => Book) byFlag;
        function item(uint id, uint k) internal view returns (Item storage) { return byId[id].items[k]; }
        function item(bool flag, uint k) internal view returns (Item storage) { return byFlag[flag].items[k]; }
        function run() external returns (uint) {
            uint id = 1;
            Item storage a = item(id, 3);
            Item storage b = item(true, 3);
            a.x = 7;
            b.x = 4;
            return byId[1].items[3].x * 10 + byFlag[true].items[3].x;
        }
    }"#,
        74,
    );
}

#[test]
fn sibling_methods_can_read_inherited_state() {
    check(
        r#"
    pragma solidity ^0.8.24;
    abstract contract Ledger { mapping(uint => uint) internal amounts; }
    contract Peer is Ledger {
        function save(uint n) external { amounts[1] = n; }
        function load() external view returns(uint) { return amounts[1]; }
    }
    contract C {
        function run() external returns(uint) {
            Peer p = new Peer();
            p.save(41);
            return p.load();
        }
    }
    "#,
        41,
    );
}

#[test]
fn literal_arithmetic_elides_runtime_limb_operations_before_optimization() {
    for expr in ["5 + 7", "0x14 - 8", "3 * 4"] {
        let compile = |e: &str| {
            let source = format!("pragma solidity ^0.8.24; contract C {{ function run() external pure returns(uint) {{ return {e}; }} }}");
            compile_contracts(&source, false, 0)
                .unwrap()
                .remove(0)
                .bytecode
        };
        assert_eq!(compile(expr), compile("12"), "{expr}");
    }
}

#[test]
fn whole_struct_preserves_dynamic_members_across_storage_copies() {
    check(
        r#"
    pragma solidity ^0.8.24;
    contract C {
        struct Config { uint fee; uint32[] limits; }
        Config stored;
        mapping(uint => Config) snapshots;
        function run() external returns(uint) {
            uint32[] memory limits = new uint32[](2);
            limits[0] = 12;
            limits[1] = 34;
            stored = Config(7, limits);
            Config memory copied = stored;
            snapshots[1] = copied;
            stored = Config(8, new uint32[](0));
            Config memory empty = stored;
            require(empty.limits.length == 0);
            return snapshots[1].fee + snapshots[1].limits.length +
                snapshots[1].limits[0] + copied.limits[1];
        }
    }"#,
        55,
    );
}
