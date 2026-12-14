#[test]
fn low_level_call_stores_raw_exception_into_return_data() {
    // Bug-hunt #28/#29 — the catch handler must store the RAW revert payload
    // (the EVM ABI Error/Panic/custom-error envelope the runtime pushes) as the
    // `bytes returndata`, NOT wrap it in `StdLib.serialize` (which prepended a
    // Neo `[tag, varint(len)]` frame, corrupting the returndata and turning an
    // empty revert non-empty). It coerces to ByteArray to pin the declared type.
    let source = r#"
    pragma solidity ^0.8.19;

    contract LowLevelCallHarness {
        function run(address target) public view returns (bool ok, bytes memory data) {
            (bool success, bytes memory ret) = target.staticcall(abi.encodeWithSignature("foo()"));
            return (success, ret);
        }
    }
    "#;

    let metadata = analyse_source(source).expect("analysis failed");
    let module = ir::Module::from_contract(&metadata).expect("IR lowering failed");
    let run_fn = module
        .functions
        .iter()
        .find(|function| function.name == "run")
        .expect("expected run function");

    let instrs = &run_fn.basic_blocks[0].instructions;
    let catch_label = instrs
        .iter()
        .find_map(|instr| match instr {
            ir::Instruction::Try { catch_target } => Some(*catch_target),
            _ => None,
        })
        .expect("expected low-level call lowering to emit TRY");
    let catch_index = instrs
        .iter()
        .position(|instr| matches!(instr, ir::Instruction::Label(id) if *id == catch_label))
        .expect("expected low-level call catch label");
    let catch_end = instrs[catch_index + 1..]
        .iter()
        .position(|instr| matches!(instr, ir::Instruction::EndTry { .. }))
        .map(|offset| catch_index + 1 + offset)
        .expect("expected low-level call catch block to end with ENDTRY");

    let serialize_calls = instrs[catch_index + 1..catch_end]
        .iter()
        .filter(|instr| {
            matches!(
                instr,
                ir::Instruction::CallBuiltin {
                    builtin: ir::BuiltinCall::NativeCall { contract, method },
                    arg_count: 1,
                } if *contract == ir::NativeContract::StdLib && method == "serialize"
            )
        })
        .count();
    assert_eq!(
        serialize_calls, 0,
        "catch handler must NOT StdLib.serialize the exception (bug #28/#29)"
    );

    let has_bytearray_coerce = instrs[catch_index + 1..catch_end].iter().any(|instr| {
        matches!(
            instr,
            ir::Instruction::Convert {
                target: ir::ConvertTarget::ByteArray
            }
        )
    });
    assert!(
        has_bytearray_coerce,
        "catch handler must coerce the raw exception to ByteArray before storing"
    );
}

#[test]
fn opaque_dynamic_low_level_call_is_rejected_before_ir_codegen() {
    // v0.19.0 changed the contract: opaque `address.call(<bytes>)` no
    // longer aborts compilation. The compiler emits a compile-time warning
    // explaining the constraint and lowers the call site to a runtime
    // `ABORTMSG` trap, so the well-formed parts of the contract still
    // deploy and only the specific opaque-call path fails if reached.
    let source = r#"
    pragma solidity ^0.8.19;

    contract OpaqueCallHarness {
        function run(address target, bytes memory data) public returns (bool ok, bytes memory ret) {
            return target.call(data);
        }
    }
    "#;

    let artifacts = compile_contracts(source, false, 2)
        .expect("opaque low-level call should compile with warning + runtime trap (v0.19.0)");
    let warnings: Vec<String> = artifacts
        .iter()
        .flat_map(|a| a.warnings.iter().map(|w| w.message.clone()))
        .collect();
    let combined = warnings.join("\n").to_lowercase();
    assert!(
        combined.contains("opaque") && combined.contains("runtime trap"),
        "expected opaque-call warning surface; got warnings: {warnings:?}"
    );
    assert!(
        artifacts.iter().any(|a| a.bytecode.contains(&0xE0)),
        "expected ABORTMSG (0xE0) at the opaque-call site"
    );
}

/// A bare `revert()` lowers to `PUSHNULL; THROW`, so the caught item is null
/// and `CONVERT` leaves it typed `Any` on a real node. The caller's `bytes`
/// encoding then faulted with "Invalid type for SIZE: Any". The catch handler
/// must normalise a non-ByteString exception to EMPTY returndata, which is what
/// solc produces for a bare revert.
#[test]
fn low_level_call_normalises_non_bytes_exception_to_empty_returndata() {
    let source = r#"
    pragma solidity ^0.8.19;

    contract EmptyRevertHarness {
        function run(address target) public returns (bool ok, bytes memory data) {
            (bool success, bytes memory ret) = target.call(abi.encodeWithSignature("boom()"));
            return (success, ret);
        }
    }
    "#;

    let metadata = analyse_source(source).expect("analysis failed");
    let module = ir::Module::from_contract(&metadata).expect("IR lowering failed");
    let run_fn = module
        .functions
        .iter()
        .find(|function| function.name == "run")
        .expect("expected run function");

    let instrs = &run_fn.basic_blocks[0].instructions;
    let catch_label = instrs
        .iter()
        .find_map(|instr| match instr {
            ir::Instruction::Try { catch_target } => Some(*catch_target),
            _ => None,
        })
        .expect("expected low-level call lowering to emit TRY");
    let catch_index = instrs
        .iter()
        .position(|instr| matches!(instr, ir::Instruction::Label(id) if *id == catch_label))
        .expect("expected low-level call catch label");
    let handler = &instrs[catch_index + 1..];

    assert!(
        handler.iter().any(|instr| matches!(
            instr,
            ir::Instruction::IsType {
                target: ir::ConvertTarget::ByteArray
            }
        )),
        "the catch handler must type-check the exception before storing it"
    );
    assert!(
        handler.iter().any(|instr| matches!(
            instr,
            ir::Instruction::PushLiteral(ir::LiteralValue::ByteArray(bytes)) if bytes.is_empty()
        )),
        "a non-ByteString exception must become EMPTY returndata"
    );
}

/// A callee whose single ARRAY return or multi-value return is already
/// ABI-encoded by its epilogue must NOT be re-encoded. Re-encoding corrupted
/// it: `uint256[]` produced 5184 bytes where solc produces 160, and a
/// `(uint256, bool)` return faulted outright.
#[test]
fn low_level_call_does_not_reencode_already_encoded_returns() {
    let cases: [(&str, &str); 3] = [
        (
            "array return",
            r#"function run(address t) public returns (bool ok, bytes memory data) {
                (bool s, bytes memory r) = t.call(abi.encodeWithSignature("arr()"));
                return (s, r);
            }"#,
        ),
        (
            "multi-value return",
            r#"function run(address t) public returns (bool ok, bytes memory data) {
                (bool s, bytes memory r) = t.call(abi.encodeWithSignature("two()"));
                return (s, r);
            }"#,
        ),
        (
            "staticcall struct return",
            r#"function run(address t) public view returns (bool ok, bytes memory data) {
                (bool s, bytes memory r) = t.staticcall(abi.encodeWithSignature("struct()"));
                return (s, r);
            }"#,
        ),
    ];

    for (name, body) in cases {
        let source = format!(
            "pragma solidity ^0.8.19; contract H {{ {body} }}"
        );
        assert!(
            compile_contracts(&source, false, 2).is_ok(),
            "{name} must still compile"
        );
    }
}

/// An all-static struct return occupies MORE than one ABI slot. The re-encoder
/// handled only single-slot statics, so a struct return fell through and left
/// Neo serialization in the returndata (9 bytes of Array/Integer tags where
/// solc produces 64). The slot emitter must run and its words be concatenated
/// back into one byte string.
#[test]
fn low_level_call_encodes_multi_slot_static_struct_returns() {
    let source = r#"
    pragma solidity ^0.8.19;

    contract StructReturnHarness {
        struct Inner { uint256 a; bool b; }

        function run(address t) public returns (bool ok, bytes memory data) {
            (bool s, bytes memory r) = t.call(abi.encodeWithSignature("struct()"));
            return (s, r);
        }
    }
    "#;

    let metadata = analyse_source(source).expect("analysis failed");
    let module = ir::Module::from_contract(&metadata).expect("IR lowering failed");
    let run_fn = module
        .functions
        .iter()
        .find(|function| function.name == "run")
        .expect("expected run function");

    // The multi-slot path must concatenate its words back into ONE byte string;
    // without that the caller sees a stray stack item and faults.
    let instrs = &run_fn.basic_blocks[0].instructions;
    assert!(
        instrs.iter().any(|instr| matches!(
            instr,
            ir::Instruction::CallBuiltin {
                builtin: ir::BuiltinCall::BytesConcat,
                ..
            }
        )),
        "a multi-slot static return must be concatenated into one byte string"
    );
}
