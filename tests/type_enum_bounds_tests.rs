//! `type(E).min` / `type(E).max` for enum types (and unchanged numeric
//! bounds). Solidity resolves these to the first/last declared variant index,
//! previously the lowering reported `unsupported type(...).min expression`
//! for enums.
use neo_devpack_solidity::cli::compile_contracts;
use neo_devpack_solidity::runtime::{NeoRuntime, RuntimeConfig};

const PRE: &str = "// SPDX-License-Identifier: MIT\npragma solidity ^0.8.19;\n";

fn run(src: &str, method: &str) -> num_bigint::BigInt {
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
    let mut le = r.return_data.clone();
    le.resize(32, 0);
    num_bigint::BigInt::from_bytes_le(num_bigint::Sign::Plus, &le)
}

fn expect(v: i64) -> num_bigint::BigInt {
    num_bigint::BigInt::from(v)
}

#[test]
fn enum_type_bounds_return_first_and_last_variant() {
    let src = format!(
        "{PRE}contract C {{
            enum E {{ A, B, C }}
            function minMax() external pure returns (uint256) {{
                return uint256(type(E).min) * 10 + uint256(type(E).max);
            }}
            function single() external pure returns (uint256) {{
                return uint256(type(E).min) + uint256(type(E).max);
            }}
        }}"
    );
    // min == 0, max == 2 for a three-member enum.
    assert_eq!(run(&src, "minMax"), expect(2));
    // Single-variant enum (`type(E).min == type(E).max == 0`).
    let single_src = format!(
        "{PRE}contract C {{
            enum E {{ Only }}
            function single() external pure returns (uint256) {{
                return uint256(type(E).min) * 10 + uint256(type(E).max);
            }}
        }}"
    );
    assert_eq!(run(&single_src, "single"), expect(0));
}

#[test]
fn global_and_qualified_enum_type_bounds() {
    let global = format!(
        "{PRE}enum E {{ X, Y, Z, W }}
        contract C {{
            function go() external pure returns (uint256) {{
                return uint256(type(E).min) * 100 + uint256(type(E).max);
            }}
        }}"
    );
    assert_eq!(run(&global, "go"), expect(3));

    let qualified = format!(
        "{PRE}contract C {{
            enum E {{ A, B, C }}
            function go() external pure returns (uint256) {{
                return uint256(type(C.E).min) * 100 + uint256(type(C.E).max);
            }}
        }}"
    );
    assert_eq!(run(&qualified, "go"), expect(2));
}

#[test]
fn integer_type_bounds_remain_unchanged() {
    let src = format!(
        "{PRE}contract C {{
            function go() external pure returns (int256) {{
                return int256(type(int8).max) - int256(type(int8).min);
            }}
            function umax() external pure returns (uint256) {{
                return type(uint8).max;
            }}
        }}"
    );
    assert_eq!(run(&src, "go"), expect(255));
    assert_eq!(run(&src, "umax"), expect(255));
}
