// Inline-assembly storage operands.
//
// `x.slot` addresses a state variable's storage slot, so `sload(x.slot)` and
// `sstore(x.slot, v)` must lower rather than degrade the whole block to a
// no-op. Neo keys storage by hash, so a mapping, struct or dynamic-bytes root
// has no single-word slot and stays out.

fn no_op_functions(source: &str) -> Vec<String> {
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

fn assert_lowers(source: &str, expected: &[&str]) {
    let skipped = no_op_functions(source);
    for name in expected {
        assert!(
            !skipped.iter().any(|skipped| skipped == name),
            "`{name}` should lower, but its assembly block degraded to a no-op: {skipped:?}"
        );
    }
}

fn assert_still_skipped(source: &str, expected: &[&str]) {
    let skipped = no_op_functions(source);
    for name in expected {
        assert!(
            skipped.iter().any(|skipped| skipped == name),
            "`{name}` has no single-word slot on Neo and must stay unsupported: {skipped:?}"
        );
    }
}

#[test]
fn scalar_state_variable_slot_reads_and_writes_lower() {
    let source = r#"
        contract SlotScalars {
            uint256 public counter;
            int256 public signed;
            uint8 public small;
            address public owner;
            bool public flag;

            function readCounter() external view returns (uint256) {
                uint256 r;
                assembly { r := sload(counter.slot) }
                return r;
            }
            function readSigned() external view returns (int256) {
                int256 r;
                assembly { r := sload(signed.slot) }
                return r;
            }
            function readSmall() external view returns (uint8) {
                uint8 r;
                assembly { r := sload(small.slot) }
                return r;
            }
            function readOwner() external view returns (address) {
                address r;
                assembly { r := sload(owner.slot) }
                return r;
            }
            function readFlag() external view returns (bool) {
                bool r;
                assembly { r := sload(flag.slot) }
                return r;
            }
            function writeCounter(uint256 v) external {
                assembly { sstore(counter.slot, v) }
            }
            function writeSigned(int256 v) external {
                assembly { sstore(signed.slot, v) }
            }
            function writeSmall(uint8 v) external {
                assembly { sstore(small.slot, v) }
            }
            function writeOwner(address v) external {
                assembly { sstore(owner.slot, v) }
            }
            function writeFlag(bool v) external {
                assembly { sstore(flag.slot, v) }
            }
            function clearCounter() external {
                assembly { sstore(counter.slot, 0) }
            }
            function slotOfCounter() external view returns (uint256) {
                uint256 r;
                assembly { r := counter.slot }
                return r;
            }
        }
    "#;

    assert_lowers(
        source,
        &[
            "readCounter",
            "readSigned",
            "readSmall",
            "readOwner",
            "readFlag",
            "writeCounter",
            "writeSigned",
            "writeSmall",
            "writeOwner",
            "writeFlag",
            "clearCounter",
            "slotOfCounter",
        ],
    );
}

#[test]
fn fixed_bytes_state_variable_slot_reads_and_writes_lower() {
    // A `bytesN` occupies one left-aligned word, exactly like an integer, so
    // its slot behaves the same way.
    let source = r#"
        contract SlotFixedBytes {
            bytes32 public tag;
            bytes4 public selector;
            bytes1 public single;

            function readTag() external view returns (bytes32) {
                bytes32 r;
                assembly { r := sload(tag.slot) }
                return r;
            }
            function readSelector() external view returns (bytes4) {
                bytes4 r;
                assembly { r := sload(selector.slot) }
                return r;
            }
            function readSingle() external view returns (bytes1) {
                bytes1 r;
                assembly { r := sload(single.slot) }
                return r;
            }
            function writeTag(bytes32 v) external {
                assembly { sstore(tag.slot, v) }
            }
            function writeSelector(bytes4 v) external {
                assembly { sstore(selector.slot, v) }
            }
            function slotOfTag() external view returns (uint256) {
                uint256 r;
                assembly { r := tag.slot }
                return r;
            }
        }
    "#;

    assert_lowers(
        source,
        &[
            "readTag",
            "readSelector",
            "readSingle",
            "writeTag",
            "writeSelector",
            "slotOfTag",
        ],
    );
}

#[test]
fn aggregate_and_dynamic_state_variable_roots_stay_unsupported() {
    // Neo addresses mapping entries, struct members and dynamic `bytes`
    // through hashed keys, so a bare `.slot` on one of those roots has no
    // single-word meaning. The block must keep degrading instead of guessing.
    let source = r#"
        contract SlotAggregates {
            mapping(address => uint256) public balances;
            struct Pair { uint256 a; uint256 b; }
            Pair public pair;
            bytes public blob;

            function readMappingRoot() external view returns (uint256) {
                uint256 r;
                assembly { r := sload(balances.slot) }
                return r;
            }
            function readStructRoot() external view returns (uint256) {
                uint256 r;
                assembly { r := sload(pair.slot) }
                return r;
            }
            function readBlobRoot() external view returns (uint256) {
                uint256 r;
                assembly { r := sload(blob.slot) }
                return r;
            }
        }
    "#;

    assert_still_skipped(
        source,
        &["readMappingRoot", "readStructRoot", "readBlobRoot"],
    );
}

#[test]
fn a_yul_local_shadows_a_state_variable_of_the_same_name() {
    // `let counter := ...` binds a Yul word, so `counter.slot` no longer
    // addresses storage. Resolving it as a slot would read the wrong key.
    let source = r#"
        contract SlotShadow {
            uint256 public counter;

            function shadowed() external view returns (uint256) {
                uint256 r;
                assembly {
                    let counter := 1
                    r := sload(counter.slot)
                }
                return r;
            }
        }
    "#;

    assert_still_skipped(source, &["shadowed"]);
}
