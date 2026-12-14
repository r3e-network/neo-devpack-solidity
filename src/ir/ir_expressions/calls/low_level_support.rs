//! ## Low-Level Call Support Helpers
//!
//! Helpers extracted from low_level.rs to keep the main dispatch module under
//! the 800-line limit. This module covers signature/argument parsing, call data
//! resolution, target resolution (precompile + pseudo-runtime), VM instruction
//! emit helpers, precompile support, and return-data re-encoding.
//!
//! Functions are pub(crate) and re-exported from calls so the main
//! low_level module can access them through a single namespace.

use super::*;

pub(crate) fn resolve_signature_string(expr: &Expression, ctx: &LoweringContext) -> Option<String> {
    match expr {
        Expression::Parenthesis(_, inner) => resolve_signature_string(inner, ctx),
        Expression::StringLiteral(parts) => {
            Some(String::from_utf8_lossy(&string_literal_bytes(parts)).to_string())
        }
        Expression::Variable(identifier) => {
            let state_index = ctx.state_index_for(identifier).copied()?;
            let meta = ctx.state_metadata(state_index)?;
            if !meta.is_constant {
                return None;
            }
            let initializer = meta.initializer.as_ref()?;
            resolve_signature_string(initializer, ctx)
        }
        Expression::FunctionCall(_, func, args) => {
            if args.len() == 1 {
                match func.as_ref() {
                    Expression::Type(_, _) => resolve_signature_string(&args[0], ctx),
                    Expression::Variable(id) if id.name == "bytes" || id.name == "string" => {
                        resolve_signature_string(&args[0], ctx)
                    }
                    _ => None,
                }
            } else {
                None
            }
        }
        _ => None,
    }
}

pub(crate) fn is_single_argument_bytes_or_type_wrapper(
    func: &Expression,
    args: &[Expression],
) -> bool {
    if args.len() != 1 {
        return false;
    }

    match func {
        Expression::Type(_, _) => true,
        Expression::Variable(id) => id.name == "bytes" || id.name == "string",
        _ => false,
    }
}

pub(crate) fn is_empty_low_level_payload(expr: &Expression) -> bool {
    match expr {
        Expression::Parenthesis(_, inner) => is_empty_low_level_payload(inner),
        Expression::FunctionCall(_, func, args)
            if is_single_argument_bytes_or_type_wrapper(func.as_ref(), args.as_slice()) =>
        {
            is_empty_low_level_payload(&args[0])
        }
        Expression::StringLiteral(parts) => string_literal_bytes(parts).is_empty(),
        _ => match literal_from_expression(expr) {
            Some(LiteralValue::ByteArray(bytes)) => bytes.is_empty(),
            Some(LiteralValue::String(bytes)) => bytes.is_empty(),
            _ => false,
        },
    }
}

pub(crate) fn is_contract_type_reference(expr: &Expression, ctx: &LoweringContext) -> bool {
    match expr {
        Expression::Variable(type_id) => ctx.is_contract_type_name(&type_id.name),
        Expression::MemberAccess(_, namespace_expr, type_id) => {
            matches!(
                namespace_expr.as_ref(),
                Expression::Variable(namespace_id)
                    if !ctx.param_index_map.contains_key(&namespace_id.name)
                        && ctx.resolve_local(&namespace_id.name).is_none()
                        && !ctx.state_index_map.contains_key(&namespace_id.name)
                        && !ctx.is_contract_type_name(&namespace_id.name)
            ) && ctx.is_contract_type_name(&type_id.name)
        }
        _ => false,
    }
}

pub(crate) fn resolve_encode_call_method_name(
    expr: &Expression,
    ctx: &LoweringContext,
) -> Option<String> {
    if let Some(name) = resolve_selector_method_name(expr, ctx) {
        if !name.trim().is_empty() {
            return Some(name);
        }
    }

    match expr {
        Expression::Parenthesis(_, inner) => resolve_encode_call_method_name(inner, ctx),
        Expression::FunctionCall(_, func, args)
            if is_single_argument_bytes_or_type_wrapper(func.as_ref(), args.as_slice()) =>
        {
            resolve_encode_call_method_name(&args[0], ctx)
        }
        Expression::MemberAccess(_, inner, member) => {
            if member.name == "selector" {
                if let Expression::MemberAccess(_, type_expr, function_member) = inner.as_ref() {
                    if is_contract_type_reference(type_expr.as_ref(), ctx) {
                        let function_name = function_member.name.trim();
                        if !function_name.is_empty() {
                            return Some(function_name.to_string());
                        }
                    }
                }
                return None;
            }

            let name = member.name.trim();
            if name.is_empty() {
                return None;
            }

            if is_contract_type_reference(inner.as_ref(), ctx) {
                return Some(name.to_string());
            }

            // Compatibility fallback for instance-style references like
            // `token.transfer` in `abi.encodeCall(token.transfer, (...))`.
            if matches!(
                inner.as_ref(),
                Expression::Variable(_)
                    | Expression::MemberAccess(_, _, _)
                    | Expression::FunctionCall(_, _, _)
            ) {
                return Some(name.to_string());
            }

            None
        }
        _ => None,
    }
}

pub(crate) fn extract_encode_call_arguments(expr: &Expression) -> Option<Vec<&Expression>> {
    match expr {
        Expression::Parenthesis(_, inner) => extract_encode_call_arguments(inner),
        Expression::FunctionCall(_, func, args)
            if is_single_argument_bytes_or_type_wrapper(func.as_ref(), args.as_slice()) =>
        {
            extract_encode_call_arguments(&args[0])
        }
        Expression::List(_, params) => {
            let mut arguments = Vec::with_capacity(params.len());
            for (_, param) in params {
                let param = param.as_ref()?;
                arguments.push(&param.ty);
            }
            Some(arguments)
        }
        _ => Some(vec![expr]),
    }
}

// ============================================================================
// Section 2 — Call Data Resolution
// ============================================================================

pub(crate) fn parse_low_level_call_data<'a>(
    expr: &'a Expression,
    ctx: &LoweringContext,
) -> Result<Option<(String, Vec<&'a Expression>)>, String> {
    match expr {
        Expression::Parenthesis(_, inner) => parse_low_level_call_data(inner, ctx),
        Expression::FunctionCall(_, func, args)
            if is_single_argument_bytes_or_type_wrapper(func.as_ref(), args.as_slice()) =>
        {
            parse_low_level_call_data(&args[0], ctx)
        }
        Expression::FunctionCall(_, func, args) => {
            let Expression::MemberAccess(_, inner, member) = func.as_ref() else {
                return Ok(None);
            };

            if !matches!(inner.as_ref(), Expression::Variable(id) if id.name == "abi") {
                return Ok(None);
            }

            match member.name.as_str() {
                "encodeWithSignature" => {
                    let Some((first, rest)) = args.split_first() else {
                        return Err(
                            "abi.encodeWithSignature requires a signature argument".to_string()
                        );
                    };

                    let signature = resolve_signature_string(first, ctx).ok_or_else(|| {
						"abi.encodeWithSignature signature must be a string literal or a constant string"
							.to_string()
					})?;

                    let Some(name) = crate::utils::method_name_from_signature(&signature) else {
                        return Err(
                            "abi.encodeWithSignature signature must include a function name"
                                .to_string(),
                        );
                    };
                    Ok(Some((name, rest.iter().collect())))
                }
                "encodeWithSelector" => {
                    let Some((first, rest)) = args.split_first() else {
                        return Err(
                            "abi.encodeWithSelector requires a selector argument".to_string()
                        );
                    };

                    let Some(name) = resolve_selector_method_name(first, ctx) else {
                        // Compatibility fallback: unresolved runtime selectors cannot be
                        // rewritten into Neo method-name calls. Let the caller emit the
                        // opaque-payload diagnostic.
                        return Ok(None);
                    };
                    if name.trim().is_empty() {
                        return Err(
                            "abi.encodeWithSelector selector resolves to an empty name".to_string()
                        );
                    }
                    Ok(Some((name, rest.iter().collect())))
                }
                "encodeCall" => {
                    if args.len() != 2 {
                        return Err(
                            "abi.encodeCall requires function selector and tuple argument list"
                                .to_string(),
                        );
                    }

                    let method_name =
                        resolve_encode_call_method_name(&args[0], ctx).ok_or_else(|| {
                            "abi.encodeCall has an unsupported function reference".to_string()
                        })?;

                    let call_args = extract_encode_call_arguments(&args[1]).ok_or_else(|| {
                        "abi.encodeCall tuple argument list must contain positional expressions"
                            .to_string()
                    })?;

                    Ok(Some((method_name, call_args)))
                }
                _ => Ok(None),
            }
        }
        _ => Ok(None),
    }
}

pub(crate) fn selector_owner(expr: &Expression, ctx: &LoweringContext) -> Option<String> {
    let Expression::MemberAccess(_, reference, member) = expr else {
        return None;
    };
    if member.name != "selector" {
        return None;
    }
    let Expression::MemberAccess(_, owner, _) = reference.as_ref() else {
        return None;
    };
    // Match selector resolution for typed instance expressions such as
    // token.transfer.selector, preserving the receiver's declared ABI.
    if let Some(name) = ctx.contract_instance(owner) {
        return Some(name.to_owned());
    }
    if !is_contract_type_reference(owner, ctx) {
        return None;
    }
    match owner.as_ref() {
        Expression::Variable(id) | Expression::MemberAccess(_, _, id) => Some(id.name.clone()),
        _ => None,
    }
}

/// An explicit interface reference determines the return ABI, even when
/// a caller has its own unrelated method with the same name and arity.
pub(crate) fn low_level_output(
    payload: &Expression,
    method: &str,
    arity: usize,
    ctx: &LoweringContext,
) -> Option<ValueType> {
    let payload = match payload {
        Expression::Parenthesis(_, inner) => return low_level_output(inner, method, arity, ctx),
        Expression::FunctionCall(_, func, args)
            if is_single_argument_bytes_or_type_wrapper(func, args) =>
        {
            return low_level_output(&args[0], method, arity, ctx)
        }
        Expression::FunctionCall(_, func, args) => {
            let Expression::MemberAccess(_, _, encoder) = func.as_ref() else {
                return None;
            };
            match (encoder.name.as_str(), args.first()) {
                ("encodeCall", Some(reference)) => Some(reference),
                ("encodeWithSelector", Some(Expression::MemberAccess(_, base, id)))
                    if id.name == "selector" =>
                {
                    Some(base.as_ref())
                }
                _ => None,
            }
        }
        _ => None,
    };
    if let Some(Expression::MemberAccess(_, owner, _)) = payload {
        if is_contract_type_reference(owner, ctx) || ctx.contract_instance(owner).is_some() {
            let name = if let Some(instance) = ctx.contract_instance(owner) {
                instance.to_owned()
            } else {
                match owner.as_ref() {
                    Expression::Variable(id) | Expression::MemberAccess(_, _, id) => {
                        id.name.clone()
                    }
                    _ => return None,
                }
            };
            let mut outputs = ctx
                .type_method_selectors(&name, method)?
                .iter()
                .filter_map(|selector| {
                    ctx.selector_registry
                        .external_methods
                        .get(&(name.clone(), *selector))?
                        .as_ref()
                })
                .filter(|decl| decl.inputs.len() == arity);
            let output = outputs.next()?.output.as_ref()?;
            if outputs.all(|decl| decl.output.as_ref() == Some(output)) {
                return Some(ValueType::from_neotype(output));
            }
            return None;
        }
    }
    ctx.get_function_return_type(method, arity).cloned()
}

/// Whether the callee's on-chain result is ALREADY an ABI frame, so a
/// low-level call's returndata must be passed through rather than re-encoded.
///
/// True for a multi-value return (the epilogue encodes every member into one
/// ByteString) and for a single ARRAY return (`manifest/build.rs` declares
/// `returntype: "ByteArray"` for both). `low_level_output` cannot express
/// this: `function_return_types` holds one `ValueType`, and for a multi-return
/// it stores the FIRST member — which made the re-encoder read an already
/// encoded 64-byte frame as a `uint256` and fault.
pub(crate) fn low_level_output_is_encoded(method: &str, ctx: &LoweringContext) -> bool {
    ctx.is_multi_return_function(method)
}

pub(crate) fn resolve_call_data_local(
    expr: &Expression,
    ctx: &LoweringContext,
) -> Option<(usize, String, Option<ValueType>)> {
    match expr {
        Expression::Parenthesis(_, inner) => resolve_call_data_local(inner, ctx),
        Expression::FunctionCall(_, func, args)
            if is_single_argument_bytes_or_type_wrapper(func.as_ref(), args.as_slice()) =>
        {
            resolve_call_data_local(&args[0], ctx)
        }
        Expression::Variable(identifier) => {
            let slot = ctx.resolve_local(&identifier.name)?;
            ctx.call_data_locals.get(&slot).cloned()
        }
        _ => None,
    }
}

// System targets must be known at compile time. Resolve a Solidity
// address literal or a constant initializer, never a runtime variable.
const HISTORY_ADDRESS: &str = "0000f90827f1c53a10cb7a02335b175320002935";

pub(crate) fn history_address_literal(s: &str) -> bool {
    s.trim_start_matches("0x")
        .replace('_', "")
        .trim_start_matches('0')
        .eq_ignore_ascii_case(HISTORY_ADDRESS.trim_start_matches('0'))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SystemTarget {
    Precompile(u16),
    History,
}

fn literal_target(expr: &Expression) -> Option<SystemTarget> {
    let index = match expr {
        Expression::Parenthesis(_, inner) => return literal_target(inner),
        Expression::FunctionCall(_, func, args)
            if matches!(
                func.as_ref(),
                Expression::Type(_, PtType::Address | PtType::AddressPayable)
            ) && args.len() == 1 =>
        {
            return literal_target(&args[0])
        }
        Expression::AddressLiteral(_, value) | Expression::HexNumberLiteral(_, value, None)
            if history_address_literal(value) =>
        {
            return Some(SystemTarget::History)
        }
        Expression::NumberLiteral(_, value, exp, None) if exp.is_empty() => {
            parse_decimal_bigint(value)?.to_u16()?
        }
        _ => {
            let bytes = address_bytes_le_from_expression(expr)?;
            if bytes.len() != 20 || bytes[2..].iter().any(|b| *b != 0) {
                return None;
            }
            u16::from_le_bytes([bytes[0], bytes[1]])
        }
    };
    matches!(index, 1..=9 | 0x100).then_some(SystemTarget::Precompile(index))
}

pub(crate) fn constant_system_target(
    id: &Identifier,
    ctx: &LoweringContext,
) -> Option<SystemTarget> {
    let name = &id.name;
    if ctx.param_index_map.contains_key(name) || ctx.resolve_local(name).is_some() {
        return None;
    }
    let meta = ctx.state_metadata(*ctx.state_index_for(id)?)?;
    if !meta.is_constant {
        return None;
    }
    literal_target(meta.initializer.as_ref()?)
}

pub(crate) fn system_target(expr: &Expression, ctx: &LoweringContext) -> Option<SystemTarget> {
    match expr {
        Expression::Parenthesis(_, inner) => system_target(inner, ctx),
        Expression::Variable(id) => constant_system_target(id, ctx),
        _ => literal_target(expr),
    }
}

pub(crate) fn pseudo_runtime_index_from_target(expr: &Expression) -> Option<u8> {
    let bytes = match expr {
        Expression::Parenthesis(_, inner) => return pseudo_runtime_index_from_target(inner),
        Expression::FunctionCall(_, func, args) if args.len() == 1 => match func.as_ref() {
            Expression::Type(_, PtType::Address) | Expression::Type(_, PtType::AddressPayable) => {
                address_bytes_le_from_expression(&args[0])?
            }
            _ => return None,
        },
        _ => address_bytes_le_from_expression(expr)?,
    };
    if bytes.len() != 20 || bytes.iter().skip(1).any(|b| *b != 0) {
        return None;
    }
    match bytes[0] {
        idx @ (0xfe | 0xff) => Some(idx),
        _ => None,
    }
}

pub(crate) fn runtime_syscall_for_low_level_method(method: &str) -> Option<&'static str> {
    match method {
        "getNetwork" | "getNetworkMagic" => Some("System.Runtime.GetNetwork"),
        "getPlatform" => Some("System.Runtime.Platform"),
        "getEntryScriptHash" => Some("System.Runtime.GetEntryScriptHash"),
        "getExecutingScriptHash" => Some("System.Runtime.GetExecutingScriptHash"),
        "getCallingScriptHash" => Some("System.Runtime.GetCallingScriptHash"),
        "getAddressVersion" => Some("System.Runtime.GetAddressVersion"),
        "gasLeft" => Some("System.Runtime.GasLeft"),
        _ => None,
    }
}

// ============================================================================
// Section 4 — VM Instruction Emit Helpers
// ============================================================================

pub(crate) fn emit_low_level_success_tuple_from_stack(
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) {
    let data_local = ctx.allocate_local("__runtime_call_data".to_string(), None);
    let tuple_local = ctx.allocate_local("__runtime_call_tuple".to_string(), None);
    instructions.push(Instruction::StoreLocal(data_local));
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::from(2u8),
    )));
    instructions.push(Instruction::NewArray {
        element_type: ValueType::Any,
    });
    instructions.push(Instruction::StoreLocal(tuple_local));

    instructions.push(Instruction::LoadLocal(tuple_local));
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::zero(),
    )));
    instructions.push(Instruction::PushLiteral(LiteralValue::Boolean(true)));
    instructions.push(Instruction::ArraySet);

    instructions.push(Instruction::LoadLocal(tuple_local));
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::one(),
    )));
    instructions.push(Instruction::LoadLocal(data_local));
    instructions.push(Instruction::ArraySet);

    instructions.push(Instruction::LoadLocal(tuple_local));
}

pub(crate) fn emit_pseudo_runtime_staticcall(
    index: u8,
    payload: &Expression,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> Option<bool> {
    match index {
        // Compatibility shim used by fuzz/devpack probes:
        // address(0xfe).staticcall(abi.encodePacked(account)) -> Runtime.CheckWitness(account).
        0xfe => {
            if let Ok(Some((method, args))) = parse_low_level_call_data(payload, ctx) {
                if method != "checkWitness" || args.len() != 1 {
                    return None;
                }
                if !lower_expression(args[0], ctx, instructions) {
                    return Some(false);
                }
            } else if !lower_expression(payload, ctx, instructions) {
                return Some(false);
            }
            instructions.push(Instruction::CallBuiltin {
                builtin: BuiltinCall::RuntimeCheckWitness,
                arg_count: 1,
            });
            instructions.push(Instruction::Convert {
                target: ConvertTarget::ByteArray,
            });
            emit_low_level_success_tuple_from_stack(ctx, instructions);
            Some(true)
        }
        // address(0xff).staticcall(abi.encodeWithSignature("getPlatform()")) and friends.
        0xff => {
            let (method, args) = match parse_low_level_call_data(payload, ctx) {
                Ok(Some(parsed)) => parsed,
                Ok(None) => return None,
                Err(message) => {
                    ctx.record_error(message);
                    return Some(false);
                }
            };
            if !args.is_empty() {
                return None;
            }
            let syscall = runtime_syscall_for_low_level_method(&method)?;
            instructions.push(Instruction::CallBuiltin {
                builtin: BuiltinCall::Syscall(syscall.to_string()),
                arg_count: 0,
            });
            instructions.push(Instruction::Convert {
                target: ConvertTarget::ByteArray,
            });
            emit_low_level_success_tuple_from_stack(ctx, instructions);
            Some(true)
        }
        _ => None,
    }
}

// ============================================================================
// Section 5 — Precompile Support
// ============================================================================

pub(crate) fn unsupported_precompile_name(index: u16) -> &'static str {
    match index {
        0x06 => "bn256Add",
        0x07 => "bn256ScalarMul",
        0x08 => "bn256Pairing",
        0x09 => "blake2f",
        _ => "unknown",
    }
}

pub(crate) fn record_unsupported_precompile_error(
    index: u16,
    member_name: &str,
    ctx: &mut LoweringContext,
) {
    let name = unsupported_precompile_name(index);
    ctx.record_error_with_suggestion(
		format!(
			"address(0x{index:02x}).{member_name}(...) targets unsupported EVM precompile {name}; Neo N3 has no equivalent lowering, so compiling it as a generic contract call would be a semantic miscompile",
		),
		"remove this precompile call, guard it behind an EVM-only code path, or add a dedicated Neo implementation whose input/output semantics match the EVM precompile",
	);
}

/// EVM byte precompiles with an unconditional success flag. The caller
/// supplies an owned copy for identity so later writes cannot alias the input.
pub(crate) fn emit_byte_precompile(index: u16, out: &mut Vec<Instruction>) -> Option<()> {
    use Instruction::{CallBuiltin, PushLiteral};
    match index {
        2 | 3 => {
            if index == 3 {
                // RIPEMD-160 itself returns 20 bytes. Address 3 returns one
                // full EVM word, left padded with twelve zero bytes.
                out.extend([
                    PushLiteral(LiteralValue::ByteArray(vec![0; 12])),
                    Instruction::Swap,
                ]);
            }
            out.push(CallBuiltin {
                builtin: BuiltinCall::NativeCall {
                    contract: NativeContract::CryptoLib,
                    method: if index == 2 { "sha256" } else { "ripemd160" }.into(),
                },
                arg_count: 1,
            });
            if index == 3 {
                out.push(CallBuiltin {
                    builtin: BuiltinCall::BytesConcat,
                    arg_count: 2,
                });
            }
        }
        4 => {}
        256 => out.push(Instruction::CallFunction {
            name: P256_VERIFY.into(),
            arg_count: 1,
        }),
        _ => return None,
    }
    Some(())
}

/// Emit an `(ok, data)` tuple for a known precompile. The caller rejects
/// unsupported precompiles before lowering the payload.
pub(crate) fn emit_precompile_staticcall(
    index: u16,
    payload: &Expression,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> Option<bool> {
    if !matches!(index, 1..=5 | 256) {
        return None;
    }
    if !lower_expression(payload, ctx, instructions) {
        return Some(false);
    }
    match index {
        1 => instructions.push(Instruction::CallBuiltin {
            builtin: BuiltinCall::PrecompileEcrecover,
            arg_count: 1,
        }),
        4 => instructions.extend([
            Instruction::Dup,
            Instruction::GetSize,
            Instruction::PushLiteral(LiteralValue::int(0)),
            Instruction::Swap,
            Instruction::Substr,
        ]),
        5 => {
            instructions.push(Instruction::CallFunction {
                name: MODEXP.into(),
                arg_count: 1,
            });
            return Some(true);
        }
        _ => emit_byte_precompile(index, instructions)?,
    }
    instructions.extend([
        Instruction::PushLiteral(LiteralValue::Boolean(true)),
        Instruction::PushLiteral(LiteralValue::int(2)),
        Instruction::Pack,
    ]);
    Some(true)
}

/// Re-encode a low-level call's return value into EVM ABI returndata.
///
/// `ContractCall` always wraps the callee's result with `StdLib.serialize`
/// (see `codegen/bytecode_builtins/builtin_call/contract_calls.rs`), so the
/// stored value must be deserialized first. What comes out is NOT always a
/// raw value:
///
/// * a single ARRAY return (`T[]` / `T[N]`) and any multi-value return are
///   already ABI-encoded into one ByteString by the callee's epilogue (see
///   `manifest/build.rs`, which declares `returntype: "ByteArray"` for exactly
///   those), and
/// * a struct return arrives as a Neo `Array`, while scalars, `bytes` and
///   `string` arrive as raw values.
///
/// Re-encoding an already-encoded shape corrupted it: `address.call` on a
/// callee returning `uint256[]` produced 5184 bytes where solc produces 160.
/// So deserialize always, but only encode the raw-value shapes.
pub(crate) fn emit_reencoded_low_level_return_data(
    data_local: usize,
    return_type: &ValueType,
    already_encoded: bool,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) {
    instructions.push(Instruction::LoadLocal(data_local));
    instructions.push(Instruction::CallBuiltin {
        builtin: BuiltinCall::NativeCall {
            contract: NativeContract::StdLib,
            method: "deserialize".to_string(),
        },
        arg_count: 1,
    });
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::zero(),
    )));
    instructions.push(Instruction::ArrayGet);

    // Already ABI-encoded by the callee — store the deserialized bytes as-is.
    if already_encoded || matches!(return_type, ValueType::Array(_)) {
        instructions.push(Instruction::StoreLocal(data_local));
        return;
    }
    if emit_abi_encode_single_stack_value_for_type(return_type, ctx, instructions).is_some() {
        instructions.push(Instruction::StoreLocal(data_local));
    } else {
        instructions.push(Instruction::Drop(ValueType::Any));
    }
}
