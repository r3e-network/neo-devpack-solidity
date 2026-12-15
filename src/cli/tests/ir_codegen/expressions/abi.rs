#[test]
fn abi_encode_preserves_argument_order() {
    let source = r#"
    pragma solidity ^0.8.20;

    contract EncodeOrder {
        function encode() public pure returns (bytes memory) {
            return abi.encode(uint256(1), uint256(2));
        }
    }
    "#;

    let artifacts = compile_contracts(source, false, 2).expect("compilation failed");
    let result = crate::cli::tests::common::execute_bytecode(&artifacts[0].bytecode);
    assert!(result.is_success(), "expected encode() to succeed");

    let mut expected = vec![0u8; 64];
    expected[24..32].copy_from_slice(&1u64.to_be_bytes());
    expected[56..64].copy_from_slice(&2u64.to_be_bytes());
    assert_eq!(
        result.return_data, expected,
        "abi.encode(uint256(1), uint256(2)) must preserve argument order"
    );
}

#[test]
fn msg_data_lowers_to_runtime_input_data_with_arguments() {
    // msg.data now lowers to `RuntimeValue::MsgData`, which the bytecode emitter
    // resolves via `System.Runtime.GetScriptContainer.Script` (index 7 —
    // the raw input_data bytes passed to `execute`). The IR should therefore
    // contain exactly one `LoadRuntimeValue(MsgData)` and no argument-synthesis
    // (no selector push, no AbiEncode, no BytesConcat for this access).
    let source = r#"
    pragma solidity ^0.8.19;

    contract MsgDataHarness {
        function payload(uint256 a, address b) public pure returns (bytes memory) {
            return msg.data;
        }
    }
    "#;

    let metadata = analyse_source(source).expect("analysis failed");
    let ir_module = ir::Module::from_contract(&metadata).expect("IR lowering failed");
    let payload_function = ir_module
        .functions
        .iter()
        .find(|function| function.name == "payload")
        .expect("payload function");

    let instrs: Vec<_> = payload_function
        .basic_blocks
        .iter()
        .flat_map(|block| block.instructions.iter())
        .collect();

    let msg_data_loads = instrs
        .iter()
        .filter(|instr| {
            matches!(
                instr,
                ir::Instruction::LoadRuntimeValue(ir::RuntimeValue::MsgData)
            )
        })
        .count();
    assert_eq!(
        msg_data_loads, 1,
        "expected msg.data to lower to a single LoadRuntimeValue(MsgData) — found {msg_data_loads}",
    );

    // The old selector-prefix synthesis must be gone: no AbiEncode + BytesConcat
    // pair attributable to msg.data (function has no other abi.encode calls).
    assert!(
        !instrs.iter().any(|instr| matches!(
            instr,
            ir::Instruction::CallBuiltin {
                builtin: ir::BuiltinCall::AbiEncode,
                ..
            }
        )),
        "expected no AbiEncode for the new msg.data lowering",
    );
    // Keccak256 is still imported elsewhere in the module; keep the use-site
    // alive so the import doesn't go stale.
    let _ = Keccak256::new();
}

#[test]
fn msg_data_with_no_params_lowers_to_runtime_input_data() {
    let source = r#"
    pragma solidity ^0.8.19;

    contract MsgDataHarness {
        function payload() public pure returns (bytes memory) {
            return msg.data;
        }
    }
    "#;

    let metadata = analyse_source(source).expect("analysis failed");
    let ir_module = ir::Module::from_contract(&metadata).expect("IR lowering failed");
    let payload_function = ir_module
        .functions
        .iter()
        .find(|function| function.name == "payload")
        .expect("payload function");

    let instrs: Vec<_> = payload_function
        .basic_blocks
        .iter()
        .flat_map(|block| block.instructions.iter())
        .collect();

    assert!(
        instrs.iter().any(|instr| matches!(
            instr,
            ir::Instruction::LoadRuntimeValue(ir::RuntimeValue::MsgData)
        )),
        "expected msg.data with no params to lower to LoadRuntimeValue(MsgData)",
    );
    assert!(
        !instrs.iter().any(|instr| matches!(
            instr,
            ir::Instruction::CallBuiltin {
                builtin: ir::BuiltinCall::BytesConcat,
                ..
            }
        )),
        "expected msg.data with no params not to call BytesConcat",
    );
}

#[test]
fn on_nep11_payment_msg_data_uses_param_3() {
    let source = r#"
    pragma solidity ^0.8.19;

    contract Nep11PaymentHarness {
        function onNEP11Payment(address from, uint256 amount, bytes32 tokenId, bytes memory data) external {
            bytes memory d = msg.data;
        }
    }
    "#;

    let metadata = analyse_source(source).expect("analysis failed");
    let ir_module = ir::Module::from_contract(&metadata).expect("IR lowering failed");
    let payment_function = ir_module
        .functions
        .iter()
        .find(|function| function.name == "onNEP11Payment")
        .expect("onNEP11Payment function");

    let instrs: Vec<_> = payment_function
        .basic_blocks
        .iter()
        .flat_map(|block| block.instructions.iter())
        .collect();

    // onNEP11Payment has data at param index 3 (after from, amount, tokenId)
    assert!(
        instrs
            .iter()
            .any(|instr| matches!(instr, ir::Instruction::LoadParameter(3))),
        "expected msg.data in onNEP11Payment to load parameter 3 (data), got: {:?}",
        instrs
            .iter()
            .filter(|i| matches!(i, ir::Instruction::LoadParameter(_)))
            .collect::<Vec<_>>()
    );
}

#[test]
fn abi_encode_with_signature_lowers_to_selector_prefix_plus_encoded_args() {
    let source = r#"
    pragma solidity ^0.8.19;

    contract EncodeSigHarness {
        function payload() public pure returns (bytes memory) {
            return abi.encodeWithSignature("foo(uint256)", 7);
        }
    }
    "#;

    let artifacts = compile_contracts(source, false, 0).expect("compile");
    let artifact = artifacts
        .iter()
        .find(|a| a.metadata.name == "EncodeSigHarness")
        .expect("contract artifact");

    let ir_module = ir::Module::from_contract(&artifact.metadata).expect("build IR");
    let payload_function = ir_module
        .functions
        .iter()
        .find(|function| function.name == "payload")
        .expect("payload function");

    let mut hasher = Keccak256::new();
    hasher.update("foo(uint256)".as_bytes());
    let digest = hasher.finalize();
    let expected_selector = digest[..4].to_vec();

    let instrs: Vec<_> = payload_function
        .basic_blocks
        .iter()
        .flat_map(|block| block.instructions.iter())
        .collect();

    assert!(
        instrs.iter().any(|instr| matches!(
            instr,
            ir::Instruction::PushLiteral(ir::LiteralValue::ByteArray(bytes)) if *bytes == expected_selector
        )),
        "expected abi.encodeWithSignature to push the selector prefix"
    );
    assert!(
        !instrs.iter().any(|instr| matches!(
            instr,
            ir::Instruction::CallBuiltin {
                builtin: ir::BuiltinCall::AbiEncode,
                ..
            }
        )),
        "static abi.encodeWithSignature payload should lower without pseudo-native AbiEncode"
    );
    assert!(
        instrs.iter().any(|instr| matches!(
            instr,
            ir::Instruction::CallBuiltin {
                builtin: ir::BuiltinCall::BytesConcat,
                arg_count: 2,
            }
        )),
        "expected abi.encodeWithSignature to concatenate selector and encoded args"
    );
}

#[test]
fn abi_encode_with_selector_lowers_to_selector_prefix_plus_encoded_args() {
    let source = r#"
    pragma solidity ^0.8.19;

    interface IFoo {
        function bar(uint256 x) external returns (bool);
    }

    contract EncodeSelectorHarness {
        function payload() public pure returns (bytes memory) {
            return abi.encodeWithSelector(IFoo.bar.selector, 7);
        }
    }
    "#;

    let artifacts = compile_contracts(source, false, 0).expect("compile");
    let artifact = artifacts
        .iter()
        .find(|a| a.metadata.name == "EncodeSelectorHarness")
        .expect("contract artifact");

    let ir_module = ir::Module::from_contract(&artifact.metadata).expect("build IR");
    let payload_function = ir_module
        .functions
        .iter()
        .find(|function| function.name == "payload")
        .expect("payload function");

    let mut hasher = Keccak256::new();
    hasher.update("bar(uint256)".as_bytes());
    let digest = hasher.finalize();
    let expected_selector = digest[..4].to_vec();

    let instrs: Vec<_> = payload_function
        .basic_blocks
        .iter()
        .flat_map(|block| block.instructions.iter())
        .collect();

    assert!(
        instrs.iter().any(|instr| matches!(
            instr,
            ir::Instruction::PushLiteral(ir::LiteralValue::ByteArray(bytes)) if *bytes == expected_selector
        )),
        "expected abi.encodeWithSelector to push the selector prefix"
    );
    assert!(
        !instrs.iter().any(|instr| matches!(
            instr,
            ir::Instruction::CallBuiltin {
                builtin: ir::BuiltinCall::AbiEncode,
                ..
            }
        )),
        "static abi.encodeWithSelector payload should lower without pseudo-native AbiEncode"
    );
    assert!(
        instrs.iter().any(|instr| matches!(
            instr,
            ir::Instruction::CallBuiltin {
                builtin: ir::BuiltinCall::BytesConcat,
                arg_count: 2,
            }
        )),
        "expected abi.encodeWithSelector to concatenate selector and encoded args"
    );
}

/// solc encodes a fixed-size array as a STATIC ABI type: `abi.encode(uint256[2])`
/// is the 64-byte concatenation of its two words, with no offset word and no
/// length prefix. The same values in `uint256[]` encode as
/// `offset || length || elements` (128 bytes). `ValueType::Array` collapses
/// both shapes, so the compiler has to read the declared bounds — this pins
/// both layouts at runtime to catch a regression in either.
#[test]
fn abi_encode_inlines_a_fixed_size_array_instead_of_prefixing_a_length() {
    let source = r#"
    pragma solidity ^0.8.20;

    contract FixedArrEncode {
        function encodeFixed() public pure returns (bytes memory) {
            uint256[2] memory a;
            a[0] = 1;
            a[1] = 2;
            return abi.encode(a);
        }
    }

    contract DynamicArrEncode {
        function encodeDynamic() public pure returns (bytes memory) {
            uint256[] memory a = new uint256[](2);
            a[0] = 1;
            a[1] = 2;
            return abi.encode(a);
        }
    }
    "#;

    let artifacts = compile_contracts(source, false, 2).expect("compilation failed");

    let fixed = artifacts
        .iter()
        .find(|artifact| artifact.metadata.name == "FixedArrEncode")
        .expect("FixedArrEncode artifact");
    let fixed_result = crate::cli::tests::common::execute_bytecode(&fixed.bytecode);
    assert!(
        fixed_result.is_success(),
        "encodeFixed() must succeed: {fixed_result:?}"
    );
    let mut expected_fixed = vec![0u8; 64];
    expected_fixed[24..32].copy_from_slice(&1u64.to_be_bytes());
    expected_fixed[56..64].copy_from_slice(&2u64.to_be_bytes());
    assert_eq!(
        fixed_result.return_data, expected_fixed,
        "abi.encode(uint256[2]) must inline both words — no offset, no length"
    );

    let dynamic = artifacts
        .iter()
        .find(|artifact| artifact.metadata.name == "DynamicArrEncode")
        .expect("DynamicArrEncode artifact");
    let dynamic_result = crate::cli::tests::common::execute_bytecode(&dynamic.bytecode);
    assert!(
        dynamic_result.is_success(),
        "encodeDynamic() must succeed: {dynamic_result:?}"
    );
    let mut expected_dynamic = vec![0u8; 128];
    expected_dynamic[31] = 32; // head offset to the tail
    expected_dynamic[63] = 2; // length word
    expected_dynamic[88..96].copy_from_slice(&1u64.to_be_bytes());
    expected_dynamic[120..128].copy_from_slice(&2u64.to_be_bytes());
    assert_eq!(
        dynamic_result.return_data, expected_dynamic,
        "abi.encode(uint256[]) keeps the offset+length wrapper"
    );
}

/// A struct FIELD declared as a fixed-size array is a STATIC ABI type, the
/// same rule at every level: `abi.encode` inlines its words and `abi.decode`
/// must read the same inline slots back into the struct's nested Array.
/// Before the fix the field took the dynamic tail (offset + length prefix),
/// which diverged from solc and also broke round-tripping against solc bytes.
#[test]
fn abi_encode_and_decode_round_trip_fixed_array_struct_fields() {
    let source = r#"
    pragma solidity ^0.8.20;

    contract FixedStructRoundTrip {
        struct FixedS { uint256 a; uint256[2] b; }

        function roundTrip() public pure returns (bytes memory) {
            FixedS memory s;
            s.a = 1;
            s.b[0] = 2;
            s.b[1] = 3;
            FixedS memory d = abi.decode(abi.encode(s), (FixedS));
            return abi.encode(d);
        }
    }

    contract MixedStructRoundTrip {
        struct Mixed { uint256[2] b; string s; }

        function roundTrip() public pure returns (bytes memory) {
            Mixed memory m;
            m.b[0] = 1;
            m.b[1] = 2;
            m.s = "hi";
            Mixed memory d = abi.decode(abi.encode(m), (Mixed));
            return abi.encode(d);
        }
    }

    contract FixedListRoundTrip {
        struct FixedS { uint256 a; uint256[2] b; }
        struct FixedList { FixedS[2] list; uint256 z; }

        function roundTrip() public pure returns (bytes memory) {
            FixedList memory h;
            h.list[0].a = 1;
            h.list[0].b[0] = 2;
            h.list[0].b[1] = 3;
            h.list[1].a = 4;
            h.list[1].b[0] = 5;
            h.list[1].b[1] = 6;
            h.z = 7;
            FixedList memory d = abi.decode(abi.encode(h), (FixedList));
            return abi.encode(d);
        }
    }
    "#;

    let artifacts = compile_contracts(source, false, 2).expect("compilation failed");

    let fixed = artifacts
        .iter()
        .find(|artifact| artifact.metadata.name == "FixedStructRoundTrip")
        .expect("FixedStructRoundTrip artifact");
    let fixed_result = crate::cli::tests::common::execute_bytecode(&fixed.bytecode);
    assert!(
        fixed_result.is_success(),
        "fixed struct round-trip must succeed: {fixed_result:?}"
    );
    let mut expected_fixed = vec![0u8; 96];
    for (slot, value) in [1u64, 2, 3].iter().enumerate() {
        expected_fixed[slot * 32 + 24..slot * 32 + 32].copy_from_slice(&value.to_be_bytes());
    }
    assert_eq!(
        fixed_result.return_data, expected_fixed,
        "struct field uint256[2] encodes inline at 3 words and decodes back"
    );

    let mixed = artifacts
        .iter()
        .find(|artifact| artifact.metadata.name == "MixedStructRoundTrip")
        .expect("MixedStructRoundTrip artifact");
    let mixed_result = crate::cli::tests::common::execute_bytecode(&mixed.bytecode);
    assert!(
        mixed_result.is_success(),
        "mixed struct round-trip must succeed: {mixed_result:?}"
    );
    // solc 0.8.30 for `Mixed{ [1,2], "hi" }`: outer offset 0x20, then head
    // [1, 2, 0x60], length 2, "hi" zero-padded to 32 bytes.
    let mut expected_mixed = vec![0u8; 192];
    expected_mixed[31] = 0x20;
    expected_mixed[63] = 1;
    expected_mixed[95] = 2;
    expected_mixed[127] = 0x60;
    expected_mixed[159] = 2;
    expected_mixed[160] = b'h';
    expected_mixed[161] = b'i';
    assert_eq!(
        mixed_result.return_data, expected_mixed,
        "fixed array field is inline in the head beside a dynamic string field"
    );

    let list = artifacts
        .iter()
        .find(|artifact| artifact.metadata.name == "FixedListRoundTrip")
        .expect("FixedListRoundTrip artifact");
    let list_result = crate::cli::tests::common::execute_bytecode(&list.bytecode);
    assert!(
        list_result.is_success(),
        "fixed list struct round-trip must succeed: {list_result:?}"
    );
    let mut expected_list = vec![0u8; 224];
    for (slot, value) in [1u64, 2, 3, 4, 5, 6, 7].iter().enumerate() {
        expected_list[slot * 32 + 24..slot * 32 + 32].copy_from_slice(&value.to_be_bytes());
    }
    assert_eq!(
        list_result.return_data, expected_list,
        "a fixed array of static struct fields expands to its inline words"
    );
}

/// A struct declaration can put a fixed-size array field anywhere in its
/// nesting, and the ABI canonical type must render the declared bound:
/// `Outer{ FixedS inner; uint256 z }` with `FixedS.b` declared `uint256[2]`
/// hashes as `((uint256,uint256[2]),uint256)`, not `((uint256,uint256[]),...)`.
/// The payload must inline every static word (including the nested struct's
/// fixed-array field) and point the dynamic string at its tail.
#[test]
fn custom_error_nested_struct_fixed_array_selector_and_payload() {
    use neo_devpack_solidity::runtime::types::StackItem;
    use neo_devpack_solidity::runtime::{NeoRuntime, RuntimeConfig};

    let source = r#"
    pragma solidity ^0.8.20;

    contract RevertNested {
        struct FixedS { uint256 a; uint256[2] b; }
        struct Outer { FixedS inner; uint256 z; }
        error Mixed(Outer o, string msg);

        function fail(string memory m) external pure {
            revert Mixed(Outer(FixedS(1, [uint256(2), uint256(3)]), 4), m);
        }
    }
    "#;

    let artifacts = compile_contracts(source, false, 2).expect("compilation failed");
    let art = artifacts
        .iter()
        .find(|artifact| artifact.metadata.name == "RevertNested")
        .expect("RevertNested artifact");
    let mut runtime = NeoRuntime::new(RuntimeConfig::default()).expect("runtime");
    let result = runtime
        .call_method(
            &art.bytecode,
            &art.tokens,
            &art.manifest,
            "fail",
            &[StackItem::byte_array(b"hi".to_vec())],
        )
        .expect("fail call");
    assert!(!result.is_success(), "fail() must revert");

    // solc 0.8.30: keccak256("Mixed(((uint256,uint256[2]),uint256),string)")[..4]
    // followed by [1, 2, 3, 4, offset=0xa0, len=2, "hi" padded].
    let mut expected = Vec::new();
    expected.extend_from_slice(&[0x51, 0xbc, 0xf4, 0xb7]);
    for value in [1u64, 2, 3, 4] {
        let mut slot = [0u8; 32];
        slot[24..].copy_from_slice(&value.to_be_bytes());
        expected.extend_from_slice(&slot);
    }
    let mut offset = [0u8; 32];
    offset[31] = 0xa0;
    expected.extend_from_slice(&offset);
    let mut len = [0u8; 32];
    len[31] = 2;
    expected.extend_from_slice(&len);
    let mut data = [0u8; 32];
    data[0] = b'h';
    data[1] = b'i';
    expected.extend_from_slice(&data);

    assert_eq!(
        result.return_data, expected,
        "custom error payload must match solc (selector with uint256[2] and inline struct words)"
    );
}

/// Implicit named returns with a static multi-slot struct must inline the
/// struct's words (including a `uint256[2]` field) beside the other return
/// value, exactly as solc encodes the tuple.
#[test]
fn implicit_multi_return_inlines_static_struct_fields() {
    use neo_devpack_solidity::runtime::types::StackItem;
    use neo_devpack_solidity::runtime::{NeoRuntime, RuntimeConfig};

    let source = r#"
    pragma solidity ^0.8.20;

    contract ImplicitStructTuple {
        struct FixedS { uint256 a; uint256[2] b; }

        function values() public pure returns (FixedS memory s, uint256 x) {
            s.a = 1;
            s.b[0] = 2;
            s.b[1] = 3;
            x = 4;
        }
    }
    "#;

    let artifacts = compile_contracts(source, false, 2).expect("compilation failed");
    let art = artifacts
        .iter()
        .find(|artifact| artifact.metadata.name == "ImplicitStructTuple")
        .expect("ImplicitStructTuple artifact");
    let mut runtime = NeoRuntime::new(RuntimeConfig::default()).expect("runtime");
    let result = runtime
        .call_method(
            &art.bytecode,
            &art.tokens,
            &art.manifest,
            "values",
            &[] as &[StackItem],
        )
        .expect("values call");
    assert!(
        result.is_success(),
        "values() must succeed: {:?}",
        result.exception
    );

    let mut expected = vec![0u8; 128];
    for (slot, value) in [1u64, 2, 3, 4].iter().enumerate() {
        expected[slot * 32 + 24..slot * 32 + 32].copy_from_slice(&value.to_be_bytes());
    }
    assert_eq!(
        result.return_data, expected,
        "implicit return tuple must inline the struct's 3 words followed by x"
    );
}

/// `abi.encode(arr, "hi")` where `arr` is a fixed-size array of a struct that
/// itself has a fixed-size array field: the head section must count the
/// struct leaf's bytes through the context-aware slot count, so the array's
/// 6 inline words precede the string offset (`0xe0`), matching solc.
#[test]
fn abi_encode_fixed_struct_array_head_counts_nested_slots() {
    use neo_devpack_solidity::runtime::types::StackItem;
    use neo_devpack_solidity::runtime::{NeoRuntime, RuntimeConfig};

    let source = r#"
    pragma solidity ^0.8.20;

    contract EncodeFixedStructArray {
        struct FixedS { uint256 a; uint256[2] b; }

        function enc() public pure returns (bytes memory) {
            FixedS[2] memory arr;
            arr[0].a = 1;
            arr[0].b[0] = 2;
            arr[0].b[1] = 3;
            arr[1].a = 4;
            arr[1].b[0] = 5;
            arr[1].b[1] = 6;
            return abi.encode(arr, "hi");
        }
    }
    "#;

    let artifacts = compile_contracts(source, false, 2).expect("compilation failed");
    let art = artifacts
        .iter()
        .find(|artifact| artifact.metadata.name == "EncodeFixedStructArray")
        .expect("EncodeFixedStructArray artifact");
    let mut runtime = NeoRuntime::new(RuntimeConfig::default()).expect("runtime");
    let result = runtime
        .call_method(
            &art.bytecode,
            &art.tokens,
            &art.manifest,
            "enc",
            &[] as &[StackItem],
        )
        .expect("enc call");
    assert!(
        result.is_success(),
        "enc() must succeed: {:?}",
        result.exception
    );

    // The `bytes memory` return value itself is handed back verbatim (no
    // outer offset/len wrapper), so the bytes are the ABI body solc produces:
    // 6 inline words, the string offset 0xe0, length 2, "hi" padded.
    let mut expected = vec![0u8; 288];
    for (slot, value) in [1u64, 2, 3, 4, 5, 6].iter().enumerate() {
        expected[slot * 32 + 24..slot * 32 + 32].copy_from_slice(&value.to_be_bytes());
    }
    expected[6 * 32 + 31] = 0xe0;
    expected[7 * 32 + 31] = 2;
    expected[8 * 32] = b'h';
    expected[8 * 32 + 1] = b'i';
    assert_eq!(
        result.return_data, expected,
        "fixed array of struct leaves must inline 6 words with the tail offset at 0xe0"
    );
}
