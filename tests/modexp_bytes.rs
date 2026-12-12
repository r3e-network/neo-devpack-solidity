//! Execute the actual EIP-198 call frame and compare the raw return bytes.
#![cfg(feature = "runtime")]

use neo_devpack_solidity::cli::compile_contracts;
use neo_devpack_solidity::runtime::{types::StackItem, NeoRuntime, RuntimeConfig};
use num_bigint::BigUint;

const SOURCE: &str = r#"
    pragma solidity ^0.8.24;
    contract C {
        function run(bytes memory input) public view returns (bytes memory) {
            (bool ok, bytes memory out) = address(0x05).staticcall(input);
            require(ok);
            return out;
        }
        function rejected(bytes memory input) public view returns (bool) {
            (bool ok, bytes memory out) = address(0x05).staticcall(input);
            return !ok && out.length == 0;
        }
    }
"#;

fn frame(b: &[u8], e: &[u8], m: &[u8]) -> Vec<u8> {
    let mut input = vec![0; 96];
    for (offset, part) in [(30, b), (62, e), (94, m)] {
        input[offset..offset + 2].copy_from_slice(&(part.len() as u16).to_be_bytes());
        input.extend_from_slice(part);
    }
    input
}

fn execute(level: u8) -> impl FnMut(&str, Vec<u8>) -> Vec<u8> {
    let artifacts = compile_contracts(SOURCE, false, level).unwrap();
    let mut vm = NeoRuntime::new(RuntimeConfig {
        gas_limit: 1_000_000_000,
        ..RuntimeConfig::default()
    })
    .unwrap();
    move |method, input| {
        let art = &artifacts[0];
        let result = vm
            .call_method(
                &art.bytecode,
                &art.tokens,
                &art.manifest,
                method,
                &[StackItem::byte_array(input)],
            )
            .unwrap();
        assert!(
            result.success,
            "-O{level} {method} failed: {:?}",
            result.exception
        );
        result.return_data
    }
}

fn reference(b: &[u8], e: &[u8], m: &[u8]) -> Vec<u8> {
    let modulus = BigUint::from_bytes_be(m);
    let mut out = vec![0; m.len()];
    if modulus != BigUint::default() {
        let power = BigUint::from_bytes_be(b).modpow(&BigUint::from_bytes_be(e), &modulus);
        let result = power.to_bytes_be();
        out[m.len() - result.len()..].copy_from_slice(&result);
    }
    out
}

#[test]
fn modexp_frames_obey_padding_and_size_rules() {
    for level in [0, 2] {
        let mut run = execute(level);
        assert!(run("run", vec![]).is_empty());
        assert!(run("run", vec![0; 95]).is_empty());
        assert!(run("run", frame(&[3], &[7], &[])).is_empty());
        assert_eq!(run("run", frame(&[], &[], &[0, 17])), vec![0, 1]);
        assert_eq!(run("run", frame(&[9], &[12], &[0, 0])), vec![0, 0]);
        let mut short = frame(&[3], &[6], &[1, 2]);
        short.pop();
        assert_eq!(run("run", short), vec![0, 217]);
        let mut extra = frame(&[0xff], &[1], &[0, 1, 0]);
        extra.extend([7, 8, 9]);
        assert_eq!(run("run", extra), vec![0, 0, 255]);
        let mut limit = vec![0; 1024];
        limit[1023] = 13;
        let input = frame(&[3], &[2], &limit);
        limit[1023] = 9;
        assert_eq!(run("run", input), limit);
        for offset in [0, 32, 64] {
            for index in [0, 29, 30] {
                let mut input = frame(&[2], &[3], &[5]);
                input[offset + index] = if index == 30 { 4 } else { 1 };
                assert_eq!(run("rejected", input), vec![1]);
            }
        }
    }
}

#[test]
fn modexp_unsigned_limbs_match_biguint() {
    let mut run = execute(2);
    let mut state = 17u32;
    let mut bytes = |n: usize| -> Vec<u8> {
        (0..n)
            .map(|_| {
                state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                (state >> 24) as u8
            })
            .collect()
    };
    for (bl, el, ml) in [
        (1, 1, 1),
        (32, 2, 32),
        (31, 31, 31),
        (33, 1, 15),
        (33, 1, 16),
        (33, 1, 30),
        (33, 1, 31),
        (45, 1, 45),
        (41, 1, 4),
        (50, 1, 10),
        (75, 1, 11),
        (0, 2, 33),
        (80, 0, 81),
        (81, 1, 80),
        (34, 1, 33),
        (51, 1, 32),
        (40, 1, 41),
        (61, 1, 60),
        (67, 1, 99),
        (53, 1, 53),
        (1024, 1, 31),
        (2, 33, 2),
    ] {
        let (mut b, mut e, mut m) = (bytes(bl), bytes(el), bytes(ml));
        if let Some(first) = b.first_mut() {
            *first |= 128;
        }
        if let Some(first) = e.first_mut() {
            *first |= 128;
        }
        m[0] |= 128;
        let actual = run("run", frame(&b, &e, &m));
        assert_eq!(
            actual,
            reference(&b, &e, &m),
            "input sizes {bl}, {el}, {ml}"
        );
    }
    // Cover all possible leading byte counts of the quotient estimate.
    for size in 31..=45 {
        let b = bytes(90);
        let mut m = bytes(size);
        m[0] = 1;
        let e = [1, 0, 1];
        assert_eq!(
            run("run", frame(&b, &e, &m)),
            reference(&b, &e, &m),
            "size {size}"
        );
    }
    // Dividend just below the modulus. The quotient estimate must be
    // corrected when only the least significant limb differs.
    let mut m = vec![0xff; 41];
    let mut b = m.clone();
    b[40] -= 1;
    for last in [255, 254, 253] {
        m[40] = last;
        assert_eq!(run("run", frame(&b, &[3], &m)), reference(&b, &[3], &m));
    }
}
