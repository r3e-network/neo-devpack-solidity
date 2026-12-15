use super::*;

#[allow(clippy::too_many_arguments)]
pub(crate) fn build_deploy_function_with_warnings(
    metadata: &FunctionMetadata,
    contract: &ContractMetadata,
    constructors: &[&Function],
    state_variables: &[StateVariableMetadata],
    state_index_map: &HashMap<String, usize>,
    state_types: &[ValueType],
    defined_struct_types: &[ValueType],
    value_types: &HashMap<String, ValueType>,
    struct_fixed_array_bounds: &HashMap<(String, String), Vec<usize>>,
    struct_enum_fields: &HashMap<(String, String), StructEnumField>,
    event_index_map: &HashMap<String, usize>,
    event_signature_map: &HashMap<String, Vec<ManifestType>>,
    event_params_map: &HashMap<String, EventSignature>,
    error_signature_map: &HashMap<String, ErrorAbiSignature>,
    enum_variant_map: &HashMap<String, HashMap<String, u64>>,
    contract_types: &HashSet<String>,
    selector_registry: &SelectorRegistry,
    function_names: &HashSet<String>,
    function_overloads: &FunctionOverloadTable,
    function_first_param_types: &HashMap<(String, usize), Vec<ValueType>>,
    function_return_types: &HashMap<(String, usize), ValueType>,
    function_return_type_strings: &HashMap<(String, usize), String>,
    using_target_types: &[Option<String>],
    using_function_list_targets: &HashMap<String, Vec<Option<String>>>,
    using_function_list_scope_targets: &[Option<String>],
    function_param_names: &HashMap<(String, usize), Vec<String>>,
    void_functions: &HashSet<String>,
    multi_return_functions: &HashSet<String>,
    externally_callable_functions: &HashSet<(String, usize)>,
    super_method_map: &HashMap<String, String>,
    library_storage_bodies: &HashMap<(String, usize), LibraryStorageBody>,
    storage_pointer_returning_fns: &HashMap<String, StorageProjection>,
    using_operator_bindings: &[(String, String, Option<String>)],
) -> Result<LoweredFunction, Vec<IrDiagnostic>> {
    let parameters: Vec<ValueType> = metadata
        .parameters
        .iter()
        .map(ValueType::from_parameter)
        .collect();
    let returns: Vec<ValueType> = metadata
        .return_parameters
        .iter()
        .map(ValueType::from_parameter)
        .collect();

    let param_index_map = build_parameter_index_map(metadata);
    let mut ctx = LoweringContext::new(
        &metadata.name,
        &contract.name,
        metadata.selector,
        false,
        // The deploy prologue is invoked via the `_deploy` dispatcher path
        // and does not return tuples, so `is_externally_callable=false` is
        // safe here — the abi-encode tuple-return conversion is inert.
        false,
        param_index_map,
        &parameters,
        state_variables,
        state_index_map,
        state_types,
        defined_struct_types,
        value_types,
        struct_fixed_array_bounds,
        struct_enum_fields,
        event_index_map,
        event_signature_map,
        event_params_map,
        error_signature_map,
        enum_variant_map,
        contract_types,
        selector_registry,
        function_names,
        function_overloads,
        function_first_param_types,
        function_return_types,
        function_return_type_strings,
        using_target_types,
        using_function_list_targets,
        using_function_list_scope_targets,
        function_param_names,
        void_functions,
        multi_return_functions,
        externally_callable_functions,
        super_method_map,
        library_storage_bodies,
        storage_pointer_returning_fns,
        using_operator_bindings,
    );

    ctx.dialect = contract.dialect;
    ctx.yul_namespace = format!("{}:{}", metadata.neo_name, parameters.len());
    // Lower state variable initializers (non-constant) into a deploy-time prologue.
    let mut init_instructions = Vec::new();
    for (index, state) in state_variables.iter().enumerate() {
        if state.is_constant {
            continue;
        }
        if let Some(initializer) = state.initializer.as_ref() {
            // Task #202 — inline array-literal state-var initializers
            // (`uint256[] public nums = [1, 2, 3, 4, 5];`) must populate
            // the storage-array representation: length slot + one
            // mapping-keyed slot per element. The naive `StoreState` path
            // writes the whole NeoVM Array as a single opaque blob to the
            // length slot, so subsequent `nums.length` reads see a
            // corrupted integer (the array object coerced to an int) and
            // `nums[i]` mapping lookups all miss. Re-use the runtime
            // `storage_arr = memory_arr` helper, which is the same
            // machinery used at runtime for assignment to a storage array.
            if matches!(ctx.state_type(index), Some(ValueType::Array(_))) {
                lower_storage_array_assign_from_memory(
                    index,
                    initializer,
                    &mut ctx,
                    &mut init_instructions,
                );
                continue;
            }
            if lower_expression(initializer, &mut ctx, &mut init_instructions) {
                init_instructions.push(Instruction::StoreState(index));
            }
        }
    }

    if !ctx.errors.is_empty() {
        return Err(ctx.errors);
    }

    let mut instructions = Vec::new();
    let mut local_count = ctx.local_count as usize;

    let has_init = !init_instructions.is_empty();
    if constructors.is_empty() && !has_init {
        instructions.push(Instruction::ReturnVoid);
    } else {
        let run_label = ctx.next_label();
        let end_label = ctx.next_label();

        // `_deploy(data, update)` follows Neo N3 convention:
        // - `update == true` means contract update; skip constructors/initializers.
        // - `update == false` means first deployment; run initializers then constructors.
        //
        // Note: in this compiler's IR, `JumpIf` branches when the condition is false.
        // Therefore, we jump into the deploy prologue when `update == false`.
        instructions.push(Instruction::LoadParameter(1));
        instructions.push(Instruction::JumpIf { target: run_label });
        instructions.push(Instruction::Jump { target: end_label });
        instructions.push(Instruction::Label(run_label));

        if has_init {
            instructions.extend(init_instructions);
        }

        // Decode `data` (jsonDeserialize → deserialize → fallback) BEFORE
        // constructor dispatch — but ONLY when the constructor actually
        // needs arguments. For no-arg constructors (or no constructor at
        // all) the `data` parameter is Null, and the decode TRY/ENDTRY
        // sequence would fault on PICKITEM of Null inside the dispatcher.
        let needs_data_local = constructors.iter().any(|c| !c.parameters.is_empty());
        let data_local = local_count;
        if needs_data_local {
            instructions.push(Instruction::LoadParameter(0));
            instructions.push(Instruction::StoreLocal(data_local));

            let json_catch_label = ctx.next_label();
            let deserialize_label = ctx.next_label();
            let deserialize_catch_label = ctx.next_label();
            let decode_done_label = ctx.next_label();
            // A native Neo deployment may already supply an Array. StdLib
            // expects bytes and the native argument cast can fault before
            // TRY can catch a deserialization error.
            instructions.extend([
                Instruction::LoadLocal(data_local),
                Instruction::IsType {
                    target: ConvertTarget::Array,
                },
                Instruction::LogicalNot,
                Instruction::JumpIf {
                    target: decode_done_label,
                },
            ]);
            instructions.push(Instruction::Try {
                catch_target: json_catch_label,
            });
            instructions.push(Instruction::LoadLocal(data_local));
            instructions.push(Instruction::CallBuiltin {
                builtin: BuiltinCall::NativeCall {
                    contract: NativeContract::StdLib,
                    method: "jsonDeserialize".to_string(),
                },
                arg_count: 1,
            });
            instructions.push(Instruction::StoreLocal(data_local));
            instructions.push(Instruction::EndTry {
                target: decode_done_label,
            });
            instructions.push(Instruction::Label(json_catch_label));
            instructions.push(Instruction::Drop(ValueType::Any));
            instructions.push(Instruction::EndTry {
                target: deserialize_label,
            });
            instructions.push(Instruction::Label(deserialize_label));
            instructions.push(Instruction::Try {
                catch_target: deserialize_catch_label,
            });
            instructions.push(Instruction::LoadLocal(data_local));
            instructions.push(Instruction::CallBuiltin {
                builtin: BuiltinCall::NativeCall {
                    contract: NativeContract::StdLib,
                    method: "deserialize".to_string(),
                },
                arg_count: 1,
            });
            instructions.push(Instruction::StoreLocal(data_local));
            instructions.push(Instruction::EndTry {
                target: decode_done_label,
            });
            instructions.push(Instruction::Label(deserialize_catch_label));
            instructions.push(Instruction::Drop(ValueType::Any));
            instructions.push(Instruction::EndTry {
                target: decode_done_label,
            });
            instructions.push(Instruction::Label(decode_done_label));
            local_count += 1;
        }

        // Task #206 — multiple constructors: dispatch on `data[0]` as a
        // `uint256 which` selector. Constructor i (0-indexed) reads its
        // args from `data[1..]` (skipping the selector). The LAST
        // constructor also runs as a default fallback when no selector
        // matched, reading its args from `data[0..]` so a plain `[v]`
        // deploy still initialises it.
        if constructors.len() > 1 {
            for (i, constructor) in constructors.iter().enumerate() {
                let param_count = constructor.parameters.len();
                let is_last = i == constructors.len() - 1;
                let end_dispatch = ctx.next_label();

                // Dispatch guard: check data[0] == i. JumpIf branches when
                // FALSE -> skip to next constructor (or the default path).
                let next_label = ctx.next_label();
                instructions.push(Instruction::LoadLocal(data_local));
                instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                    BigInt::zero(),
                )));
                instructions.push(Instruction::ArrayGet);
                if i == 0 {
                    // Index 0 is the default: also match when data[0] is
                    // not a selector (e.g. a plain [v] deploy). We treat
                    // data[0] == 0 as "constructor 0" AND fall through to
                    // the default path when data[0] != 0. To avoid the
                    // double-run, constructor 0's default path is the only
                    // path that reads args from data[0..].
                    instructions.push(Instruction::Jump { target: next_label });
                } else {
                    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                        BigInt::from(i as u64),
                    )));
                    instructions.push(Instruction::BinaryOp(BinaryOperator::Eq));
                    instructions.push(Instruction::JumpIf { target: next_label });

                    // Matched constructor i: args from data[1..] (skip `which`).
                    if param_count > 0 {
                        for index in 0..param_count {
                            instructions.push(Instruction::LoadLocal(data_local));
                            instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                                BigInt::from((index + 1) as u64),
                            )));
                            instructions.push(Instruction::ArrayGet);
                        }
                    }
                    instructions.push(Instruction::CallFunction {
                        name: constructor.name.clone(),
                        arg_count: param_count,
                    });
                    instructions.push(Instruction::Jump {
                        target: end_dispatch,
                    });
                }
                instructions.push(Instruction::Label(next_label));
                // Default fallback (constructor 0 for i==0, last for is_last):
                // args from data[0..] so a plain `[v]` deploy initialises it.
                if (i == 0 || is_last) && param_count > 0 {
                    for index in 0..param_count {
                        instructions.push(Instruction::LoadLocal(data_local));
                        instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                            BigInt::from(index as u64),
                        )));
                        instructions.push(Instruction::ArrayGet);
                    }
                    instructions.push(Instruction::CallFunction {
                        name: constructor.name.clone(),
                        arg_count: param_count,
                    });
                } else if i == 0 || is_last {
                    instructions.push(Instruction::CallFunction {
                        name: constructor.name.clone(),
                        arg_count: param_count,
                    });
                }
                instructions.push(Instruction::Label(end_dispatch));
            }
        } else {
            // Single constructor: original path (data already decoded above).
            for constructor in constructors {
                let param_count = constructor.parameters.len();
                if param_count > 0 {
                    for index in 0..param_count {
                        instructions.push(Instruction::LoadLocal(data_local));
                        instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                            BigInt::from(index as u64),
                        )));
                        instructions.push(Instruction::ArrayGet);
                    }
                }

                instructions.push(Instruction::CallFunction {
                    name: constructor.name.clone(),
                    arg_count: param_count,
                });
            }
        }

        instructions.push(Instruction::Label(end_label));
        instructions.push(Instruction::ReturnVoid);
    }

    let warnings = std::mem::take(&mut ctx.warnings);
    let helpers = std::mem::take(&mut ctx.yul_helpers);
    drop(ctx);

    Ok((
        Function {
            name: metadata.neo_name.clone(),
            kind: FunctionKind::Regular,
            parameters,
            returns,
            basic_blocks: vec![BasicBlock { instructions }],
            local_count: local_count as u16,
        },
        helpers,
        warnings,
    ))
}
