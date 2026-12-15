//! Fixed-size storage arrays reached through mappings (`mapping(K => T[N])`)
//! must behave like fixed arrays: in-range reads/writes use the declared
//! bound, `.length` reports `N`, out-of-range reads panic 0x32, and element
//! `delete` zeroes in place. Previously the bound was only parsed from a
//! trailing `[N]` on the state type string, so the enclosing `mapping(...)`
//! hid it, `.length` read the nonexistent length slot as 0 and in-range
//! accesses panicked.
use neo_devpack_solidity::cli::compile_contracts;
use neo_devpack_solidity::runtime::{NeoRuntime, RuntimeConfig};

fn run_u256(src: &str, method: &str) -> num_bigint::BigInt {
    let arts = compile_contracts(src, false, 2).expect("compile");
    let art = &arts[0];
    let mut rt = NeoRuntime::new(RuntimeConfig::default()).expect("rt");
    let r = rt
        .call_method(&art.bytecode, &art.tokens, &art.manifest, method, &[])
        .expect("call");
    assert!(
        r.success,
        "{method} faulted: {:?}",
        r.exception.as_ref().map(|e| &e.message)
    );
    let mut le = r.return_data.clone();
    le.resize(32, 0);
    num_bigint::BigInt::from_bytes_le(num_bigint::Sign::Plus, &le)
}

fn expect(value: i64) -> num_bigint::BigInt {
    num_bigint::BigInt::from(value)
}

#[test]
fn mapping_fixed_array_read_write_and_length() {
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.20;
contract C {
    mapping(uint256 => uint256[2]) m;
    function len() external returns (uint256) {
        m[1][0] = 7;
        return m[1].length * 100 + m[1][0];
    }
    function rw() external returns (uint256) {
        m[3][1] = 7;
        m[3][0] = 8;
        return m[3][0] * 10 + m[3][1];
    }
}"#;
    assert_eq!(run_u256(src, "len"), expect(207));
    assert_eq!(run_u256(src, "rw"), expect(87));
}

#[test]
fn mapping_fixed_array_out_of_bounds_panics() {
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.20;
contract C {
    mapping(uint256 => uint256[2]) m;
    function oob() external returns (uint256) {
        return m[3][2];
    }
}"#;
    let arts = compile_contracts(src, false, 2).expect("compile");
    let art = &arts[0];
    let mut rt = NeoRuntime::new(RuntimeConfig::default()).expect("rt");
    let r = rt
        .call_method(&art.bytecode, &art.tokens, &art.manifest, "oob", &[])
        .expect("call");
    assert!(
        !r.success,
        "mapping fixed-array index 2 of [2] must panic, got {:?}",
        r.return_data
    );
    let message = format!("{:?}", r.exception);
    assert!(
        message.contains('2') || message.contains("THROW"),
        "expected Panic(0x32), got {message}"
    );
}

#[test]
fn mapping_fixed_array_element_delete_zeros_in_place() {
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.20;
contract C {
    mapping(uint256 => uint256[2]) m;
    function test() external returns (uint256) {
        m[1][0] = 7;
        m[1][1] = 8;
        delete m[1][0];
        return m[1].length * 100 + m[1][0] * 10 + m[1][1];
    }
}"#;
    assert_eq!(run_u256(src, "test"), expect(208));
}

#[test]
fn nested_mapping_fixed_array_length_and_access() {
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.20;
contract C {
    mapping(uint256 => mapping(uint256 => uint256[2])) n;
    function test() external returns (uint256) {
        n[1][2][1] = 9;
        return n[1][2].length * 100 + n[1][2][1];
    }
}"#;
    assert_eq!(run_u256(src, "test"), expect(209));
}

#[test]
fn mapping_struct_fixed_array_field_roundtrips() {
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.20;
contract C {
    struct S { uint256[2] b; uint256 x; }
    mapping(uint256 => S) ms;
    function test() external returns (uint256) {
        ms[1].b[0] = 6;
        ms[1].b[1] = 9;
        ms[1].x = 5;
        return ms[1].b[0] * 100 + ms[1].b[1] * 10 + ms[1].x;
    }
}"#;
    assert_eq!(run_u256(src, "test"), expect(695));
}

#[test]
fn delete_fixed_storage_arrays_clears_leaf_slots_in_every_shape() {
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.20;
contract C {
    struct S { uint256[2] b; uint256 x; }
    S s;
    uint256[2][3] nested;
    mapping(uint256 => uint256[2]) m;

    function structField() external returns (uint256) {
        s.b[0] = 7; s.b[1] = 8; s.x = 5;
        delete s.b;
        return s.b[0] * 10000 + s.b[1] * 100 + s.x;
    }
    function nestedRow() external returns (uint256) {
        nested[0][0] = 1; nested[0][1] = 2;
        nested[1][0] = 3; nested[1][1] = 4;
        nested[2][0] = 5; nested[2][1] = 6;
        delete nested[0];
        return nested[0][0] + nested[0][1] * 10
            + nested[1][0] * 100 + nested[1][1] * 1000
            + nested[2][0] * 10000 + nested[2][1] * 100000;
    }
    function nestedWhole() external returns (uint256) {
        nested[0][0] = 1; nested[0][1] = 2;
        nested[1][0] = 3; nested[1][1] = 4;
        nested[2][0] = 5; nested[2][1] = 6;
        delete nested;
        return nested[0][0] + nested[1][1] + nested[2][0] + nested[2][1];
    }
    function mappingValue() external returns (uint256) {
        m[1][0] = 7; m[1][1] = 8;
        delete m[1];
        return m[1].length * 100 + m[1][0] * 10 + m[1][1];
    }
}"#;
    assert_eq!(run_u256(src, "structField"), expect(5));
    // Row 0 cleared, rows 1 and 2 intact.
    assert_eq!(run_u256(src, "nestedRow"), expect(654300));
    assert_eq!(run_u256(src, "nestedWhole"), expect(0));
    assert_eq!(run_u256(src, "mappingValue"), expect(200));
}

#[test]
fn storage_aggregates_materialize_with_declared_fixed_bounds() {
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.20;
contract C {
    struct S { uint256 x; uint256[2] b; uint256[] d; }
    S s;
    S[2] sarr;
    uint256[2][2] nested;
    uint256[][] dynNested;

    function fixedNestedCopy() external returns (uint256) {
        nested[0][0] = 1; nested[0][1] = 2;
        nested[1][0] = 3; nested[1][1] = 4;
        uint256[2][2] memory m;
        m = nested;
        return m[0][1] * 100 + m[1][0];
    }
    function structCopy() external returns (uint256) {
        s.x = 5; s.b[0] = 7; s.b[1] = 8; s.d.push(9);
        S memory m = s;
        return m.x * 10000 + m.b[0] * 1000 + m.b[1] * 100
            + m.d.length * 10 + m.d[0];
    }
    function fixedStructArrayCopy() external returns (uint256) {
        sarr[0].x = 7; sarr[1].b[1] = 6;
        S[2] memory m = sarr;
        return m[0].x * 100 + m[1].b[1];
    }
    function nestedDynamicCopy() external returns (uint256) {
        dynNested.push(); dynNested.push();
        dynNested[0].push(7); dynNested[0].push(8); dynNested[1].push(9);
        uint256[][] memory m = dynNested;
        return m.length * 100 + m[0].length * 10 + m[1][0];
    }
    function storageToStorage() external returns (uint256) {
        s.x = 5; s.b[0] = 7; s.b[1] = 8; s.d.push(9);
        S storage dst = s;
        S memory viaAlias = dst;
        return viaAlias.x * 100 + viaAlias.b[1];
    }
}"#;
    assert_eq!(run_u256(src, "fixedNestedCopy"), expect(203));
    assert_eq!(run_u256(src, "structCopy"), expect(57819));
    assert_eq!(run_u256(src, "fixedStructArrayCopy"), expect(706));
    assert_eq!(run_u256(src, "nestedDynamicCopy"), expect(229));
    assert_eq!(run_u256(src, "storageToStorage"), expect(508));
}

#[test]
fn array_assignments_to_storage_targets_write_element_slots() {
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.20;
contract C {
    struct S { uint256 x; uint256[2] b; uint256[] d; }
    S[] dynStructs;
    S[2] fixedStructs;
    mapping(uint256 => uint256[2]) fixedMap;
    mapping(uint256 => uint256[]) dynMap;
    S s;
    uint256[2][] dynOfFixed;

    function dynStructAssign() external returns (uint256) {
        S[] memory m = new S[](2);
        m[0].x = 7; m[0].b[1] = 8; m[1].x = 9;
        m[1].d = new uint256[](1); m[1].d[0] = 6;
        dynStructs = m;
        return dynStructs.length * 10000 + dynStructs[0].x * 1000
            + dynStructs[0].b[1] * 100 + dynStructs[1].d[0];
    }
    function fixedStructAssign() external returns (uint256) {
        S[2] memory m;
        m[0].x = 7; m[0].b[1] = 8; m[1].x = 9; m[1].b[0] = 6;
        fixedStructs = m;
        return fixedStructs[0].x * 1000 + fixedStructs[0].b[1] * 100
            + fixedStructs[1].x * 10 + fixedStructs[1].b[0];
    }
    function mappingFixedAssign() external returns (uint256) {
        uint256[2] memory m; m[0] = 7; m[1] = 8;
        fixedMap[1] = m;
        return fixedMap[1][0] * 100 + fixedMap[1][1];
    }
    function mappingDynamicShrink() external returns (uint256) {
        dynMap[1].push(1); dynMap[1].push(2); dynMap[1].push(3);
        uint256[] memory n = new uint256[](1); n[0] = 9;
        dynMap[1] = n;
        return dynMap[1].length * 1000 + dynMap[1][0];
    }
    function structFieldsAssign() external returns (uint256) {
        uint256[2] memory b; b[0] = 7; b[1] = 8;
        s.b = b;
        uint256[] memory d = new uint256[](2); d[0] = 5; d[1] = 6;
        s.d = d;
        return s.b[0] * 10000 + s.b[1] * 1000 + s.d.length * 100 + s.d[1];
    }
    function nestedFixedArrayAssign() external returns (uint256) {
        uint256[2][] memory n = new uint256[2][](2);
        n[0][0] = 7; n[0][1] = 8; n[1][0] = 9; n[1][1] = 6;
        dynOfFixed = n;
        return dynOfFixed.length * 10000 + dynOfFixed[0][1] * 1000
            + dynOfFixed[1][1];
    }
}"#;
    assert_eq!(run_u256(src, "dynStructAssign"), expect(27806));
    assert_eq!(run_u256(src, "fixedStructAssign"), expect(7896));
    assert_eq!(run_u256(src, "mappingFixedAssign"), expect(708));
    assert_eq!(run_u256(src, "mappingDynamicShrink"), expect(1009));
    assert_eq!(run_u256(src, "structFieldsAssign"), expect(78206));
    assert_eq!(run_u256(src, "nestedFixedArrayAssign"), expect(28006));
}

#[test]
fn nested_storage_array_fields_and_storage_to_storage_array_copies() {
    let src = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.20;
contract C {
    struct S { uint256 x; uint256[2] b; uint256[] d; }
    S[] arr;
    mapping(uint256 => S) ms;
    S[2] srcFixed;
    S[2] dstFixed;
    S[] srcDyn;
    S[] dstDyn;
    uint256[] dyn;

    function arrayElemFieldAssign() external returns (uint256) {
        arr.push(); arr.push(); arr[1].x = 5;
        uint256[2] memory m; m[0] = 7; m[1] = 8;
        arr[1].b = m;
        return arr[1].b[0] * 1000 + arr[1].b[1] * 100 + arr[1].x;
    }
    function mappingStructFieldAssign() external returns (uint256) {
        uint256[2] memory m; m[0] = 7; m[1] = 8;
        ms[1].b = m;
        uint256[] memory n = new uint256[](2); n[0] = 9; n[1] = 6;
        ms[1].d = n;
        return ms[1].b[0] * 10000 + ms[1].b[1] * 1000
            + ms[1].d.length * 100 + ms[1].d[1];
    }
    function fixedStructArrayCopy() external returns (uint256) {
        srcFixed[0].x = 7; srcFixed[0].b[1] = 8;
        srcFixed[1].x = 9; srcFixed[1].b[0] = 6;
        dstFixed = srcFixed;
        return dstFixed[0].x * 1000 + dstFixed[0].b[1] * 100
            + dstFixed[1].x * 10 + dstFixed[1].b[0];
    }
    function dynamicStructArrayCopy() external returns (uint256) {
        srcDyn.push(); srcDyn.push();
        srcDyn[0].x = 7; srcDyn[0].d.push(8);
        srcDyn[1].x = 9; srcDyn[1].d.push(6);
        dstDyn = srcDyn;
        return dstDyn.length * 10000 + dstDyn[0].x * 1000
            + dstDyn[0].d[0] * 100 + dstDyn[1].d[0];
    }
    function dynamicShrinkThenPush() external returns (uint256) {
        dyn.push(1); dyn.push(2); dyn.push(3);
        uint256[] memory b = new uint256[](1); b[0] = 7;
        dyn = b; dyn.push(9);
        return dyn.length * 100 + dyn[0] * 10 + dyn[1];
    }
}"#;
    assert_eq!(run_u256(src, "arrayElemFieldAssign"), expect(7805));
    assert_eq!(run_u256(src, "mappingStructFieldAssign"), expect(78206));
    assert_eq!(run_u256(src, "fixedStructArrayCopy"), expect(7896));
    assert_eq!(run_u256(src, "dynamicStructArrayCopy"), expect(27806));
    assert_eq!(run_u256(src, "dynamicShrinkThenPush"), expect(279));
}

#[test]
fn storage_pointer_parameters_alias_fixed_arrays_and_scalars() {
    // Internal helpers taking a `T[N] storage` / `bytesN storage` / scalar
    // `storage` parameter used to be treated as ordinary by-value calls: the
    // helper mutated a copy and state stayed unchanged (or the call faulted
    // with SETITEM on an Integer). They must be specialized at the call site
    // so the parameter aliases the caller's storage slot.
    let fixed_writer = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.20;
contract C {
    uint256[2] a;
    function set(uint256[2] storage r) internal { r[0] = 9; r[1] = 8; }
    function run() external returns (uint256) {
        set(a);
        return a[0] * 10 + a[1];
    }
}"#;
    assert_eq!(run_u256(fixed_writer, "run"), expect(98));

    let fixed_field_delete = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.20;
contract C {
    struct S { uint256[2] b; }
    S s;
    function clear(uint256[2] storage r) internal { delete r; }
    function run() external returns (uint256) {
        s.b[0] = 1; s.b[1] = 2;
        clear(s.b);
        return (s.b[0] == 0 && s.b[1] == 0) ? 1 : 0;
    }
}"#;
    assert_eq!(run_u256(fixed_field_delete, "run"), expect(1));

    let mapping_value_delete = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.20;
contract C {
    mapping(uint256 => uint256[2]) m;
    function clear(uint256[2] storage r) internal { delete r; }
    function run() external returns (uint256) {
        m[1][0] = 1; m[1][1] = 2;
        clear(m[1]);
        return (m[1][0] == 0 && m[1][1] == 0) ? 1 : 0;
    }
}"#;
    assert_eq!(run_u256(mapping_value_delete, "run"), expect(1));

    let fixed_bytes_writer = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.20;
contract C {
    bytes4 a;
    function set(bytes4 storage r) internal { r = 0x11223344; }
    function run() external returns (uint256) {
        set(a);
        return (a == bytes4(0x11223344)) ? 1 : 0;
    }
}"#;
    assert_eq!(run_u256(fixed_bytes_writer, "run"), expect(1));

    let fixed_bytes_field = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.20;
contract C {
    struct S { bytes2 b; }
    S s;
    function set(bytes2 storage r) internal { r = 0xaabb; }
    function run() external returns (uint256) {
        set(s.b);
        return (s.b == bytes2(0xaabb)) ? 1 : 0;
    }
}"#;
    assert_eq!(run_u256(fixed_bytes_field, "run"), expect(1));

    let nested_writer = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.20;
contract C {
    uint256[2][3] a;
    function set(uint256[2][3] storage r) internal { r[2][1] = 7; }
    function run() external returns (uint256) {
        set(a);
        return (a[2][1] == 7 && a[0][0] == 0) ? 1 : 0;
    }
}"#;
    assert_eq!(run_u256(nested_writer, "run"), expect(1));

    let struct_array_elem_field = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.20;
contract C {
    struct S { uint256 a; uint256[2] b; }
    S[] arr;
    function set(uint256[2] storage r) internal { r[0] = 5; }
    function run() external returns (uint256) {
        arr.push();
        arr.push();
        set(arr[1].b);
        return (arr[0].b[0] == 0 && arr[1].b[0] == 5 && arr[1].b[1] == 0) ? 1 : 0;
    }
}"#;
    assert_eq!(run_u256(struct_array_elem_field, "run"), expect(1));

    let two_pointer_swap = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.20;
contract C {
    uint256[2] a;
    uint256[2] b;
    function swap(uint256[2] storage x, uint256[2] storage y) internal {
        uint256 t = x[0];
        x[0] = y[0];
        y[0] = t;
    }
    function run() external returns (uint256) {
        a[0] = 1; b[0] = 2;
        swap(a, b);
        return a[0] * 10 + b[0];
    }
}"#;
    assert_eq!(run_u256(two_pointer_swap, "run"), expect(21));

    let scalar_writer = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.20;
contract C {
    uint256 a;
    bool flag;
    address who;
    function inc(uint256 storage r) internal { r = r + 1; }
    function setFlag(bool storage r) internal { r = true; }
    function setWho(address storage r) internal { r = address(0x1234); }
    function run() external returns (uint256) {
        a = 41;
        inc(a);
        setFlag(flag);
        setWho(who);
        return (a == 42 && flag && who == address(0x1234)) ? 1 : 0;
    }
}"#;
    assert_eq!(run_u256(scalar_writer, "run"), expect(1));
}
