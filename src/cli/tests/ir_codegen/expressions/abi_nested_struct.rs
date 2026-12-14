// Nested all-static structs must flatten into inline ABI words.
//
// `is_static_abi_type_value` used to answer `false` for every struct, so a
// struct field that was itself a struct fell out of the static-slot path and
// the whole argument degraded to the runtime `AbiEncode` handler, which
// serialises a Neo `Array` instead of emitting ABI words. The result was
// 36-38 bytes of non-ABI data for a frame solc encodes as 100.
//
// Expected bytes come from solc 0.8.30 via EthereumJS, not from this
// compiler's own reasoning. The harness executes a zero-argument method, so
// every fixture encodes constants rather than parameters.

use sha3::{Digest, Keccak256};

const ADDRESS: [u8; 20] = [0x11; 20];

fn selector_of(signature: &str) -> [u8; 4] {
    let digest = Keccak256::digest(signature.as_bytes());
    [digest[0], digest[1], digest[2], digest[3]]
}

fn uint_word(value: u64) -> [u8; 32] {
    let mut word = [0u8; 32];
    word[24..].copy_from_slice(&value.to_be_bytes());
    word
}

fn address_word() -> [u8; 32] {
    let mut word = [0u8; 32];
    word[12..].copy_from_slice(&ADDRESS);
    word
}

fn bytes_word(payload: &[u8]) -> [u8; 32] {
    let mut word = [0u8; 32];
    word[..payload.len()].copy_from_slice(payload);
    word
}

fn encode(source: &str) -> Vec<u8> {
    let artifacts = compile_contracts(source, false, 2).expect("compilation failed");
    let result = crate::cli::tests::common::execute_bytecode(&artifacts[0].bytecode);
    assert!(
        result.is_success(),
        "encoding should succeed: exc={:?}",
        result.exception
    );
    result.return_data
}

#[test]
fn abi_encode_call_flattens_a_nested_static_struct() {
    let source = r#"
    pragma solidity ^0.8.20;

    struct Inner { uint256 a; address b; }
    struct Outer { Inner inner; uint256 c; }

    interface ITarget {
        function nestedStruct(Outer memory o) external;
    }

    contract NestedEncode {
        function encode() public pure returns (bytes memory) {
            return abi.encodeCall(
                ITarget.nestedStruct,
                (Outer(Inner(3, address(0x1111111111111111111111111111111111111111)), 5))
            );
        }
    }
    "#;

    let got = encode(source);

    // solc: an all-static struct never needs offsets, so the head is three
    // inline words — the inner struct's two fields plus the outer scalar.
    let mut expected = selector_of("nestedStruct(((uint256,address),uint256))").to_vec();
    expected.extend_from_slice(&uint_word(3));
    expected.extend_from_slice(&address_word());
    expected.extend_from_slice(&uint_word(5));

    assert_eq!(
        got, expected,
        "a nested all-static struct must flatten to inline ABI words"
    );
}

#[test]
fn abi_encode_call_flattens_a_nested_static_struct_local() {
    // The same layout reached through a struct-typed local, which takes the
    // `resolve_struct_param_flat_slots` expansion instead of a literal.
    let source = r#"
    pragma solidity ^0.8.20;

    struct Inner { uint256 a; address b; }
    struct Outer { Inner inner; uint256 c; }

    interface ITarget {
        function nestedStruct(Outer memory o) external;
    }

    contract NestedEncodeLocal {
        function encode() public pure returns (bytes memory) {
            Outer memory o = Outer(
                Inner(3, address(0x1111111111111111111111111111111111111111)),
                5
            );
            return abi.encodeCall(ITarget.nestedStruct, (o));
        }
    }
    "#;

    let got = encode(source);

    let mut expected = selector_of("nestedStruct(((uint256,address),uint256))").to_vec();
    expected.extend_from_slice(&uint_word(3));
    expected.extend_from_slice(&address_word());
    expected.extend_from_slice(&uint_word(5));

    assert_eq!(
        got, expected,
        "a nested struct local must flatten to the same inline words"
    );
}

#[test]
fn abi_encode_call_flattens_a_three_level_static_struct() {
    // Deeper nesting must recurse, not flatten only the outer level.
    let source = r#"
    pragma solidity ^0.8.20;

    struct Leaf { uint256 a; }
    struct Mid { Leaf leaf; address b; }
    struct Top { Mid mid; uint256 c; }

    interface ITarget {
        function deep(Top memory t) external;
    }

    contract DeepEncode {
        function encode() public pure returns (bytes memory) {
            return abi.encodeCall(
                ITarget.deep,
                (Top(Mid(Leaf(3), address(0x1111111111111111111111111111111111111111)), 5))
            );
        }
    }
    "#;

    let got = encode(source);

    let mut expected = selector_of("deep((((uint256),address),uint256))").to_vec();
    expected.extend_from_slice(&uint_word(3));
    expected.extend_from_slice(&address_word());
    expected.extend_from_slice(&uint_word(5));

    assert_eq!(
        got, expected,
        "three levels of static nesting must flatten to three inline words"
    );
}

#[test]
fn abi_encode_call_keeps_a_dynamic_member_struct_dynamic() {
    // A struct with a `bytes` member is dynamic by solc's tuple rule, so it
    // must keep the head+tail layout rather than flattening.
    let source = r#"
    pragma solidity ^0.8.20;

    struct DynPair { uint256 a; bytes b; }

    interface ITarget {
        function dynStruct(DynPair memory d) external;
    }

    contract DynEncode {
        function encode() public pure returns (bytes memory) {
            return abi.encodeCall(ITarget.dynStruct, (DynPair(13, bytes("abcd"))));
        }
    }
    "#;

    let got = encode(source);

    // solc: the single dynamic argument still takes an offset word at the top
    // level, then the struct's own head `[a, offset 64]` and its tail.
    let mut expected = selector_of("dynStruct((uint256,bytes))").to_vec();
    expected.extend_from_slice(&uint_word(32));
    expected.extend_from_slice(&uint_word(13));
    expected.extend_from_slice(&uint_word(64));
    expected.extend_from_slice(&uint_word(4));
    expected.extend_from_slice(&bytes_word(b"abcd"));

    assert_eq!(
        got, expected,
        "a struct with a dynamic member must keep the head+tail layout"
    );
}

#[test]
fn abi_encode_call_flattens_a_static_struct_inside_a_dynamic_struct() {
    // A static member inside a dynamic struct still flattens inline in the
    // head, so the dynamic member's offset counts those two words.
    let source = r#"
    pragma solidity ^0.8.20;

    struct Inner { uint256 a; address b; }
    struct Mixed { Inner inner; bytes tail; }

    interface ITarget {
        function mixed(Mixed memory m) external;
    }

    contract MixedEncode {
        function encode() public pure returns (bytes memory) {
            return abi.encodeCall(
                ITarget.mixed,
                (Mixed(
                    Inner(3, address(0x1111111111111111111111111111111111111111)),
                    bytes("abcd")
                ))
            );
        }
    }
    "#;

    let got = encode(source);

    // solc: the leading offset word addresses the struct, whose own head
    // flattens the static member into two inline words — so the dynamic
    // member's offset is 96, counting those two words.
    let mut expected = selector_of("mixed(((uint256,address),bytes))").to_vec();
    expected.extend_from_slice(&uint_word(32));
    expected.extend_from_slice(&uint_word(3));
    expected.extend_from_slice(&address_word());
    expected.extend_from_slice(&uint_word(96));
    expected.extend_from_slice(&uint_word(4));
    expected.extend_from_slice(&bytes_word(b"abcd"));

    assert_eq!(
        got, expected,
        "a static member of a dynamic struct must flatten inline in the head"
    );
}

/// `abi.encodePacked` used to compile these with no diagnostic at all and emit
/// instruction bytes (or zero-filled words) at runtime. solc rejects every one
/// of them with "Type not supported in packed mode", so the compiler must
/// reject them too rather than silently produce a wrong payload.
#[test]
fn abi_encode_packed_rejects_types_solc_rejects() {
    let cases: [(&str, &str); 6] = [
        ("struct", "struct S { uint256 a; } contract C { function e() public pure returns (bytes memory) { return abi.encodePacked(S(1)); } }"),
        ("nested struct", "struct I { uint256 a; } struct O { I i; uint256 c; } contract C { function e() public pure returns (bytes memory) { return abi.encodePacked(O(I(1), 2)); } }"),
        ("bytes[]", "contract C { function e() public pure returns (bytes memory) { bytes[] memory x = new bytes[](2); return abi.encodePacked(x); } }"),
        ("string[]", "contract C { function e() public pure returns (bytes memory) { string[] memory x = new string[](2); return abi.encodePacked(x); } }"),
        ("struct[]", "struct S { uint256 a; } contract C { function e() public pure returns (bytes memory) { S[] memory x = new S[](2); return abi.encodePacked(x); } }"),
        ("nested array", "contract C { function e() public pure returns (bytes memory) { uint256[][] memory x = new uint256[][](2); return abi.encodePacked(x); } }"),
    ];

    for (name, body) in cases {
        let source = format!("pragma solidity ^0.8.20; {body}");
        let err = compile_contracts(&source, false, 2)
            .err()
            .unwrap_or_else(|| panic!("{name} should be rejected, but compiled"));
        let text = format!("{err:?}");
        assert!(
            text.contains("not supported in packed mode"),
            "{name} should report the packed-mode rejection, got: {text}"
        );
    }
}

/// The rejection must not over-reach. Array elements are padded to 32-byte ABI
/// slots even in packed mode (solc emits 64 bytes for a two-element `uint8[]`),
/// while a top-level scalar keeps its declared width — `address` is 20 bytes.
#[test]
fn abi_encode_packed_still_encodes_accepted_shapes() {
    let cases: [(&str, &str, Vec<u8>); 4] = [
        (
            "uint256[]",
            "uint256[] memory x = new uint256[](2); x[0]=1; x[1]=2; return abi.encodePacked(x);",
            {
                let mut e = uint_word(1).to_vec();
                e.extend_from_slice(&uint_word(2));
                e
            },
        ),
        (
            "uint8[]",
            "uint8[] memory x = new uint8[](2); x[0]=1; x[1]=2; return abi.encodePacked(x);",
            {
                let mut e = uint_word(1).to_vec();
                e.extend_from_slice(&uint_word(2));
                e
            },
        ),
        (
            "address[]",
            "address[] memory x = new address[](1); x[0]=address(0x1111111111111111111111111111111111111111); return abi.encodePacked(x);",
            address_word().to_vec(),
        ),
        (
            "scalars",
            "return abi.encodePacked(uint256(7), address(0x1111111111111111111111111111111111111111));",
            {
                let mut e = uint_word(7).to_vec();
                e.extend_from_slice(&ADDRESS);
                e
            },
        ),
    ];

    for (name, body, expected) in cases {
        let source = format!(
            "pragma solidity ^0.8.20; contract C {{ function e() public pure returns (bytes memory) {{ {body} }} }}"
        );
        assert_eq!(encode(&source), expected, "{name} must keep its solc encoding");
    }
}

/// A tuple literal passed to `abi.encodeWithSelector` / `encodeWithSignature`
/// used to compile with zero diagnostics and lower to the runtime `AbiEncode`
/// fallback, which emits Neo serialization rather than EVM ABI words:
/// `encodeWithSelector(sel, (a, b))` returned 14 bytes where the ABI frame is
/// 68. solc rejects every one of these with "This type cannot be encoded."
#[test]
fn selector_encode_rejects_tuple_literal_args_solc_rejects() {
    let cases: [(&str, &str); 6] = [
        (
            "selector two args",
            "function e(uint256 a, uint256 b) public pure returns (bytes memory) { return abi.encodeWithSelector(bytes4(0x11223344), (a, b)); }",
        ),
        (
            "selector mixed",
            "function e(uint256 a, bytes memory b) public pure returns (bytes memory) { return abi.encodeWithSelector(bytes4(0x11223344), (a, b)); }",
        ),
        (
            "selector empty tuple",
            "function e() public pure returns (bytes memory) { return abi.encodeWithSelector(bytes4(0x11223344), ()); }",
        ),
        (
            "selector nested tuple",
            "function e(uint256 v) public pure returns (bytes memory) { return abi.encodeWithSelector(bytes4(0x11223344), ((v, v), v)); }",
        ),
        (
            "signature two args",
            r#"function e(uint256 a, uint256 b) public pure returns (bytes memory) { return abi.encodeWithSignature("foo(uint256,uint256)", (a, b)); }"#,
        ),
        (
            "signature mixed",
            r#"function e(uint256 a, bytes memory b) public pure returns (bytes memory) { return abi.encodeWithSignature("foo(uint256,bytes)", (a, b)); }"#,
        ),
    ];

    for (name, body) in cases {
        let source = format!("pragma solidity ^0.8.20; contract C {{ {body} }}");
        let err = compile_contracts(&source, false, 2)
            .err()
            .unwrap_or_else(|| panic!("{name} should be rejected, but compiled"));
        let text = format!("{err:?}");
        assert!(
            text.contains("This type cannot be encoded"),
            "{name} should report the tuple-literal rejection, got: {text}"
        );
    }
}

/// The rejection must not over-reach: a struct value, a plain scalar and a
/// dynamic array are all encodable and must still compile.
#[test]
fn selector_encode_still_accepts_non_tuple_args() {
    let cases: [(&str, &str); 4] = [
        (
            "scalar",
            "function e(uint256 v) public pure returns (bytes memory) { return abi.encodeWithSelector(bytes4(0x11223344), v); }",
        ),
        (
            "struct value",
            "struct S { uint256 a; bool b; } function e(S memory s) public pure returns (bytes memory) { return abi.encodeWithSelector(bytes4(0x11223344), s); }",
        ),
        (
            "dynamic array",
            "function e(uint256[] memory a) public pure returns (bytes memory) { return abi.encodeWithSelector(bytes4(0x11223344), a); }",
        ),
        (
            "signature scalar",
            r#"function e(uint256 v) public pure returns (bytes memory) { return abi.encodeWithSignature("foo(uint256)", v); }"#,
        ),
    ];

    for (name, body) in cases {
        let source = format!("pragma solidity ^0.8.20; contract C {{ {body} }}");
        assert!(
            compile_contracts(&source, false, 2).is_ok(),
            "{name} must still compile"
        );
    }
}
