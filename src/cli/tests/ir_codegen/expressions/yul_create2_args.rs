#[test]
fn yul_create2_with_appended_arguments_marks_the_instruction() {
    // `abi.encodePacked(type(C).creationCode, abi.encode(args))` is the EVM
    // `new C{salt: s}(args)` idiom. The buffer must lower to a raw CAT of the
    // image and the argument payload — the runtime packed handler emits a Neo
    // `serialize` frame, which is not an EVM init code — and the CREATE2
    // instruction must record that arguments follow the image.
    let source = r#"
    pragma solidity ^0.8.24;
    contract Child { uint256 public value; constructor(uint256 v) { value = v; } }
    contract Factory {
        function deploy(bytes32 salt, uint256 v) external returns (address) {
            bytes memory init = abi.encodePacked(type(Child).creationCode, abi.encode(v));
            address deployed;
            assembly {
                deployed := create2(0, add(init, 32), mload(init), salt)
            }
            return deployed;
        }
    }
    "#;
    let contracts = analyse_all_sources(source).expect("analysis failed");
    let metadata = contracts
        .into_iter()
        .find(|contract| contract.name == "Factory")
        .expect("Factory contract");
    let module = ir::Module::from_contract(&metadata).expect("IR lowering failed");
    let deploy = module
        .functions
        .iter()
        .find(|function| function.name == "deploy")
        .expect("deploy function");
    let instrs = &deploy.basic_blocks[0].instructions;

    let store = instrs
        .iter()
        .position(|instr| matches!(instr, ir::Instruction::StoreLocal(0)))
        .expect("the init buffer is stored in local 0");
    // Memory `bytes` locals are normalized to a writable Buffer (`CAT` yields
    // an immutable ByteString), so the concatenation sits under the conversion.
    let concat_at = match &instrs[store - 1] {
        ir::Instruction::Convert {
            target: ir::ConvertTarget::Buffer,
        } => store - 2,
        _ => store - 1,
    };
    assert!(
        matches!(
            &instrs[concat_at],
            ir::Instruction::CallBuiltin {
                builtin: ir::BuiltinCall::BytesConcat,
                arg_count: 2
            }
        ),
        "the appended payload must concatenate raw bytes, got {:?}",
        instrs[concat_at]
    );
    assert!(
        instrs.iter().any(|instr| matches!(
            instr,
            ir::Instruction::Create2 {
                name,
                appends_args: true
            } if name == "Child"
        )),
        "expected a Create2 instruction that records the appended arguments"
    );
}

#[test]
fn yul_create2_without_appended_arguments_stays_plain() {
    let source = r#"
    pragma solidity ^0.8.24;
    contract Child { uint256 public marker; constructor() { marker = 1; } }
    contract Factory {
        function deploy(bytes32 salt) external returns (address) {
            bytes memory image = type(Child).creationCode;
            address deployed;
            assembly {
                deployed := create2(0, add(image, 32), mload(image), salt)
            }
            return deployed;
        }
    }
    "#;
    let contracts = analyse_all_sources(source).expect("analysis failed");
    let metadata = contracts
        .into_iter()
        .find(|contract| contract.name == "Factory")
        .expect("Factory contract");
    let module = ir::Module::from_contract(&metadata).expect("IR lowering failed");
    let deploy = module
        .functions
        .iter()
        .find(|function| function.name == "deploy")
        .expect("deploy function");
    assert!(
        deploy.basic_blocks[0].instructions.iter().any(|instr| matches!(
            instr,
            ir::Instruction::Create2 {
                appends_args: false,
                ..
            }
        )),
        "a bare creation image must not claim appended arguments"
    );
}

#[test]
fn packed_direct_lowering_truncates_when_a_later_argument_cannot_be_typed() {
    // `abi.encodePacked` lowers its arguments directly, then falls back to the
    // runtime handler when one of them has no inferable type. The arguments
    // emitted before the bail-out must be discarded, otherwise the fallback
    // lowers every argument a second time and leaves a duplicated stack item
    // that faults the invocation with "Return value count mismatch".
    let source = r#"
    pragma solidity ^0.8.24;
    contract Child { uint256 public marker; constructor() { marker = 1; } }
    contract Factory {
        function pack() external pure returns (bytes memory) {
            return abi.encodePacked(bytes1(0x00), type(Child).creationCode);
        }
    }
    "#;
    let contracts = analyse_all_sources(source).expect("analysis failed");
    let metadata = contracts
        .into_iter()
        .find(|contract| contract.name == "Factory")
        .expect("Factory contract");
    let module = ir::Module::from_contract(&metadata).expect("IR lowering failed");
    let pack = module
        .functions
        .iter()
        .find(|function| function.name == "pack")
        .expect("pack function");
    let instrs = &pack.basic_blocks[0].instructions;

    let concat = instrs
        .iter()
        .position(|instr| {
            matches!(
                instr,
                ir::Instruction::CallBuiltin {
                    builtin: ir::BuiltinCall::BytesConcat,
                    ..
                } | ir::Instruction::CallBuiltin {
                    builtin: ir::BuiltinCall::AbiEncodePacked,
                    ..
                }
            )
        })
        .expect("a concatenation of the packed arguments");
    let creations = instrs[..concat]
        .iter()
        .filter(|instr| matches!(instr, ir::Instruction::ContractCode { .. }))
        .count();
    assert_eq!(
        creations, 1,
        "the creation image must be lowered exactly once"
    );
    let bytes1_casts = instrs[..concat]
        .iter()
        .filter(|instr| matches!(instr, ir::Instruction::NewBuffer))
        .count();
    assert_eq!(
        bytes1_casts, 1,
        "the bytes1 argument must be lowered exactly once"
    );
}
