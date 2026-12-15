//! Zero-argument `bytes.push()` is a storage reference in Solidity: it
//! appends a 0x00 byte and yields a `bytes1` reference to that new element.
//! It is therefore usable as an l-value (`b.push() = v`), in compound
//! assignments (`b.push() |= v`), and as an r-value (reading it yields zero).
//!
//! Previously `push()` returned `Boolean(true)`, `b.push() = v` fell into a
//! generic store path that panicked `0x32`, and `bytes1 x = b.push()` read
//! back `1` instead of `0`. The new byte is now appended through the same
//! read-modify-write path as `push(value)` (including mapping values, struct
//! fields and `bytes storage` aliases, capturing side-effecting keys once).
use neo_devpack_solidity::cli::compile_contracts;
use neo_devpack_solidity::runtime::{NeoRuntime, RuntimeConfig};

const PRE: &str = "// SPDX-License-Identifier: MIT\npragma solidity ^0.8.19;\n";

fn run(body: &str, method: &str) -> num_bigint::BigInt {
    let src = format!("{PRE}{body}");
    let arts = compile_contracts(&src, false, 2).expect("compile");
    let art = &arts[0];
    let mut rt = NeoRuntime::new(RuntimeConfig::default()).expect("rt");
    let r = rt
        .call_method(&art.bytecode, &art.tokens, &art.manifest, method, &[])
        .expect("call");
    assert!(
        r.success,
        "{method} failed: {:?}",
        r.exception.as_ref().map(|e| &e.message)
    );
    let mut le = r.return_data.clone();
    le.resize(32, 0);
    num_bigint::BigInt::from_bytes_le(num_bigint::Sign::Plus, &le)
}

fn expect(v: i64) -> num_bigint::BigInt {
    num_bigint::BigInt::from(v)
}

#[test]
fn zero_arg_bytes_push_reads_zero_and_appends() {
    let src = r#"contract C {
        bytes b;
        function go() external returns (uint256) {
            bytes1 x = b.push();
            bytes1 y = b.push();
            return uint256(uint8(x)) * 100 + uint256(uint8(y)) + b.length * 1000;
        }
    }"#;
    // Both pushes append a zero byte: x == y == 0, length == 2 -> 2000.
    assert_eq!(run(src, "go"), expect(2000));
}

#[test]
fn bytes_push_assignment_appends_value() {
    let src = r#"contract C {
        bytes b;
        function go() external returns (uint256) {
            b.push() = 0x41;
            b.push(0x42);
            return uint256(uint8(b[0])) * 100 + uint256(uint8(b[1])) + b.length * 10000;
        }
    }"#;
    // 0x41=65, 0x42=66, length 2 -> 65*100 + 66 + 20000 = 26566.
    assert_eq!(run(src, "go"), expect(26566));
}

#[test]
fn bytes_push_compound_assignment_uses_zero_initial_byte() {
    let src = r#"contract C {
        bytes b;
        function go() external returns (uint256) {
            b.push() |= 0x81;
            b.push() ^= 0x03;
            b.push() &= 0xff;
            b.push() <<= 3;
            return uint256(uint8(b[0])) * 1000000
                + uint256(uint8(b[1])) * 10000
                + uint256(uint8(b[2])) * 100
                + uint256(uint8(b[3]));
        }
    }"#;
    // 0x00 | 0x81 = 0x81; 0x00 ^ 0x03 = 0x03; 0x00 & 0xff = 0; 0x00 << 3 = 0.
    assert_eq!(run(src, "go"), expect(129 * 1_000_000 + 3 * 10_000));
}

#[test]
fn storage_reference_bytes_push_lvalue_shapes() {
    let src = r#"contract C {
        mapping(uint256 => bytes) m;
        struct S { bytes b; }
        S s;
        bytes top;

        function mapPush() external returns (uint256) {
            m[1].push() = 0x41;
            m[1].push() |= 0x02;
            return uint256(uint8(m[1][0])) * 10000 + uint256(uint8(m[1][1])) * 100 + m[1].length;
        }
        function structPush() external returns (uint256) {
            s.b.push() = 0xaa;
            s.b.push() |= 0x01;
            return uint256(uint8(s.b[0])) * 10000 + uint256(uint8(s.b[1])) * 100 + s.b.length;
        }
        function setAlias(bytes storage x) internal {
            x.push() = 0x55;
            x.push() |= 0x01;
        }
        function aliasPush() external returns (uint256) {
            setAlias(top);
            return uint256(uint8(top[0])) * 10000 + uint256(uint8(top[1])) * 100 + top.length;
        }
    }"#;
    assert_eq!(run(src, "mapPush"), expect(650_202));
    assert_eq!(run(src, "structPush"), expect(1_700_102));
    assert_eq!(run(src, "aliasPush"), expect(850_102));
}

#[test]
fn bytes_push_lvalue_captures_side_effecting_key_once() {
    let src = r#"contract C {
        mapping(uint256 => bytes) m;
        uint256 calls;
        function key() internal returns (uint256) {
            calls += 1;
            return calls - 1;
        }
        function assignKey() external returns (uint256) {
            m[key()].push() = 0x41;
            return calls * 100 + uint256(uint8(m[0][0])) + m[0].length * 1000;
        }
        function compoundKey() external returns (uint256) {
            m[key()].push() |= 0x02;
            return calls * 100 + uint256(uint8(m[0][0])) + m[0].length * 1000;
        }
    }"#;
    // calls == 1, value 0x41=65, length 1 -> 100 + 65 + 1000 = 1165.
    assert_eq!(run(src, "assignKey"), expect(1165));
    // calls == 1, value 0x02=2, length 1 -> 100 + 2 + 1000 = 1102.
    assert_eq!(run(src, "compoundKey"), expect(1102));
}
