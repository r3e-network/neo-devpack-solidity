#![cfg(feature = "runtime")]
use neo_devpack_solidity::cli::compile_contracts;
use neo_devpack_solidity::runtime::{types::StackItem, NeoRuntime, RuntimeConfig};
use ripemd::Ripemd160;
use sha2::{Digest, Sha256};

#[test]
fn byte_precompiles_match_reference() {
    let source = include_str!("fixtures/solidity_compat/ByteCalls.sol");
    for level in [0, 2] {
        let art = compile_contracts(source, false, level).unwrap().remove(0);
        let mut rt = NeoRuntime::new(RuntimeConfig::default()).unwrap();
        let mut check = |name: &str, input: &[u8], expected: &[u8]| {
            let r = rt
                .call_method(
                    &art.bytecode,
                    &art.tokens,
                    &art.manifest,
                    name,
                    &[StackItem::byte_array(input.to_vec())],
                )
                .unwrap();
            assert!(r.success, "{name} {:?}", r.exception);
            assert_eq!(
                r.return_data,
                expected,
                "{name} -O{level} len {}",
                input.len()
            );
        };
        for len in [0, 1, 2, 31, 32, 33, 73, 257] {
            let input: Vec<_> = (0..len).map(|n| (n * 37 + 145) as u8).collect();
            let mut ripe = vec![0; 12];
            ripe.extend_from_slice(&Ripemd160::digest(&input));
            check("digest", &input, &ripe);
            check("ripe", &input, &ripe);
            check("sha", &input, &Sha256::digest(&input));
            check("copy", &input, &input);
            if len > 1 {
                let mut shifted = input.clone();
                shifted.copy_within(0..len - 1, 1);
                check("shifted", &input, &shifted);
            }
            check("window", &input, &(len as i64 * 100).to_le_bytes());
        }
        let mut frame = vec![0; 96];
        for i in [31, 63, 95] {
            frame[i] = 1;
        }
        frame.extend([2, 10, 17]);
        check("power", &frame, &[4]);
        check("truncated", &[], &217i64.to_le_bytes());
    }
}
