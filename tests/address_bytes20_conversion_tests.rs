//! Explicit conversions between `address` and `bytes20`.
//!
//! NeoVM stores `address` as a little-endian 20-byte UInt160 while Solidity
//! fixed-bytes values (`bytes20`) are big-endian byte containers. The casts
//! must reverse byte order so `bytes20(address(x))` equals the numeric value
//! `0x...x` and round-trips through `address(bytes20(...))`, and `abi.encode`
//! of either agrees with solc.
use neo_devpack_solidity::cli::compile_contracts;
use neo_devpack_solidity::runtime::{NeoRuntime, RuntimeConfig};

const PRE: &str = "// SPDX-License-Identifier: MIT\npragma solidity ^0.8.19;\n";

fn run(src: &str, method: &str) -> Vec<u8> {
    let arts = compile_contracts(src, false, 2).expect("compile");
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
    r.return_data
}

#[test]
fn address_to_bytes20_uses_big_endian_value() {
    let src = format!(
        "{PRE}contract C {{
            function small() external pure returns (bytes20) {{
                return bytes20(address(1));
            }}
            function large() external pure returns (bytes20) {{
                return bytes20(address(0x0102030405060708090a0b0c0d0e0f1011121314));
            }}
            function equalsLiteral() external pure returns (bool) {{
                return bytes20(address(1))
                    == 0x0000000000000000000000000000000000000001;
            }}
            function equalsUint160Cast() external pure returns (bool) {{
                return bytes20(address(1)) == bytes20(uint160(1));
            }}
        }}"
    );
    assert_eq!(
        run(&src, "small"),
        hex::decode("0000000000000000000000000000000000000001").unwrap()
    );
    assert_eq!(
        run(&src, "large"),
        hex::decode("0102030405060708090a0b0c0d0e0f1011121314").unwrap()
    );
    assert_eq!(run(&src, "equalsLiteral"), vec![1]);
    assert_eq!(run(&src, "equalsUint160Cast"), vec![1]);
}

#[test]
fn bytes20_to_address_roundtrips_and_matches_uint160() {
    let src = format!(
        "{PRE}contract C {{
            function roundtrip() external pure returns (bool) {{
                address a = address(0x0102030405060708090a0b0c0d0e0f1011121314);
                return address(bytes20(a)) == a;
            }}
            function bytesRoundtrip() external pure returns (bytes20) {{
                bytes20 b = 0x0102030405060708090a0b0c0d0e0f1011121314;
                return bytes20(address(b));
            }}
            function numeric() external pure returns (bool) {{
                bytes20 b = 0x0000000000000000000000000000000000000001;
                return uint160(address(b)) == 1;
            }}
        }}"
    );
    assert_eq!(run(&src, "roundtrip"), vec![1]);
    assert_eq!(
        run(&src, "bytesRoundtrip"),
        hex::decode("0102030405060708090a0b0c0d0e0f1011121314").unwrap()
    );
    assert_eq!(run(&src, "numeric"), vec![1]);
}

#[test]
fn abi_encode_of_address_and_bytes20_matches_solc_layout() {
    let src = format!(
        "{PRE}contract C {{
            function encBytes20() external pure returns (bytes memory) {{
                return abi.encode(bytes20(address(1)));
            }}
            function encAddress() external pure returns (bytes memory) {{
                bytes20 b = 0x0000000000000000000000000000000000000001;
                return abi.encode(address(b));
            }}
        }}"
    );
    // `bytes20(1)` is left-aligned in its 32-byte word; `address(1)` is
    // right-aligned in the low 20 bytes.
    assert_eq!(
        run(&src, "encBytes20"),
        hex::decode(
            "0000000000000000000000000000000000000001\
             000000000000000000000000"
        )
        .unwrap()
    );
    assert_eq!(
        run(&src, "encAddress"),
        hex::decode("0000000000000000000000000000000000000000000000000000000000000001")
            .unwrap()
    );
}
