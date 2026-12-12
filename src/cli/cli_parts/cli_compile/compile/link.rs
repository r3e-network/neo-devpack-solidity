//! Resolve child code before optimization so byte literals, deployment
//! helpers and permissions participate in the normal compilation pipeline.
use super::*;
use ir::{BuiltinCall, Instruction, LiteralValue, NativeContract, ValueType};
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
        constructor: Option<usize>,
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
            Instruction::Create2 { name } => {
                children.entry(name.clone()).or_default().yul = true;
            }
            Instruction::Instantiate { name, argc } => {
                let entry = children.entry(name.clone()).or_default();
                if entry.constructor.replace(*argc).is_some_and(|n| n != *argc) {
                    return Err(CompileError::Message(format!(
                        "inconsistent constructor arity for '{name}'"
                    )));
                }
            }
            _ => {}
        }
    }
    for (name, uses) in children {
        let deploy = uses.yul || uses.constructor.is_some();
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
        if deploy {
            if child.methods.iter().any(|m| m.name == "_deploy") {
                return Err(CompileError::Message(format!(
                    "deployment of '{name}' requires a compiler-generated _deploy"
                )));
            }
            let arity = child
                .methods
                .iter()
                .find(|m| matches!(m.kind, FunctionKind::Constructor))
                .map_or(0, |m| m.parameters.len());
            if uses.yul && arity != 0 {
                return Err(CompileError::Message(format!(
                    "CREATE2 of '{name}' requires a zero-argument constructor"
                )));
            }
            if let Some(given) = uses.constructor {
                if given != arity {
                    return Err(CompileError::Message(format!(
                        "constructor of '{name}' expects {arity} arguments, got {given}"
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
        let instantiate = format!("#new:{name}");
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
                Instruction::Create2 { name: target } if *target == name => {
                    *op = Instruction::CallFunction {
                        name: helper.clone(),
                        arg_count: 2,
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
    }
    Ok(())
}

fn deployer(
    name: String,
    manifest: &Value,
    image: &[u8],
    constructor: Option<usize>,
) -> Result<ir::Function, CompileError> {
    use Instruction::{
        BinaryOp, CallBuiltin, Drop, EndTry, JumpIf, Label, LoadLocal, LoadParameter, PushLiteral,
        Return, StoreLocal, Try,
    };
    let text = |s: &str| PushLiteral(LiteralValue::ByteArray(s.as_bytes().to_vec()));
    let call = |builtin, arg_count| CallBuiltin { builtin, arg_count };
    let native = |contract, method: &str| {
        call(
            BuiltinCall::NativeCall {
                contract,
                method: method.into(),
            },
            1,
        )
    };
    let executing = || {
        call(
            BuiltinCall::Syscall("System.Runtime.GetExecutingScriptHash".into()),
            0,
        )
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
            executing(),
            PushLiteral(LiteralValue::ByteArray(digest)),
        ]);
        if argc > 0 {
            code.extend((1..=argc).rev().map(LoadParameter));
            code.extend([
                PushLiteral(LiteralValue::int(argc as i64)),
                Instruction::Pack,
                native(NativeContract::StdLib, "serialize"),
                call(BuiltinCall::BytesConcat, 2),
                call(BuiltinCall::Keccak256, 1),
            ]);
        }
        code.extend([
            LoadParameter(0),
            call(BuiltinCall::BytesConcat, 3),
            call(BuiltinCall::Keccak256, 1),
            StoreLocal(1),
        ]);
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
