use super::*;

pub(crate) fn try_lower_address_balance(
    inner: &Expression,
    member: &Identifier,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> Option<bool> {
    if member.name != "balance" {
        return None;
    }

    if matches!(
        infer_type_from_expression(inner, ctx),
        Some(ValueType::Address)
    ) {
        if !lower_expression(inner, ctx, instructions) {
            return Some(false);
        }
        instructions.push(Instruction::CallBuiltin {
            builtin: BuiltinCall::NativeCall {
                contract: NativeContract::Gas,
                method: "balanceOf".to_string(),
            },
            arg_count: 1,
        });
        return Some(true);
    }

    None
}

pub(crate) fn try_lower_length_property(
    inner: &Expression,
    member: &Identifier,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> Option<bool> {
    if member.name != "length" {
        return None;
    }

    // Fixed-size arrays reached through a local, state variable, struct field
    // or fixed-array element have a compile-time `.length`. Resolving it from
    // the declaration (rather than loading a length slot that only dynamic
    // arrays maintain) covers struct-element arrays (`S[2] arr.length`),
    // mapping-to-struct fixed fields (`ms[k].b.length`) and nested fixed
    // dimensions. Dynamic arrays return `None` and keep the slot-read path.
    if let Some(dims) = expression_fixed_array_dims(inner, ctx) {
        if let Some(outer) = dims.first() {
            instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                BigInt::from(*outer as u64),
            )));
            return Some(true);
        }
    }

    // Keep the length consistent with the actual bytes returned by address.code.
    if let Expression::MemberAccess(_, code_inner, code_member) = inner {
        if code_member.name == "code"
            && matches!(
                infer_type_from_expression(code_inner.as_ref(), ctx),
                Some(ValueType::Address)
            )
        {
            if !lower_expression(code_inner.as_ref(), ctx, instructions) {
                return Some(false);
            }

            emit_external_code(ctx, instructions);
            instructions.push(Instruction::GetSize);
            return Some(true);
        }
    }

    if let Expression::Variable(base) = inner {
        if let Some(state_index) = ctx.state_index_for(base) {
            if matches!(ctx.state_type(*state_index), Some(ValueType::Array(_))) {
                // FIXED-SIZE storage array `T[N]` (feature audit): the IR
                // collapses `T[N]` and `T[]` into one Array ValueType, and the
                // base slot is only maintained for DYNAMIC arrays (push/pop/
                // assign write it). A fixed array never writes the slot, so
                // `LoadState` read 0 — silently no-op'ing
                // `for (i = 0; i < a.length; ...)` loops and always-reverting
                // `require(a.length == N)`. The declared bound is a compile-
                // time constant: recover it from the state variable's declared
                // type string (`uint256[3]` → outer dim 3) and push it.
                if let Some(meta) = ctx.state_metadata(*state_index) {
                    if let Some((dims, _leaf)) =
                        parse_fixed_array_dim_string_with_leaf(&meta.ty)
                    {
                        if let Some(outer) = dims.first() {
                            instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                                BigInt::from(*outer as u64),
                            )));
                            return Some(true);
                        }
                    }
                }
                // Dynamic storage array: length is stored at the base slot.
                instructions.push(Instruction::LoadState(*state_index));
                return Some(true);
            }
        }
    }

    // Task #161 — `.length` on a storage-indirected dynamic array (e.g.
    // `records[msg.sender].length` where `records` is
    // `mapping(address => uint[])`, or `m[k].arr.length` for a struct-array
    // field) must read the length from the same storage slot that the
    // matching `push` / `pop` paths read and write. That slot is derived
    // via `resolve_storage_reference` + `emit_storage_load`, which handles:
    //   - mapping-keyed arrays (`m[k].length` → LoadMappingElement at the
    //     base slot computed from `records.state_index + hash(k)`), and
    //   - struct-field arrays (`m[k].field.length`, nested struct paths).
    //
    // Without this branch we fall through to the generic `GetSize` path
    // below, which emits a bare SIZE opcode against a storage-reference
    // abstraction the runtime doesn't understand — surfacing as the
    // "Execution failed: SIZE: unsupported type" exception the harness
    // catches in batch68_rr4.
    if let Some(reference) = resolve_storage_reference(inner, ctx) {
        if matches!(reference.value_type, ValueType::Array(_)) {
            // A fixed-size array value (`m[k]` for `mapping(K => T[N])`, or a
            // direct `T[N]` state variable) stores no runtime length, so
            // reading its base slot yielded 0. Answer with the declared bound
            // instead; dynamic arrays keep loading their length slot below.
            if let Some(bound) = storage_reference_fixed_array_outer_bound(&reference, ctx) {
                instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                    BigInt::from(bound as u64),
                )));
                return Some(true);
            }
            if !emit_storage_load(&reference, ctx, instructions) {
                return Some(false);
            }
            return Some(true);
        }
    }

    if lower_expression(inner, ctx, instructions) {
        calldata_size(inner, ctx, instructions);
        return Some(true);
    }

    Some(false)
}

pub(crate) fn try_lower_current_key(
    inner: &Expression,
    member: &Identifier,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> Option<bool> {
    if member.name != "currentKey" {
        return None;
    }

    // Neo storage iterators yield [key, value] pairs. Devpacks sometimes model this as
    // a struct field; extract key via `System.Iterator.Value` + PICKITEM(0).
    if !lower_expression(inner, ctx, instructions) {
        return Some(false);
    }
    instructions.push(Instruction::CallBuiltin {
        builtin: BuiltinCall::Syscall("System.Iterator.Value".to_string()),
        arg_count: 1,
    });
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::zero(),
    )));
    instructions.push(Instruction::ArrayGet);
    Some(true)
}

pub(crate) fn try_lower_current_value(
    inner: &Expression,
    member: &Identifier,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> Option<bool> {
    if member.name != "currentValue" {
        return None;
    }

    // Neo storage iterators yield [key, value] pairs. Devpacks sometimes model this as
    // a struct field; extract value via `System.Iterator.Value` + PICKITEM(1).
    if !lower_expression(inner, ctx, instructions) {
        return Some(false);
    }
    instructions.push(Instruction::CallBuiltin {
        builtin: BuiltinCall::Syscall("System.Iterator.Value".to_string()),
        arg_count: 1,
    });
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::one(),
    )));
    instructions.push(Instruction::ArrayGet);
    Some(true)
}

pub(crate) fn try_lower_code_property(
    inner: &Expression,
    member: &Identifier,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> Option<bool> {
    if member.name == "codehash" {
        if matches!(
            infer_type_from_expression(inner, ctx),
            Some(ValueType::Address)
        ) {
            // Neo N3 auto-compat: address.codehash → the address itself (script hash)
            // On Neo, a contract's "code hash" IS its script hash (UInt160), which is
            // the same as the address. For non-contract addresses, return bytes32(0).
            ctx.record_warning_with_suggestion(
                "address.codehash auto-mapped to the contract script hash on Neo N3. For contract addresses this returns the address itself; for non-contract addresses it returns bytes32(0).",
                "Prefer explicit ContractManagement.isContract checks when you need Neo-native contract detection semantics.",
            );
            if !lower_expression(inner, ctx, instructions) {
                return Some(false);
            }
            // Duplicate the address for the isContract check
            instructions.push(Instruction::Dup);
            instructions.push(Instruction::CallBuiltin {
                builtin: BuiltinCall::NativeCall {
                    contract: NativeContract::ContractManagement,
                    method: "isContract".to_string(),
                },
                arg_count: 1,
            });
            let not_contract_label = ctx.next_label();
            let end_label = ctx.next_label();
            instructions.push(Instruction::JumpIf {
                target: not_contract_label,
            });
            // Is a contract: address IS the script hash — leave it on stack
            instructions.push(Instruction::Jump { target: end_label });
            instructions.push(Instruction::Label(not_contract_label));
            // Not a contract: drop address, push zero bytes
            instructions.push(Instruction::Drop(ValueType::Any));
            instructions.push(Instruction::PushLiteral(LiteralValue::ByteArray(vec![
                0u8;
                32
            ])));
            instructions.push(Instruction::Label(end_label));
            return Some(true);
        }
        return None;
    }

    if member.name != "code" {
        return None;
    }

    if lower_expression(inner, ctx, instructions) {
        ctx.record_warning_with_suggestion(
            "address.code auto-mapped to the Neo contract script bytes via ContractManagement.getContract(). This differs from EVM runtime bytecode semantics and returns empty bytes for non-contract addresses.",
            "Use ContractManagement.isContract(address) or address.code.length when you only need existence checks.",
        );
        emit_external_code(ctx, instructions);
        return Some(true);
    }

    Some(false)
}

/// Address on the stack -> serialized Neo code image, or empty for an EOA.
/// Neo has already registered the contract when _deploy runs. Hide only
/// this contract during its own initialization, including calls via aliases.
pub(crate) fn emit_external_code(ctx: &mut LoweringContext, out: &mut Vec<Instruction>) {
    let lookup = ctx.next_label();
    let done = ctx.next_label();
    out.extend([
        Instruction::LoadDeploymentFlag,
        Instruction::JumpIf { target: lookup },
        Instruction::Dup,
        Instruction::CallBuiltin {
            builtin: BuiltinCall::Syscall("System.Runtime.GetExecutingScriptHash".into()),
            arg_count: 0,
        },
        Instruction::BinaryOp(BinaryOperator::Eq),
        Instruction::JumpIf { target: lookup },
        Instruction::Drop(ValueType::Address),
        Instruction::PushLiteral(LiteralValue::ByteArray(Vec::new())),
        Instruction::Jump { target: done },
        Instruction::Label(lookup),
        Instruction::CallBuiltin {
            builtin: BuiltinCall::GetContractScript,
            arg_count: 1,
        },
        Instruction::Label(done),
    ]);
}

/// Declared outer bound of a fixed-size storage array reference, if known.
///
/// Walks the state variable's declared type string through the mapping layers
/// named by `reference.key_expressions` (simple mapping-value arrays like
/// `mapping(K => T[N])` have one key per mapping layer and no field path) and
/// returns the outermost fixed dimension. `None` for dynamic arrays and for
/// paths whose type string cannot be peeled (struct field paths), which keep
/// their existing length-slot behavior.
fn storage_reference_fixed_array_outer_bound(
    reference: &StorageReference,
    ctx: &LoweringContext,
) -> Option<usize> {
    if !reference.field_path.is_empty()
        || !reference.trailing_key_expressions.is_empty()
        || matches!(reference.value_type, ValueType::Mapping { .. })
    {
        return None;
    }
    let mut ty = ctx
        .state_metadata(reference.state_index)?
        .ty
        .trim()
        .to_string();
    for _ in 0..reference.key_expressions.len() {
        ty = mapping_value_type_str(&ty)?;
    }
    let (dims, _leaf) = parse_fixed_array_dim_string_with_leaf(&ty)?;
    dims.first().copied()
}

/// Declared fixed-array dimensions (outermost first) of the value denoted by
/// `expr`, for `.length` resolution. Handles locals/params, direct fixed-array
/// state variables, struct fields (`s.b`, `ms[k].b`) and fixed-array elements
/// (`a[0]`); returns `None` for dynamic arrays, mappings and anything whose
/// shape is not statically known.
fn expression_fixed_array_dims(
    expr: &Expression,
    ctx: &LoweringContext,
) -> Option<Vec<usize>> {
    match expr {
        Expression::Parenthesis(_, inner) => expression_fixed_array_dims(inner, ctx),
        Expression::Variable(identifier) => {
            if let Some(dims) = ctx.fixed_array_dims_for_name(&identifier.name) {
                return Some(dims.to_vec());
            }
            let state_index = *ctx.state_index_map.get(&identifier.name)?;
            let ty = ctx.state_metadata(state_index)?.ty.clone();
            let (dims, _leaf) = parse_fixed_array_dim_string_with_leaf(&ty)?;
            Some(dims)
        }
        Expression::MemberAccess(_, inner, member) => {
            let ValueType::Struct { name, .. } = infer_type_from_expression(inner, ctx)? else {
                return None;
            };
            ctx.struct_field_fixed_dims(&name, &member.name)
        }
        Expression::ArraySubscript(_, inner, Some(_)) => {
            let dims = expression_fixed_array_dims(inner, ctx)?;
            if dims.len() > 1 {
                Some(dims[1..].to_vec())
            } else {
                None
            }
        }
        _ => None,
    }
}
