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
    let mut children = BTreeMap::new();
    for op in module
        .functions
        .iter()
        .flat_map(|f| &f.basic_blocks)
        .flat_map(|b| &b.instructions)
    {
        match op {
            Instruction::ContractCode { name, .. } => {
                children.entry(name.clone()).or_insert(false);
            }
            Instruction::Create2 { name } => {
                children.insert(name.clone(), true);
            }
            _ => {}
        }
    }
    for (name, deploy) in children {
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
        if deploy
            && child.methods.iter().any(|m| {
                m.name == "_deploy"
                    || (matches!(m.kind, FunctionKind::Constructor) && !m.parameters.is_empty())
            })
        {
            return Err(CompileError::Message(format!("CREATE2 of '{name}' requires a zero-argument constructor and compiler-generated _deploy")));
        }
        let mut path = parents.to_vec();
        path.push(metadata.name.clone());
        let linked = compile_metadata(child.clone(), false, options.clone(), unit, &path, deploy)?;
        let image = build_nef_with_tokens(
            &linked.bytecode,
            COMPILER_ID,
            &format!("creationCode:{name}"),
            &linked.tokens,
        )
        .map_err(CompileError::Message)?;
        let helper = format!("#create2:{name}");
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
                Instruction::Create2 { name: target } if *target == name => {
                    *op = Instruction::CallFunction {
                        name: helper.clone(),
                        arg_count: 2,
                    };
                }
                _ => {}
            }
        }
        if deploy {
            module
                .functions
                .push(deployer(helper, &linked.manifest, &image)?);
            warnings.push(crate::solidity::Diagnostic::warning(format!(
                "CREATE2 deploys '{name}' via Neo ContractManagement with a salted manifest name. Use the returned Neo hash. Constructor faults can abort the transaction."
            )).with_code("W_NEO_CREATE2"));
        }
    }
    Ok(())
}

fn deployer(name: String, manifest: &Value, image: &[u8]) -> Result<ir::Function, CompileError> {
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
    let code = vec![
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
        LoadParameter(0),
        text(&prefix),
        LoadLocal(1),
        native(NativeContract::StdLib, "base64Encode"),
        text(&suffix),
        call(BuiltinCall::BytesConcat, 3),
        executing(),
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
    ];
    Ok(ir::Function {
        name,
        kind: ir::FunctionKind::Regular,
        parameters: vec![bytes.clone(), bytes],
        returns: vec![ValueType::Address],
        basic_blocks: vec![ir::BasicBlock { instructions: code }],
        local_count: 4,
    })
}
