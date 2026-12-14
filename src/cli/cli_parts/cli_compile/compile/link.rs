//! Resolve child code before optimization so byte literals, deployment
//! helpers and permissions participate in the normal compilation pipeline.
use super::*;
use ir::{BuiltinCall, ConvertTarget, Instruction, LiteralValue, NativeContract, ValueType};
use std::collections::BTreeMap;

pub(super) fn resolve(
    module: &mut ir::Module,
    metadata: &ContractMetadata,
    unit: &[ContractMetadata],
    parents: &[String],
    options: &CompileOptions,
    warnings: &mut Vec<crate::solidity::Diagnostic>,
) -> Result<(), CompileError> {
    #[derive(Default)]
    struct Uses {
        yul: bool,
        yul_args: bool,
        constructor: Option<usize>,
        predict: Option<usize>,
    }
    let mut children = BTreeMap::<String, Uses>::new();
    for op in module
        .functions
        .iter()
        .flat_map(|f| &f.basic_blocks)
        .flat_map(|b| &b.instructions)
    {
        match op {
            Instruction::ContractCode { name, .. } => {
                children.entry(name.clone()).or_default();
            }
            Instruction::Create2 { name, appends_args } => {
                let entry = children.entry(name.clone()).or_default();
                if *appends_args {
                    entry.yul_args = true;
                } else {
                    entry.yul = true;
                }
            }
            Instruction::Instantiate { name, argc } => {
                let entry = children.entry(name.clone()).or_default();
                if entry.constructor.replace(*argc).is_some_and(|n| n != *argc) {
                    return Err(CompileError::Message(format!(
                        "inconsistent constructor arity for '{name}'"
                    )));
                }
            }
            Instruction::PredictAddress { name, argc } => {
                let entry = children.entry(name.clone()).or_default();
                if entry.predict.replace(*argc).is_some_and(|n| n != *argc) {
                    return Err(CompileError::Message(format!(
                        "inconsistent constructor arity for '{name}' address prediction"
                    )));
                }
            }
            _ => {}
        }
    }
    for (name, uses) in children {
        let deploy =
            uses.yul || uses.yul_args || uses.constructor.is_some() || uses.predict.is_some();
        if name == metadata.name || parents.contains(&name) {
            return Err(CompileError::Message(format!(
                "circular contract code reference to '{name}'"
            )));
        }
        let mut matching = unit.iter().filter(|m| m.name == name && !m.is_abstract);
        let Some(child) = matching.next() else {
            return Err(CompileError::Message(format!(
                "missing concrete contract code for '{name}'"
            )));
        };
        if matching.next().is_some() {
            return Err(CompileError::Message(format!(
                "ambiguous child contract '{name}'"
            )));
        }
        let mut ctor_types = Vec::new();
        if deploy {
            if child.methods.iter().any(|m| m.name == "_deploy") {
                return Err(CompileError::Message(format!(
                    "deployment of '{name}' requires a compiler-generated _deploy"
                )));
            }
            let ctor = child
                .methods
                .iter()
                .find(|m| matches!(m.kind, FunctionKind::Constructor));
            let arity = ctor.map_or(0, |m| m.parameters.len());
            if uses.yul && arity != 0 {
                return Err(CompileError::Message(format!(
                    "CREATE2 of '{name}' requires a zero-argument constructor"
                )));
            }
            if uses.yul_args {
                if arity == 0 {
                    return Err(CompileError::Message(format!(
                        "CREATE2 appends constructor arguments to '{name}', but its constructor takes none"
                    )));
                }
                for param in ctor.into_iter().flat_map(|m| &m.parameters) {
                    let ty = param
                        .neo_type
                        .as_ref()
                        .map(ValueType::from_neotype)
                        .unwrap_or(ValueType::Any);
                    if !is_create2_argument_type(&ty) {
                        return Err(CompileError::Message(format!(
                            "CREATE2 constructor argument `{}` of '{name}' has type `{ty:?}`, which is not a static ABI word (uintN/intN/bool/address/bytesN)",
                            param.name.as_deref().unwrap_or("?")
                        )));
                    }
                    ctor_types.push(ty);
                }
            }
            if let Some(given) = uses.constructor {
                if given != arity {
                    return Err(CompileError::Message(format!(
                        "constructor of '{name}' expects {arity} arguments, got {given}"
                    )));
                }
            }
            if let Some(given) = uses.predict {
                if given != arity {
                    return Err(CompileError::Message(format!(
                        "address prediction for '{name}' passes {given} constructor argument(s), but its constructor expects {arity}"
                    )));
                }
            }
        }
        let mut path = parents.to_vec();
        path.push(metadata.name.clone());
        let linked = stacker::maybe_grow(128 * 1024, 2 * 1024 * 1024, || {
            compile_metadata(child.clone(), false, options.clone(), unit, &path, deploy)
        })?;
        let image = build_nef_with_tokens(
            &linked.bytecode,
            COMPILER_ID,
            &format!("creationCode:{name}"),
            &linked.tokens,
        )
        .map_err(CompileError::Message)?;
        let helper = format!("#create2:{name}");
        let helper_args = format!("#create2args:{name}");
        let instantiate = format!("#new:{name}");
        let predict = format!("#predict:{name}");
        for op in module
            .functions
            .iter_mut()
            .flat_map(|f| &mut f.basic_blocks)
            .flat_map(|b| &mut b.instructions)
        {
            match op {
                Instruction::ContractCode {
                    name: target,
                    runtime,
                } if *target == name => {
                    let bytes = if *runtime { &linked.bytecode } else { &image };
                    *op = Instruction::PushLiteral(LiteralValue::ByteArray(bytes.clone()));
                }
                Instruction::Instantiate { name: target, argc } if *target == name => {
                    *op = Instruction::CallFunction {
                        name: instantiate.clone(),
                        arg_count: *argc + 1,
                    };
                }
                Instruction::Create2 {
                    name: target,
                    appends_args,
                } if *target == name => {
                    *op = Instruction::CallFunction {
                        name: if *appends_args {
                            helper_args.clone()
                        } else {
                            helper.clone()
                        },
                        arg_count: 2,
                    };
                }
                Instruction::PredictAddress { name: target, argc } if *target == name => {
                    *op = Instruction::CallFunction {
                        name: predict.clone(),
                        arg_count: *argc + 2,
                    };
                }
                _ => {}
            }
        }
        if let Some(argc) = uses.constructor {
            module
                .functions
                .push(deployer(instantiate, &linked.manifest, &image, Some(argc))?);
            warnings.push(crate::solidity::Diagnostic::warning(format!(
                "new {name} deploys through Neo ContractManagement. Use the returned Neo hash. The deployment consumes GAS and constructor faults can abort the transaction."
            )).with_code("W_NEO_NEW"));
        }
        if uses.yul {
            module
                .functions
                .push(deployer(helper, &linked.manifest, &image, None)?);
            warnings.push(crate::solidity::Diagnostic::warning(format!(
                "CREATE2 deploys '{name}' via Neo ContractManagement with a salted manifest name. Use the returned Neo hash. Constructor faults can abort the transaction."
            )).with_code("W_NEO_CREATE2"));
        }
        if uses.yul_args {
            module.functions.push(create2_args_deployer(
                helper_args,
                &linked.manifest,
                &image,
                &ctor_types,
            )?);
            warnings.push(crate::solidity::Diagnostic::warning(format!(
                "CREATE2 deploys '{name}' with the constructor arguments appended to the creation image. The linked deployer verifies the image prefix and decodes the trailing ABI words; a malformed buffer returns the zero address."
            )).with_code("W_NEO_CREATE2"));
        }
        if let Some(argc) = uses.predict {
            module
                .functions
                .push(predictor(predict, &linked.manifest, &image, argc)?);
        }
    }
    Ok(())
}

fn text(value: &str) -> Instruction {
    Instruction::PushLiteral(LiteralValue::ByteArray(value.as_bytes().to_vec()))
}

fn call(builtin: BuiltinCall, arg_count: usize) -> Instruction {
    Instruction::CallBuiltin { builtin, arg_count }
}

fn native(contract: NativeContract, method: &str) -> Instruction {
    call(
        BuiltinCall::NativeCall {
            contract,
            method: method.into(),
        },
        1,
    )
}

fn executing() -> Instruction {
    call(
        BuiltinCall::Syscall("System.Runtime.GetExecutingScriptHash".into()),
        0,
    )
}

/// Where a generated helper reads the constructor arguments from. Both
/// deployers and the predictor must build the identical `serialize(pack(args))`
/// payload, so the source is the only thing that differs between them.
#[derive(Clone, Copy)]
enum ArgSource {
    Params(usize),
    Locals(usize),
}

impl ArgSource {
    fn load(self, offset: usize) -> Instruction {
        match self {
            ArgSource::Params(first) => Instruction::LoadParameter(first + offset),
            ArgSource::Locals(first) => Instruction::LoadLocal(first + offset),
        }
    }
}

/// `serialize(pack(args))` — the constructor payload the `new` deployer folds
/// into the child identity. The last argument is pushed first so `Pack` builds
/// the same array the deployer passes to the child.
fn serialized_args(argc: usize, source: ArgSource) -> Vec<Instruction> {
    let mut code: Vec<Instruction> = (0..argc).rev().map(|i| source.load(i)).collect();
    code.extend([
        Instruction::PushLiteral(LiteralValue::int(argc as i64)),
        Instruction::Pack,
        native(NativeContract::StdLib, "serialize"),
    ]);
    code
}

/// `keccak(deployer ‖ payload ‖ salt)` — the identity both the `new` and the
/// Yul CREATE2 deployers salt the child manifest name with.
///
/// `payload` is the bare image digest for a zero-argument constructor and
/// `keccak(imageDigest ‖ serialize(pack(args)))` otherwise. Sharing this
/// emitter keeps the predictor byte-identical to the deployer it mirrors.
fn salted_identity(
    deployer: Instruction,
    digest: &[u8],
    argc: usize,
    source: ArgSource,
    salt: Instruction,
) -> Vec<Instruction> {
    let mut code = vec![
        deployer,
        Instruction::PushLiteral(LiteralValue::ByteArray(digest.to_vec())),
    ];
    if argc > 0 {
        code.extend(serialized_args(argc, source));
        code.extend([
            call(BuiltinCall::BytesConcat, 2),
            call(BuiltinCall::Keccak256, 1),
        ]);
    }
    code.extend([
        salt,
        call(BuiltinCall::BytesConcat, 3),
        call(BuiltinCall::Keccak256, 1),
    ]);
    code
}

/// Read the NEF checksum back from a complete image. `build_nef_with_tokens`
/// appends it as the trailing little-endian `u32`, which is exactly the value
/// `ContractManagement.Deploy` hashes into the contract address.
fn nef_checksum(image: &[u8]) -> Result<u32, CompileError> {
    let tail = image
        .len()
        .checked_sub(4)
        .and_then(|start| image.get(start..))
        .ok_or_else(|| CompileError::Message("child NEF image is too short".into()))?;
    Ok(u32::from_le_bytes([tail[0], tail[1], tail[2], tail[3]]))
}

/// The pure sibling of [`deployer`]: the address `ContractManagement.Deploy`
/// will assign to the child, computed without deploying anything.
///
/// Parameters are the deploying transaction's `sender`, the salted identity
/// word and the constructor arguments. Neo hashes the *transaction sender*
/// into the contract address, so the prediction is only valid for a
/// deployment signed by that account. The deployer salt (`new C{salt: s}` /
/// Yul `create2`) must be passed unchanged, otherwise the prediction names a
/// different identity.
fn predictor(
    name: String,
    manifest: &Value,
    image: &[u8],
    argc: usize,
) -> Result<ir::Function, CompileError> {
    use Instruction::{LoadLocal, LoadParameter, PushLiteral, Return, StoreLocal};
    let child_name = manifest["name"]
        .as_str()
        .ok_or_else(|| CompileError::Message("child manifest has no name".into()))?;
    let digest = Keccak256::digest(image).to_vec();
    let checksum = nef_checksum(image)?;
    // StdLib.base64Encode pads to a multiple of four, so 32 identity bytes
    // always encode to 44 characters and the manifest name length is fixed.
    let name_len = child_name.len() + 1 + 44;
    let (head, tail) = crate::neo::contract_hash_script_parts(checksum, name_len);
    let mut code = salted_identity(
        executing(),
        &digest,
        argc,
        ArgSource::Params(2),
        LoadParameter(1),
    );
    code.extend([
        StoreLocal(1),
        text(&format!("{child_name}-")),
        LoadLocal(1),
        native(NativeContract::StdLib, "base64Encode"),
        call(BuiltinCall::BytesConcat, 2),
        StoreLocal(2),
        PushLiteral(LiteralValue::ByteArray(head)),
        LoadParameter(0),
        PushLiteral(LiteralValue::ByteArray(tail)),
        LoadLocal(2),
        call(BuiltinCall::BytesConcat, 4),
        native(NativeContract::CryptoLib, "sha256"),
        native(NativeContract::CryptoLib, "ripemd160"),
        Return,
    ]);
    Ok(ir::Function {
        name,
        kind: ir::FunctionKind::Regular,
        parameters: vec![ValueType::Any; argc + 2],
        returns: vec![ValueType::Address],
        basic_blocks: vec![ir::BasicBlock { instructions: code }],
        local_count: 4,
    })
}

fn deployer(
    name: String,
    manifest: &Value,
    image: &[u8],
    constructor: Option<usize>,
) -> Result<ir::Function, CompileError> {
    use Instruction::{
        BinaryOp, Drop, EndTry, JumpIf, Label, LoadLocal, LoadParameter, PushLiteral, Return,
        StoreLocal, Try,
    };
    let child_name = manifest["name"]
        .as_str()
        .ok_or_else(|| CompileError::Message("child manifest has no name".into()))?;
    // Serialize the name separately to avoid string replacements in arbitrary
    // user metadata. The suffix is base64 and needs no JSON escaping.
    let mut rest = manifest.clone();
    rest.as_object_mut()
        .ok_or_else(|| CompileError::Message("invalid child manifest".into()))?
        .remove("name");
    let mut quoted =
        serde_json::to_string(child_name).map_err(|e| CompileError::Message(e.to_string()))?;
    quoted.pop(); // Replace just the closing quote, preserving escaped quotes.
    let prefix = format!("{{\"name\":{quoted}-");
    let suffix = format!("\",{}", &rest.to_string()[1..]);
    let digest = Keccak256::digest(image).to_vec();
    let bytes = ValueType::ByteArray { fixed_len: None };
    // Storage keys include a distinct prefix and the full identity hash.
    // Mark before calling the constructor, including on nested deployment.
    let mut code = Vec::new();
    let mut parameters = vec![bytes.clone(), bytes];
    if let Some(argc) = constructor {
        parameters = vec![ValueType::Any; argc + 1];
        // Salted creation identifies the complete initialization payload.
        // For empty constructors share the exact Yul CREATE2 identity.
        code.extend([
            LoadParameter(0),
            PushLiteral(LiteralValue::Null),
            BinaryOp(ir::BinaryOperator::Eq),
            JumpIf { target: 4 },
            // A factory-wide nonce, persisted before the child runs, also
            // distinguishes two identical creations in one transaction.
            text("new:nonce"),
            call(BuiltinCall::StorageGet, 1),
            StoreLocal(0),
            LoadLocal(0),
            PushLiteral(LiteralValue::Null),
            BinaryOp(ir::BinaryOperator::Eq),
            JumpIf { target: 5 },
            PushLiteral(LiteralValue::int(0)),
            StoreLocal(0),
            Label(5),
            LoadLocal(0),
            Instruction::Convert {
                target: ir::ConvertTarget::Integer,
            },
            PushLiteral(LiteralValue::int(1)),
            BinaryOp(ir::BinaryOperator::Add),
            StoreLocal(0),
            text("new:nonce"),
            LoadLocal(0),
            call(BuiltinCall::StoragePut, 2),
            Drop(ValueType::Any),
            text("new:"),
            executing(),
            LoadLocal(0),
            call(BuiltinCall::BytesConcat, 3),
            call(BuiltinCall::Keccak256, 1),
            StoreLocal(1),
            Instruction::Jump { target: 6 },
            Label(4),
        ]);
        // Salted creation identifies the complete initialization payload.
        // For empty constructors share the exact Yul CREATE2 identity.
        code.extend(salted_identity(
            executing(),
            &digest,
            argc,
            ArgSource::Params(1),
            LoadParameter(0),
        ));
        code.push(StoreLocal(1));
    } else {
        code.extend([
            LoadParameter(0),
            call(BuiltinCall::Keccak256, 1),
            StoreLocal(0),
            LoadLocal(0),
            PushLiteral(LiteralValue::ByteArray(digest)),
            BinaryOp(ir::BinaryOperator::Eq),
            JumpIf { target: 1 },
            executing(),
            LoadLocal(0),
            LoadParameter(1),
            call(BuiltinCall::BytesConcat, 3),
            call(BuiltinCall::Keccak256, 1),
            StoreLocal(1),
        ]);
    }
    code.extend([
        text("create2:"),
        LoadLocal(1),
        call(BuiltinCall::BytesConcat, 2),
        StoreLocal(2),
        LoadLocal(2),
        call(BuiltinCall::StorageGet, 1),
        PushLiteral(LiteralValue::Null),
        BinaryOp(ir::BinaryOperator::Eq),
        JumpIf { target: 1 },
        LoadLocal(2),
        PushLiteral(LiteralValue::int(1)),
        call(BuiltinCall::StoragePut, 2),
        Drop(ValueType::Any),
    ]);
    if constructor.is_some() {
        code.extend([
            Label(6),
            PushLiteral(LiteralValue::ByteArray(image.to_vec())),
        ]);
    } else {
        code.extend([Try { catch_target: 2 }, LoadParameter(0)]);
    }
    code.extend([
        text(&prefix),
        LoadLocal(1),
        native(NativeContract::StdLib, "base64Encode"),
        text(&suffix),
        call(BuiltinCall::BytesConcat, 3),
        executing(),
    ]);
    let argc = constructor.unwrap_or_default();
    code.extend((1..=argc).rev().map(LoadParameter));
    code.extend([
        PushLiteral(LiteralValue::int((argc + 1) as i64)),
        Instruction::Pack,
        call(BuiltinCall::DeployContract, 3),
    ]);
    if constructor.is_some() {
        code.extend([
            Return,
            Label(1),
            PushLiteral(LiteralValue::Null),
            Instruction::Throw,
        ]);
    } else {
        code.extend([
            StoreLocal(3),
            EndTry { target: 3 },
            Label(2),
            Drop(ValueType::Any),
            LoadLocal(2),
            call(BuiltinCall::StorageDelete, 1),
            Drop(ValueType::Any),
            EndTry { target: 1 },
            Label(1),
            PushLiteral(LiteralValue::Address(vec![0; 20])),
            Return,
            Label(3),
            LoadLocal(3),
            Return,
        ]);
    }
    Ok(ir::Function {
        name,
        kind: ir::FunctionKind::Regular,
        parameters,
        returns: vec![ValueType::Address],
        basic_blocks: vec![ir::BasicBlock { instructions: code }],
        local_count: 4,
    })
}

/// The only constructor argument shapes the appended-payload deployer can
/// decode: one EVM word each, with no head/tail indirection.
fn is_create2_argument_type(ty: &ValueType) -> bool {
    matches!(
        ty,
        ValueType::Integer { .. }
            | ValueType::Boolean
            | ValueType::Address
            | ValueType::ByteArray { fixed_len: Some(_) }
    )
}

/// Copy the byte string on top of the stack into a fresh Buffer and reverse it
/// in place, leaving the reversed Buffer on the stack. Mirrors
/// `materialize_byte_array_buffer(..., reverse = true)`, which allocates its
/// scratch locals through a `LoweringContext` this link stage does not have.
fn reverse_into_buffer(scratch: [usize; 3], code: &mut Vec<Instruction>) {
    let [src, dst, size] = scratch;
    code.extend([
        Instruction::StoreLocal(src),
        Instruction::LoadLocal(src),
        Instruction::GetSize,
        Instruction::StoreLocal(size),
        Instruction::LoadLocal(size),
        Instruction::NewBuffer,
        Instruction::StoreLocal(dst),
        Instruction::LoadLocal(dst),
        Instruction::PushLiteral(LiteralValue::int(0)),
        Instruction::LoadLocal(src),
        Instruction::PushLiteral(LiteralValue::int(0)),
        Instruction::LoadLocal(size),
        Instruction::MemCpy,
        Instruction::LoadLocal(dst),
        Instruction::LoadLocal(dst),
        Instruction::ReverseItems,
    ]);
}

/// Decode `types.len()` consecutive EVM words starting at byte 0 of
/// `tail_local` into locals `first..first + types.len()`.
///
/// Mirrors `emit_abi_decode_static_slot` so a value decoded here is the same
/// stack item `abi.decode` would produce, which is what keeps the identity
/// payload — and therefore the predicted address — identical to the `new`
/// deployer's.
fn decode_static_args(
    tail_local: usize,
    first: usize,
    types: &[ValueType],
    scratch: [usize; 3],
    code: &mut Vec<Instruction>,
) {
    use Instruction::{Convert, LoadLocal, PushLiteral, StoreLocal, Substr};
    for (index, ty) in types.iter().enumerate() {
        let dest = first + index;
        let offset = index * 32;
        match ty {
            ValueType::Integer { .. } | ValueType::Boolean => {
                code.extend([
                    LoadLocal(tail_local),
                    PushLiteral(LiteralValue::int(offset as i64)),
                    PushLiteral(LiteralValue::int(32)),
                    Substr,
                    Convert {
                        target: ConvertTarget::ByteArray,
                    },
                ]);
                reverse_into_buffer(scratch, code);
                code.push(Convert {
                    target: ConvertTarget::Integer,
                });
                if matches!(ty, ValueType::Boolean) {
                    code.push(Convert {
                        target: ConvertTarget::Boolean,
                    });
                }
                code.push(StoreLocal(dest));
            }
            // EVM pads an address to the right of a 32-byte word, and the Neo
            // address is the reversed 20 bytes.
            ValueType::Address => {
                code.extend([
                    LoadLocal(tail_local),
                    PushLiteral(LiteralValue::int((offset + 12) as i64)),
                    PushLiteral(LiteralValue::int(20)),
                    Substr,
                    Convert {
                        target: ConvertTarget::ByteArray,
                    },
                ]);
                reverse_into_buffer(scratch, code);
                code.extend([
                    Convert {
                        target: ConvertTarget::ByteArray,
                    },
                    StoreLocal(dest),
                ]);
            }
            ValueType::ByteArray {
                fixed_len: Some(len),
            } => {
                code.extend([
                    LoadLocal(tail_local),
                    PushLiteral(LiteralValue::int(offset as i64)),
                    PushLiteral(LiteralValue::int((*len).min(32) as i64)),
                    Substr,
                    Convert {
                        target: ConvertTarget::ByteArray,
                    },
                    StoreLocal(dest),
                ]);
            }
            _ => unreachable!("validated by is_create2_argument_type"),
        }
    }
}

/// The Yul CREATE2 deployer for a creation image with the ABI-encoded
/// constructor arguments appended to it.
///
/// The buffer must be exactly the linked image followed by one 32-byte word
/// per constructor argument; anything else returns the zero address the way an
/// EVM `create2` does when the init code fails. The decoded arguments feed the
/// same identity the `new` deployer builds, so `Neo.predictChildAddress`
/// predicts this deployment too.
fn create2_args_deployer(
    name: String,
    manifest: &Value,
    image: &[u8],
    types: &[ValueType],
) -> Result<ir::Function, CompileError> {
    use Instruction::{
        BinaryOp, Convert, Drop, EndTry, GetSize, JumpIf, Label, LoadLocal, LoadParameter,
        PushLiteral, Return, StoreLocal, Substr, Try,
    };
    let child_name = manifest["name"]
        .as_str()
        .ok_or_else(|| CompileError::Message("child manifest has no name".into()))?;
    let mut rest = manifest.clone();
    rest.as_object_mut()
        .ok_or_else(|| CompileError::Message("invalid child manifest".into()))?
        .remove("name");
    let mut quoted =
        serde_json::to_string(child_name).map_err(|e| CompileError::Message(e.to_string()))?;
    quoted.pop();
    let prefix = format!("{{\"name\":{quoted}-");
    let suffix = format!("\",{}", &rest.to_string()[1..]);
    let digest = Keccak256::digest(image).to_vec();

    let argc = types.len();
    let arg_first = 4;
    let tail_local = arg_first + argc;
    let scratch = [tail_local + 1, tail_local + 2, tail_local + 3];
    let bytes = ValueType::ByteArray { fixed_len: None };

    let mut code = Vec::new();
    // Fail closed unless the buffer is exactly the linked image plus the
    // argument words. Both checks run before anything is written.
    code.extend([
        LoadParameter(0),
        GetSize,
        PushLiteral(LiteralValue::int((image.len() + argc * 32) as i64)),
        BinaryOp(ir::BinaryOperator::Eq),
        JumpIf { target: 1 },
        LoadParameter(0),
        PushLiteral(LiteralValue::int(0)),
        PushLiteral(LiteralValue::int(image.len() as i64)),
        Substr,
        Convert {
            target: ConvertTarget::ByteArray,
        },
        call(BuiltinCall::Keccak256, 1),
        PushLiteral(LiteralValue::ByteArray(digest.clone())),
        BinaryOp(ir::BinaryOperator::Eq),
        JumpIf { target: 1 },
        LoadParameter(0),
        PushLiteral(LiteralValue::int(image.len() as i64)),
        PushLiteral(LiteralValue::int((argc * 32) as i64)),
        Substr,
        Convert {
            target: ConvertTarget::ByteArray,
        },
        StoreLocal(tail_local),
    ]);
    decode_static_args(tail_local, arg_first, types, scratch, &mut code);
    code.extend(salted_identity(
        executing(),
        &digest,
        argc,
        ArgSource::Locals(arg_first),
        LoadParameter(1),
    ));
    code.push(StoreLocal(1));
    code.extend([
        text("create2:"),
        LoadLocal(1),
        call(BuiltinCall::BytesConcat, 2),
        StoreLocal(2),
        LoadLocal(2),
        call(BuiltinCall::StorageGet, 1),
        PushLiteral(LiteralValue::Null),
        BinaryOp(ir::BinaryOperator::Eq),
        JumpIf { target: 1 },
        LoadLocal(2),
        PushLiteral(LiteralValue::int(1)),
        call(BuiltinCall::StoragePut, 2),
        Drop(ValueType::Any),
        Try { catch_target: 2 },
        PushLiteral(LiteralValue::ByteArray(image.to_vec())),
        text(&prefix),
        LoadLocal(1),
        native(NativeContract::StdLib, "base64Encode"),
        text(&suffix),
        call(BuiltinCall::BytesConcat, 3),
        executing(),
    ]);
    code.extend((0..argc).rev().map(|i| LoadLocal(arg_first + i)));
    code.extend([
        PushLiteral(LiteralValue::int((argc + 1) as i64)),
        Instruction::Pack,
        call(BuiltinCall::DeployContract, 3),
        StoreLocal(3),
        EndTry { target: 3 },
        Label(2),
        Drop(ValueType::Any),
        LoadLocal(2),
        call(BuiltinCall::StorageDelete, 1),
        Drop(ValueType::Any),
        EndTry { target: 1 },
        Label(1),
        PushLiteral(LiteralValue::Address(vec![0; 20])),
        Return,
        Label(3),
        LoadLocal(3),
        Return,
    ]);
    Ok(ir::Function {
        name,
        kind: ir::FunctionKind::Regular,
        parameters: vec![bytes.clone(), bytes],
        returns: vec![ValueType::Address],
        basic_blocks: vec![ir::BasicBlock { instructions: code }],
        local_count: (tail_local + 4) as u16,
    })
}
