//! Check BLOCKHASH and history storage against the simulator's synthetic
//! ledger. The real-node tests separately compare the exact bytes on N3.
#![cfg(feature = "runtime")]

use neo_devpack_solidity::cli::compile_contracts;
use neo_devpack_solidity::runtime::{types::StackItem, NeoRuntime, RuntimeConfig};
use sha2::{Digest, Sha256};

fn run(level: u8, height: u64) -> impl FnMut(&str, &[StackItem]) -> Vec<u8> {
    // Exercise the same contract without requiring an npm installation.
    let fixture = include_str!("fixtures/solidity_compat/HistoryProbe.sol");
    let (_, tail) = fixture
        .split_once("address internal constant HISTORY")
        .unwrap();
    let src =
        format!("pragma solidity ^0.8.24; contract C {{ address internal constant HISTORY{tail}");
    let mut contracts = compile_contracts(&src, false, level).unwrap();
    let art = contracts.remove(0);
    let mut vm = NeoRuntime::new(RuntimeConfig::default()).unwrap();
    move |method, params| {
        vm.override_block_height(height);
        let res = vm
            .call_method(&art.bytecode, &art.tokens, &art.manifest, method, params)
            .unwrap();
        assert!(
            res.success,
            "-O{level} {method} {params:?}: {:?}",
            res.exception
        );
        res.return_data
    }
}

#[test]
fn ledger_windows_and_unrepresentable_heights() {
    for level in [0, 2] {
        let mut call = run(level, 9000);
        for n in [0, 808, 809, 8743, 8744, 8999, 9000, 9001, 4294967296i64] {
            let hash = Sha256::digest((n as u64).to_le_bytes()).to_vec();
            for (method, window) in [
                ("recent", 256),
                ("yulHash", 256),
                ("stored", 256),
                ("query", 8191),
            ] {
                let expected = if (9000 - window..9000).contains(&n) {
                    hash.clone()
                } else {
                    vec![0; 32]
                };
                assert_eq!(
                    call(method, &[StackItem::Integer(n)]),
                    expected,
                    "-O{level} {method} {n}"
                );
            }
        }
        for method in ["recent", "yulHash", "query"] {
            assert_eq!(
                call(method, &[StackItem::byte_array(vec![255; 32])]),
                vec![0; 32],
                "{method} max"
            );
        }
    }
}

#[test]
fn history_staticcall_status_and_output_window() {
    let mut call = run(2, 8191);
    for (n, size, expected) in [
        (0, 32, 3201i64),
        (8190, 32, 3201),
        (8191, 32, 77),
        (0, 31, 77),
        (0, 33, 77),
    ] {
        let args = [StackItem::Integer(n), StackItem::Integer(size)];
        assert_eq!(call("raw", &args), expected.to_le_bytes(), "raw {n} {size}");
        let mut bytes = vec![0; size as usize];
        bytes[size as usize - 8..].copy_from_slice(&n.to_be_bytes());
        let length = if expected == 77 { 0i64 } else { 132 };
        assert_eq!(
            call("frame", &[StackItem::byte_array(bytes)]),
            length.to_le_bytes(),
            "frame {n} {size}"
        );
    }
}

#[test]
fn typed_buffers_keep_unwritten_bytes() {
    let mut run = run(2, 9000);
    for (n, size, cap) in [
        (809u64, 32, 0),
        (809, 32, 13),
        (809, 32, 48),
        (808, 32, 32),
        (809, 31, 32),
    ] {
        let mut request = vec![0; size];
        request[size - 8..].copy_from_slice(&n.to_be_bytes());
        let mut expected = vec![0x55; 48];
        let args = [
            StackItem::byte_array(request),
            StackItem::byte_array(expected.clone()),
            StackItem::Integer(cap),
        ];
        if n == 809 && size == 32 {
            let count = usize::min(32, cap as usize);
            expected[..count].copy_from_slice(&Sha256::digest(n.to_le_bytes())[..count]);
        }
        assert_eq!(run("buffered", &args), expected, "{n} {size} {cap}");
    }
}
