use super::*;

impl Module {
    pub fn from_contract_with_warnings(
        metadata: &ContractMetadata,
    ) -> Result<(Self, Vec<crate::solidity::Diagnostic>), Vec<IrDiagnostic>> {
        Self::lower_contract(metadata, false)
    }

    pub(crate) fn lower_contract(
        metadata: &ContractMetadata,
        share_storage: bool,
    ) -> Result<(Self, Vec<crate::solidity::Diagnostic>), Vec<IrDiagnostic>> {
        let mut state_variables: Vec<StateVariable> = metadata
            .state_variables
            .iter()
            .map(StateVariable::from_metadata)
            .collect();

        let state_index_map: HashMap<String, usize> = metadata
            .state_variables
            .iter()
            .enumerate()
            .filter_map(|(index, state)| metadata.state_key(state).map(|name| (name, index)))
            .collect();

        let events: Vec<Event> = metadata.events.iter().map(Event::from_metadata).collect();
        // Keep overloads distinct by their canonical ABI signature.  A bare-name
        // alias is retained only for the unambiguous case (legacy lowering and
        // inherited bodies still commonly refer to events by bare name).
        let event_keys: Vec<String> = metadata
            .events
            .iter()
            .map(|event| {
                format!(
                    "{}({})",
                    event.name,
                    event
                        .parameters
                        .iter()
                        .map(|p| p
                            .neo_type
                            .as_ref()
                            .map(|t| t.canonical_abi_type())
                            .unwrap_or_else(|| crate::utils::canonical_param_type(&p.ty)))
                        .collect::<Vec<_>>()
                        .join(",")
                )
            })
            .collect();
        let mut event_index_map = HashMap::new();
        let mut event_signature_map = HashMap::new();
        for (index, event) in metadata.events.iter().enumerate() {
            let key = event_keys[index].clone();
            event_index_map.insert(key.clone(), index);
            event_signature_map.insert(
                key,
                event
                    .parameters
                    .iter()
                    .map(|p| manifest_type_from_solidity_type(&p.ty))
                    .collect(),
            );
        }
        for name in metadata
            .events
            .iter()
            .map(|e| e.name.clone())
            .collect::<HashSet<_>>()
        {
            let indices: Vec<_> = metadata
                .events
                .iter()
                .enumerate()
                .filter(|(_, e)| e.name == name)
                .map(|(i, _)| i)
                .collect();
            if indices.len() == 1 {
                let i = indices[0];
                event_index_map.insert(name.clone(), i);
                event_signature_map.insert(
                    name,
                    metadata.events[i]
                        .parameters
                        .iter()
                        .map(|p| manifest_type_from_solidity_type(&p.ty))
                        .collect(),
                );
            }
        }

        let enum_name_set: HashSet<String> =
            metadata.enums.iter().map(|e| e.name.clone()).collect();

        let event_params_map: HashMap<String, EventSignature> = metadata
            .events
            .iter()
            .enumerate()
            .map(|(event_index, event)| {
                let canonical = event_canonical_signature(event, &enum_name_set);
                let mut hasher = sha3::Keccak256::new();
                hasher.update(canonical.as_bytes());
                let digest = hasher.finalize();
                let mut topic0 = [0u8; 32];
                topic0.copy_from_slice(&digest);
                let params = event
                    .parameters
                    .iter()
                    .map(|p| {
                        // Derive the per-param canonical type from the RESOLVED
                        // `neo_type`, matching `event_canonical_signature`
                        // (topic0): a contract-typed indexed param is `address`
                        // (a static left-padded slot, NOT keccak-of-encoding), a
                        // struct is a `(field,field)` tuple (hashed per
                        // keccak256(abi.encode(struct))), an enum is `uint8`.
                        // Deriving from the declared string instead made
                        // `is_dynamic`/`canonical_type` disagree with topic0 and
                        // emitted non-conformant topic values.
                        let canonical_type = match &p.neo_type {
                            Some(neo_type) => neo_type.canonical_abi_type(),
                            None => event_canonical_param_type(&p.ty, &enum_name_set),
                        };
                        let is_dynamic = event_canonical_type_is_dynamic(&canonical_type);
                        EventParamInfo {
                            canonical_type,
                            indexed: p.indexed,
                            is_dynamic,
                        }
                    })
                    .collect();
                (
                    event_keys[event_index].clone(),
                    EventSignature {
                        canonical,
                        topic0,
                        params,
                        is_anonymous: event.anonymous,
                    },
                )
            })
            .collect();

        // Declared custom-error signatures are keyed by canonical ABI signature;
        // retain bare-name aliases only when they are not ambiguous.
        let error_signature_map: HashMap<String, ErrorAbiSignature> = metadata
            .errors
            .iter()
            .map(|error| {
                let key = format!(
                    "{}({})",
                    error.name,
                    error
                        .parameters
                        .iter()
                        .map(|p| crate::utils::canonical_param_type(&p.ty))
                        .collect::<Vec<_>>()
                        .join(",")
                );
                (
                    key,
                    ErrorAbiSignature {
                        param_names: error
                            .parameters
                            .iter()
                            .map(|param| param.name.clone())
                            .collect(),
                        param_types: error
                            .parameters
                            .iter()
                            .map(|param| param.ty.clone())
                            .collect(),
                    },
                )
            })
            .collect();

        let enum_variant_map = build_enum_variant_map(&metadata.enums);
        let contract_types: HashSet<String> = metadata.contract_types.iter().cloned().collect();
        let selector_registry = metadata.selector_registry.as_ref();

        let function_names: HashSet<String> = metadata
            .methods
            .iter()
            .map(|method| method.name.clone())
            .collect();

        let void_functions: HashSet<String> = metadata
            .methods
            .iter()
            .filter(|method| method.return_parameters.is_empty())
            .flat_map(|method| [method.name.clone(), method.neo_name.clone()])
            .collect();

        // Multi-value returns are ABI-encoded into ONE ByteString by the
        // callee's epilogue, so a caller must not treat the result as a single
        // value of the first member's type. `function_return_types` can only
        // hold one `ValueType`, and it stores the FIRST member — which made a
        // low-level call's returndata re-encoder try to read an already-encoded
        // 64-byte frame as a `uint256` and fault.
        let multi_return_functions: HashSet<String> = metadata
            .methods
            .iter()
            .filter(|method| method.return_parameters.len() > 1)
            .flat_map(|method| [method.name.clone(), method.neo_name.clone()])
            .collect();

        // Bug-hunt #9 — externally-callable (Public/External) functions keyed by
        // (name, arity). Their body ABI-encodes a single dynamic-array/bytes/
        // string return, so a plain internal call to one must decode the blob.
        let externally_callable_functions: HashSet<(String, usize)> = metadata
            .methods
            .iter()
            .filter(|method| {
                matches!(
                    method.visibility,
                    crate::frontend::VisibilityKind::External
                        | crate::frontend::VisibilityKind::Public
                )
            })
            .map(|method| (method.name.clone(), method.parameters.len()))
            .collect();

        // `(name, arity)` → every overload sharing that key, each carrying its
        // full parameter ValueTypes and the (already type-mangled) neo_name.
        // Solidity allows overloading by parameter TYPE at the same arity
        // (`f(uint256)` / `f(address)`), which the frontend mangles into
        // distinct neo_names; keeping ALL of them lets the call site dispatch
        // by argument type instead of collapsing to the last declaration.
        let mut function_overloads: FunctionOverloadTable = HashMap::new();
        // Map `(name, arity)` → every observed first-parameter type. Solidity
        // allows overloading by parameter types, so two `toInt128(int256)` /
        // `toInt128(uint256)` declarations share the same `(name, arity)`
        // bucket. We need to keep both so that `receiver_matches_function_overload`
        // can match against ANY overload — previously the second insert
        // overwrote the first and call sites like `int256.toInt128()` failed
        // when the surviving entry was the `uint256` overload (Uniswap V4
        // BalanceDelta.sol et al.).
        let mut function_first_param_types: HashMap<(String, usize), Vec<ValueType>> =
            HashMap::new();
        // Task #191 — first return-parameter type per overload. Populated
        // alongside `function_first_param_types` so that call-site type
        // inference (e.g. `c.inc().value`) can resolve the struct field index.
        let mut function_return_types: HashMap<(String, usize), ValueType> = HashMap::new();
        let mut function_return_type_strings: HashMap<(String, usize), String> = HashMap::new();
        let mut function_param_names: HashMap<(String, usize), Vec<String>> = HashMap::new();
        for method in &metadata.methods {
            let key = (method.name.clone(), method.parameters.len());
            {
                let param_types: Vec<ValueType> = method
                    .parameters
                    .iter()
                    .map(ValueType::from_parameter)
                    .collect();
                let bucket = function_overloads.entry(key.clone()).or_default();
                if !bucket.iter().any(|(_, n)| n == &method.neo_name) {
                    bucket.push((param_types, method.neo_name.clone()));
                }
            }
            if let Some(first_param) = method.parameters.first() {
                let ty = ValueType::from_parameter(first_param);
                let bucket = function_first_param_types.entry(key.clone()).or_default();
                if !bucket.iter().any(|existing| existing == &ty) {
                    bucket.push(ty);
                }
            }
            if let Some(first_return) = method.return_parameters.first() {
                function_return_types.insert(key.clone(), ValueType::from_parameter(first_return));
                function_return_type_strings.insert(key.clone(), first_return.ty.clone());
                if method.neo_name != method.name {
                    function_return_types.insert(
                        (method.neo_name.clone(), method.parameters.len()),
                        ValueType::from_parameter(first_return),
                    );
                    function_return_type_strings.insert(
                        (method.neo_name.clone(), method.parameters.len()),
                        first_return.ty.clone(),
                    );
                }
            }
            let param_names: Vec<String> = method
                .parameters
                .iter()
                .map(|p| p.name.clone().unwrap_or_default())
                .collect();
            function_param_names.insert(key, param_names);
        }

        let using_target_types: Vec<Option<String>> = metadata
            .using_directives
            .iter()
            .map(|directive| directive.target_type.clone())
            .collect();

        let mut using_function_list_targets: HashMap<String, Vec<Option<String>>> = HashMap::new();
        let mut using_function_list_scope_targets: Vec<Option<String>> = Vec::new();
        for directive in &metadata.using_directives {
            let Some(function_names) = &directive.function_names else {
                continue;
            };
            if !using_function_list_scope_targets.contains(&directive.target_type) {
                using_function_list_scope_targets.push(directive.target_type.clone());
            }
            for function_name in function_names {
                let targets = using_function_list_targets
                    .entry(function_name.to_ascii_lowercase())
                    .or_default();
                if !targets.contains(&directive.target_type) {
                    targets.push(directive.target_type.clone());
                }
            }
        }

        // User-defined operator bindings (`using {add as +} for T` / `for *`),
        // flattened to (op_symbol, bound_function_name, target_signature).
        // `target_signature` is None for `for *` wildcards. Mirroring the
        // `using_function_list_*` tables above so IR lowering can dispatch
        // `a + b` to `add(a, b)` for the operand's UDT target type.
        let mut using_operator_bindings: Vec<(String, String, Option<String>)> = Vec::new();
        for directive in &metadata.using_directives {
            for (op, func) in &directive.operator_bindings {
                using_operator_bindings.push((
                    op.clone(),
                    func.clone(),
                    directive.target_type.clone(),
                ));
            }
        }

        // Preserve the underlying type across wrap/unwrap and local
        // declarations, including library-qualified value types.
        let value_types: HashMap<_, _> = metadata
            .type_aliases
            .iter()
            .filter_map(|(name, ty)| {
                let underlying =
                    crate::type_system::NeoType::from_solidity(ty, &[], &[], &[]).ok()?;
                Some((name.clone(), ValueType::from_neotype(&underlying)))
            })
            .collect();
        let defined_struct_types = build_defined_struct_types(
            &metadata.structs,
            &metadata.enums,
            &metadata.contract_types,
            &metadata.type_aliases,
        );

        // Storage-soundness — record the compile-time bound `N` for every
        // fixed-size array struct field (`uint256[3] arr;`). The IR-level
        // `ValueType::Array` collapses `T[N]` and `T[]`, but fixed-size
        // fields never maintain a length slot, so the struct-field array
        // bounds guard must use the declared `N` instead of a length load.
        let struct_fixed_array_bounds: HashMap<(String, String), Vec<usize>> = metadata
            .structs
            .iter()
            .flat_map(|struct_meta| {
                struct_meta.fields.iter().filter_map(|field| {
                    parse_fixed_array_dim_string_with_leaf(&field.ty)
                        .map(|(dims, _)| ((struct_meta.name.clone(), field.name.clone()), dims))
                })
            })
            .collect();

        // Enum fields of structs (`struct S { E e; E[] es; }`): `ValueType`
        // maps both enums and `uint8` to the same integer shape, so retain
        // the declared variant count and array nesting depth for the ABI
        // decoder's range check.
        let enum_counts_by_name: HashMap<&str, usize> = metadata
            .enums
            .iter()
            .map(|enum_meta| (enum_meta.name.as_str(), enum_meta.values.len()))
            .collect();
        let struct_enum_fields: HashMap<(String, String), StructEnumField> = metadata
            .structs
            .iter()
            .flat_map(|struct_meta| {
                struct_meta.fields.iter().filter_map(|field| {
                    let compact: String = field
                        .ty
                        .chars()
                        .filter(|c| !c.is_ascii_whitespace())
                        .collect();
                    let array_depth = compact.matches('[').count();
                    let leaf = compact
                        .split('[')
                        .next()
                        .unwrap_or(&compact)
                        .rsplit('.')
                        .next()
                        .unwrap_or("");
                    let variants = *enum_counts_by_name.get(leaf)?;
                    Some((
                        (struct_meta.name.clone(), field.name.clone()),
                        StructEnumField {
                            variants,
                            array_depth,
                        },
                    ))
                })
            })
            .collect();

        // Storage templates are specialized at each call site.
        let library_storage_bodies: HashMap<(String, usize), LibraryStorageBody> = metadata
            .methods
            .iter()
            .filter_map(|method| {
                method.storage_template_index()?;
                let storage_indices = method
                    .parameters
                    .iter()
                    .enumerate()
                    .filter_map(|(i, param)| {
                        (param.storage.as_deref() == Some("storage")).then_some(i)
                    })
                    .collect();
                let slot = if method.is_slot_accessor() {
                    if method.parameters[0].storage.as_deref() == Some("storage") {
                        Some(SlotSource::Existing)
                    } else {
                        Some(SlotSource::Keyed(register_slot_view(
                            method,
                            &mut state_variables,
                        )?))
                    }
                } else if let Some(key_helper) = method.mapping_element_key() {
                    Some(SlotSource::MappingElement(key_helper))
                } else {
                    method
                        .array_view_wrapper()
                        .map(|wrapped| SlotSource::ArrayElement { wrapped })
                };
                let body = method.body.clone()?;
                let param_names: Vec<String> = method
                    .parameters
                    .iter()
                    .map(|p| p.name.clone().unwrap_or_default())
                    .collect();
                let value_param_types: Vec<Option<ValueType>> = method
                    .parameters
                    .iter()
                    .map(|p| p.neo_type.as_ref().map(ValueType::from_neotype))
                    .collect();
                let returns = method
                    .return_parameters
                    .iter()
                    .map(|p| (p.name.clone(), ValueType::from_parameter(p)))
                    .collect();
                Some((
                    (method.neo_name.clone(), method.parameters.len()),
                    LibraryStorageBody {
                        storage_indices,
                        slot,
                        param_names,
                        value_param_types,
                        body,
                        returns,
                    },
                ))
            })
            .collect();

        let state_types: Vec<_> = state_variables
            .iter()
            .map(|state| state.ty.clone())
            .collect();

        // Use the resolved overload name. Two accessors with the same
        // source-level name may point at entirely different mappings.
        let storage_pointer_returning_fns: HashMap<String, StorageProjection> = metadata
            .methods
            .iter()
            .filter_map(|method| {
                let path = method.storage_projection(&metadata.state_variables)?;
                Some((method.neo_name.clone(), path))
            })
            .collect();

        let mut functions = Vec::new();
        let mut yul_helpers = Vec::new();
        let mut constructor_indices = Vec::new();
        let mut deploy_metadata: Option<&FunctionMetadata> = None;
        let mut errors = Vec::new();
        let mut warnings = Vec::new();
        let mut templates = std::collections::HashSet::new();

        let lower = |method: &FunctionMetadata, plan: &mut ForwardingPlan| {
            Function::from_metadata_with_warnings(
                method,
                plan,
                metadata,
                &metadata.state_variables,
                &state_index_map,
                &state_types,
                &defined_struct_types,
                &value_types,
                &struct_fixed_array_bounds,
                &struct_enum_fields,
                &event_index_map,
                &event_signature_map,
                &event_params_map,
                &error_signature_map,
                &enum_variant_map,
                &contract_types,
                selector_registry,
                &function_names,
                &function_overloads,
                &function_first_param_types,
                &function_return_types,
                &function_return_type_strings,
                &metadata.using_for_libraries,
                &using_target_types,
                &using_function_list_targets,
                &using_function_list_scope_targets,
                &function_param_names,
                &void_functions,
                &multi_return_functions,
                &externally_callable_functions,
                &metadata.super_method_map,
                &library_storage_bodies,
                &storage_pointer_returning_fns,
                &using_operator_bindings,
            )
        };
        let mut plan = ForwardingPlan {
            storage_sites: share_storage.then(HashMap::new),
            ..Default::default()
        };
        let mut pending = Vec::new();
        for method in metadata.methods.iter() {
            if method.name == "_deploy" {
                deploy_metadata = Some(method);
                continue;
            }
            // An internal storage parameter denotes a caller's slot, not
            // a by-value VM argument. Specialize the body at each call
            // site once the actual storage root and key path are known.
            if method.is_storage_template() {
                templates.insert(method.neo_name.as_str());
                continue;
            }

            plan.deferred = false;
            let result = lower(method, &mut plan);
            pending.push((method, (!plan.deferred).then_some(result)));
        }
        plan.ready = true;
        for (method, first_pass) in pending {
            // Calldata views can flow through any internal call. Revisit
            // readers once all producers in this contract are known.
            let result = first_pass
                .filter(|_| plan.calldata_views.is_empty())
                .unwrap_or_else(|| lower(method, &mut plan));
            match result {
                Ok((function, mut helpers, mut function_warnings)) => {
                    yul_helpers.append(&mut helpers);
                    if matches!(function.kind, FunctionKind::Constructor) {
                        constructor_indices.push(functions.len());
                    }
                    functions.push(function);
                    warnings.append(&mut function_warnings);
                }
                Err(mut errs) => errors.append(&mut errs),
            }
        }

        if let Some(deploy_metadata) = deploy_metadata {
            let constructors: Vec<&Function> = constructor_indices
                .iter()
                .map(|index| &functions[*index])
                .collect();

            match build_deploy_function_with_warnings(
                deploy_metadata,
                metadata,
                &constructors,
                &metadata.state_variables,
                &state_index_map,
                &state_types,
                &defined_struct_types,
                &value_types,
                &struct_fixed_array_bounds,
                &struct_enum_fields,
                &event_index_map,
                &event_signature_map,
                &event_params_map,
                &error_signature_map,
                &enum_variant_map,
                &contract_types,
                selector_registry,
                &function_names,
                &function_overloads,
                &function_first_param_types,
                &function_return_types,
                &function_return_type_strings,
                &using_target_types,
                &using_function_list_targets,
                &using_function_list_scope_targets,
                &function_param_names,
                &void_functions,
                &multi_return_functions,
                &externally_callable_functions,
                &metadata.super_method_map,
                &library_storage_bodies,
                &storage_pointer_returning_fns,
                &using_operator_bindings,
            ) {
                Ok((function, mut helpers, mut deploy_warnings)) => {
                    yul_helpers.append(&mut helpers);
                    functions.push(function);
                    warnings.append(&mut deploy_warnings);
                }
                Err(mut errs) => errors.append(&mut errs),
            }
        }

        // Keep metadata and constructor indices stable. Helpers participate
        // in reachability analysis but never enter the public manifest.
        functions.extend(yul_helpers);
        if functions
            .iter()
            .flat_map(|f| &f.basic_blocks)
            .flat_map(|b| &b.instructions)
            .any(|op| matches!(op, Instruction::CallFunction {name, ..} if name == STRING_ERROR))
        {
            functions.push(string_error_encoder());
        }

        // Never leave an unresolved template call or function pointer in
        // the emitted module. This also checks constructor/deploy bodies.
        if !templates.is_empty() {
            for (caller, callees) in build_call_graph(&functions) {
                for name in callees {
                    if templates.contains(name.as_str()) {
                        errors.push(IrDiagnostic {
                            function_name: caller.clone(),
                            message: format!("cannot resolve storage receiver for '{name}'"),
                            suggestion: None,
                            code: None,
                        });
                    }
                }
            }
        }
        let hazards = compute_transitive_hazard_map(&functions);
        errors.extend(validate_safe_methods(metadata, &hazards));
        errors.extend(validate_pure_methods(metadata, &hazards));

        if !errors.is_empty() {
            return Err(errors);
        }

        if let Some(sites) = plan.storage_sites {
            super::shared_storage::outline(&mut functions, sites);
        }
        discard_unused_return_data(&mut functions);
        for function in &mut functions {
            super::local_slots::compact(function);
        }

        Ok((
            Module {
                functions,
                state_variables,
                events,
            },
            warnings,
        ))
    }

    /// Convenience wrapper that discards warnings. Used by test code.
    pub fn from_contract(metadata: &ContractMetadata) -> Result<Self, Vec<IrDiagnostic>> {
        Self::from_contract_with_warnings(metadata).map(|(module, _warnings)| module)
    }
}
