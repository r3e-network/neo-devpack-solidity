//! Stage 5 — Inheritance flattening, selector registry, and metadata conversion.
//!
//! Builds the shared selector registry from the contract map, flattens
//! inheritance, applies modifiers/base constructors, and converts each
//! selected contract into `ContractMetadata`.

use super::*;

/// Build a lookup map from struct name to its (name, type) field pairs.
///
/// Task #106 — gather struct fields across all contracts so canonical
/// signatures can expand struct params into their `(field1,field2,...)` tuple
/// form per the EVM ABI spec.
pub(crate) fn build_struct_fields_map(
    contract_map: &std::collections::HashMap<String, ContractIR>,
) -> std::collections::HashMap<String, Vec<(String, String)>> {
    let mut struct_fields_map: std::collections::HashMap<String, Vec<(String, String)>> =
        std::collections::HashMap::new();
    for contract in contract_map.values() {
        for struct_def in &contract.structs {
            let entries: Vec<(String, String)> = struct_def
                .fields
                .iter()
                .map(|f| (f.name.clone(), f.ty.clone()))
                .collect();
            struct_fields_map
                .entry(struct_def.name.clone())
                .or_insert(entries);
        }
    }
    struct_fields_map
}

/// Build a shared selector registry so `.selector` expressions can resolve
/// against any contract/interface visible to this compilation unit (including
/// those defined after the primary contract in the same file).
pub(crate) fn build_selector_registry(
    contract_map: &std::collections::HashMap<String, ContractIR>,
    declarations: &std::collections::HashMap<String, ContractIR>,
) -> std::sync::Arc<SelectorRegistry> {
    // Every visible type name (contract/interface/library) — contract-typed
    // params resolve to `address` for ABI canonicalization.
    let registry_contract_types: Vec<String> =
        contract_map.values().map(|c| c.name.clone()).collect();
    let mut type_method_selectors: std::collections::HashMap<
        String,
        std::collections::HashMap<String, Vec<[u8; 4]>>,
    > = std::collections::HashMap::new();
    let mut field_types = std::collections::HashMap::new();
    for def in contract_map.values().flat_map(|c| &c.structs) {
        for field in &def.fields {
            field_types
                .entry((def.name.clone(), field.name.clone()))
                .and_modify(|previous: &mut Option<String>| {
                    if previous.as_ref() != Some(&field.ty) {
                        *previous = None;
                    }
                })
                .or_insert_with(|| Some(field.ty.clone()));
        }
    }
    let mut external_methods = std::collections::HashMap::new();
    let mut interface_ids: std::collections::HashMap<String, [u8; 4]> =
        std::collections::HashMap::new();
    let mut interface_types: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut internal_library_functions = std::collections::HashMap::new();
    let mut library_signatures = std::collections::HashMap::new();
    let mut library_scopes = std::collections::BTreeMap::new();
    let mut library_value_types = std::collections::HashSet::new();
    let mut concrete_bases = std::collections::HashSet::new();
    for contract in contract_map.values() {
        if matches!(contract.kind, ContractKind::Contract) {
            if let Ok(chain) = contract_linearization_base_to_derived(&contract.name, contract_map)
            {
                concrete_bases.extend(chain.into_iter().filter(|name| name != &contract.name));
            }
        }
        if matches!(contract.kind, ContractKind::Library)
            && !is_builtin_library_name(&contract.name)
        {
            if let solang_parser::pt::Loc::File(file, start, end) = contract.loc {
                library_scopes.insert((file, start), (end, contract.name.clone()));
            }
            library_value_types.extend(
                contract
                    .type_aliases
                    .keys()
                    .map(|name| (contract.name.clone(), name.clone())),
            );
            let functions = contract
                .functions
                .iter()
                .filter(|f| {
                    matches!(f.ty, FunctionTy::Function)
                        && matches!(f.visibility, VisibilityKind::Internal)
                        && f.body.is_some()
                })
                .map(|f| {
                    let types = f
                        .parameters
                        .iter()
                        .map(|p| crate::utils::canonical_param_type(&p.ty))
                        .collect::<Vec<_>>();
                    library_signatures
                        .entry((contract.name.clone(), f.name.clone(), types.len()))
                        .and_modify(|sig| *sig = None)
                        .or_insert_with(|| Some(format!("{}({})", f.name, types.join(","))));
                    f.name.clone()
                })
                .collect();
            internal_library_functions.insert(contract.name.clone(), functions);
        }
        if matches!(contract.kind, ContractKind::Interface) {
            interface_types.insert(contract.name.clone());
        }

        // When building selector lookups for `.selector` / call resolution, include
        // inherited interface methods so `IChild.foo.selector` works. EIP-165
        // `type(IChild).interfaceId` is computed separately from the unflattened
        // declaration list below (inherited functions are excluded, like solc).
        let selector_contract = match contract.kind {
            ContractKind::Contract | ContractKind::AbstractContract | ContractKind::Interface => {
                flatten_contract_inheritance(contract.clone(), contract_map)
                    .map(|(ir, _warnings)| ir)
                    .unwrap_or_else(|_| contract.clone())
            }
            ContractKind::Library => contract.clone(),
        };

        let mut per_type: std::collections::HashMap<String, Vec<[u8; 4]>> =
            std::collections::HashMap::new();

        // Resolve each `.selector` parameter through the SAME canonicalization as
        // the manifest selector (`FunctionMetadata.selector`, built via
        // `NeoType::canonical_abi_type` in convert/functions.rs): structs expand to
        // tuples, enums render as `uint8`, integer widths are explicit. The two
        // paths must produce identical selectors — both drive on-chain dispatch and
        // a contract's `this.f.selector` must match what external callers compute.
        let sel_struct_types: Vec<StructTypeMetadata> = selector_contract
            .structs
            .iter()
            .map(|s| StructTypeMetadata {
                name: s.name.clone(),
                fields: s
                    .fields
                    .iter()
                    .map(|f| NeoStructFieldMetadata {
                        name: f.name.clone(),
                        ty: f.ty.clone(),
                    })
                    .collect(),
            })
            .collect();
        let sel_enum_types: Vec<EnumTypeMetadata> = selector_contract
            .enums
            .iter()
            .map(|e| EnumTypeMetadata {
                name: e.name.clone(),
                variants: e.values.len(),
            })
            .collect();

        // Public scalar variables expose zero-argument ABI getters even
        // when the receiver has its own NEF and no merged host method.
        for state in &selector_contract.state_variables {
            if state.visibility.as_deref() != Some("public")
                || state.ty.contains('[')
                || state.ty.starts_with("mapping")
            {
                continue;
            }
            let Some(name) = &state.name else { continue };
            let Ok(output) = NeoType::from_solidity_with_aliases(
                &state.ty,
                &sel_struct_types,
                &sel_enum_types,
                &registry_contract_types,
                &selector_contract.type_aliases,
            ) else {
                continue;
            };
            let selector = compute_function_selector(name, &[]);
            external_methods.insert(
                (contract.name.clone(), selector),
                Some(ExternalMethod {
                    name: name.clone(),
                    inputs: Vec::new(),
                    output: Some(output),
                }),
            );
            per_type.entry(name.clone()).or_default().push(selector);
        }
        for function in &selector_contract.functions {
            if !matches!(function.ty, FunctionTy::Function) {
                continue;
            }

            if !matches!(
                function.visibility,
                VisibilityKind::External | VisibilityKind::Public
            ) {
                continue;
            }

            let param_signatures: Vec<String> = function
                .parameters
                .iter()
                .map(|param| {
                    // Resolve user-defined value-type aliases (`type X is Y`) to
                    // their underlying ABI type, exactly as the authoritative
                    // manifest selector path does (convert/functions.rs). Without
                    // this, a UDVT-typed param canonicalized to the bare alias
                    // name, so `Type.method.selector` / `type(I).interfaceId`
                    // diverged from the manifest (and on-chain) selector.
                    match NeoType::from_solidity_with_aliases(
                        &param.ty,
                        &sel_struct_types,
                        &sel_enum_types,
                        &registry_contract_types,
                        &selector_contract.type_aliases,
                    ) {
                        Ok(neo_type) => neo_type.canonical_abi_type(),
                        // Fall back to the struct-aware string canonicalizer only
                        // when the type cannot be resolved (keeps prior behavior).
                        Err(_) => crate::utils::canonical_param_type_with_structs(
                            &param.ty,
                            &build_struct_fields_map(contract_map),
                        ),
                    }
                })
                .collect();
            let selector = compute_function_selector(&function.name, &param_signatures);
            let output = match function.returns.as_slice() {
                [ret] => NeoType::from_solidity_with_aliases(
                    &ret.ty,
                    &sel_struct_types,
                    &sel_enum_types,
                    &registry_contract_types,
                    &selector_contract.type_aliases,
                )
                .ok(),
                _ => None,
            };
            let method = ExternalMethod {
                name: function.name.clone(),
                inputs: param_signatures,
                output,
            };
            external_methods
                .entry((contract.name.clone(), selector))
                .and_modify(|entry: &mut Option<ExternalMethod>| {
                    if entry.as_ref() != Some(&method) {
                        *entry = None;
                    }
                })
                .or_insert(Some(method));
            per_type
                .entry(function.name.clone())
                .or_default()
                .push(selector);
        }

        // EIP-165: `type(I).interfaceId` is the XOR of the selectors of the
        // functions declared *within I itself*; inherited functions are
        // excluded (solc 0.8.30). `per_type` above intentionally keeps the
        // flattened set for `.selector`/call lookup, so compute the identifier
        // from the unflattened declaration list here.
        if matches!(contract.kind, ContractKind::Interface) {
            let mut own_selectors: std::collections::HashSet<[u8; 4]> =
                std::collections::HashSet::new();
            for function in &contract.functions {
                if !matches!(function.ty, FunctionTy::Function)
                    || !matches!(
                        function.visibility,
                        VisibilityKind::External | VisibilityKind::Public
                    )
                {
                    continue;
                }
                let param_signatures: Vec<String> = function
                    .parameters
                    .iter()
                    .map(|param| {
                        match NeoType::from_solidity_with_aliases(
                            &param.ty,
                            &sel_struct_types,
                            &sel_enum_types,
                            &registry_contract_types,
                            &contract.type_aliases,
                        ) {
                            Ok(neo_type) => neo_type.canonical_abi_type(),
                            Err(_) => crate::utils::canonical_param_type_with_structs(
                                &param.ty,
                                &build_struct_fields_map(contract_map),
                            ),
                        }
                    })
                    .collect();
                own_selectors.insert(compute_function_selector(
                    &function.name,
                    &param_signatures,
                ));
            }
            let mut id = [0u8; 4];
            for selector in own_selectors {
                for (idx, byte) in selector.iter().enumerate() {
                    id[idx] ^= byte;
                }
            }
            interface_ids.insert(contract.name.clone(), id);
        }

        type_method_selectors.insert(contract.name.clone(), per_type);
    }
    let constructor_types = contract_map
        .values()
        .filter_map(|contract| {
            let ctor = contract
                .functions
                .iter()
                .find(|f| matches!(f.ty, FunctionTy::Constructor))?;
            Some((
                contract.name.clone(),
                ctor.parameters.iter().map(|p| p.ty.clone()).collect(),
            ))
        })
        .collect();
    let qualified_enums = declarations
        .values()
        .flat_map(|owner| {
            owner
                .enums
                .iter()
                .map(move |item| ((owner.name.clone(), item.name.clone()), item.values.clone()))
        })
        .collect();
    std::sync::Arc::new(SelectorRegistry {
        qualified_enums,
        constructor_types,
        concrete_bases,
        field_types,
        external_methods,
        internal_library_functions,
        library_scopes,
        library_signatures,
        library_value_types,
        type_method_selectors,
        interface_ids,
        interface_types,
    })
}

/// Flatten inheritance, merge user libraries, apply modifiers/base
/// constructors, and convert each selected contract to `ContractMetadata`.
pub(crate) fn convert_all_contracts(
    selected: Vec<ContractIR>,
    contract_map: &std::collections::HashMap<String, ContractIR>,
    declarations: &std::collections::HashMap<String, ContractIR>,
    contract_types: &[String],
    libraries: &[ContractIR],
) -> Result<Vec<ContractMetadata>, SolidityError> {
    if selected.is_empty() {
        return Ok(Vec::new());
    }

    let selector_registry = build_selector_registry(contract_map, declarations);
    let mut metadatas = Vec::new();
    for contract in selected {
        let (mut flattened, flatten_warnings) =
            flatten_contract_inheritance(contract, contract_map)?;
        // Merge user-defined libraries AFTER inheritance flattening so the
        // flattener doesn't mistake cloned library helpers for inheritance
        // overrides. The final flattened contract still needs the library
        // helpers/types present before `convert_contract` so direct library
        // calls and `using for` member-style calls lower correctly.
        let host_functions = flattened.functions.len();
        let merge_helpers = match flattened.kind {
            ContractKind::Interface => false,
            ContractKind::Library => !is_builtin_library_name(&flattened.name),
            ContractKind::Contract | ContractKind::AbstractContract => true,
        };
        if merge_helpers {
            for lib in libraries {
                if lib.name == flattened.name {
                    continue;
                }
                flattened.functions.extend(lib.functions.clone());
                // The caller uses Lib.T, while methods declared in the
                // library refer to the same value type as T.
                for (name, ty) in &lib.type_aliases {
                    flattened
                        .type_aliases
                        .insert(format!("{}.{name}", lib.name), ty.clone());
                    flattened
                        .type_aliases
                        .entry(name.clone())
                        .or_insert_with(|| ty.clone());
                }
                flattened
                    .state_variables
                    .extend(lib.state_variables.clone());
                // Library-local errors can have names shared by the host
                // and other libraries, with different ABI parameters.
                flattened
                    .errors
                    .extend(lib.errors.iter().cloned().map(|mut error| {
                        error.name = format!("{}.{}", lib.name, error.name);
                        error
                    }));
                flattened.structs.extend(lib.structs.clone());
                flattened.enums.extend(lib.enums.clone());
                // Carry the library's OWN event declarations so an inlined
                // library body's `emit Foo(...)` resolves against the host's
                // event table. Real-world case: Aave v3 `library ReserveLogic`
                // declares `event ReserveDataUpdated` (a copy of `IPool`'s) and
                // emits it unqualified; once the helper is inlined into `Pool`
                // the emit resolves `ReserveDataUpdated` against `Pool`'s events,
                // which previously lacked it -> "emit references event ... which
                // has no resolved declaration" and the whole compile failed.
                // Dedup by name: the host may already declare/inherit the same
                // event. Mirrors the sibling-contract event merge (Task #23).
                for lib_event in &lib.events {
                    if !flattened.events.iter().any(|e| e.name == lib_event.name) {
                        flattened.events.push(lib_event.clone());
                    }
                }
                // Merge the library's own `using` directives into the host.
                // Library function bodies are inlined verbatim above, so any
                // member-style call resolved by a library-scope `using` (e.g.
                // OZ Strings.sol declares `using SafeCast for *;` then calls
                // `someBool.toUint()` inside its own helpers) must continue to
                // resolve after the body lives inside the host contract.
                // Without this, the IR-lowering pass at
                // `src/ir/expressions/calls/member_calls.rs:432` reports
                // "member-style call '...' requires an explicit `using`
                // directive" for the inlined library code.
                for directive in &lib.using_directives {
                    if !flattened.using_directives.iter().any(|existing| {
                        existing.target_type == directive.target_type
                            && existing.function_names == directive.function_names
                            && existing.operator_bindings == directive.operator_bindings
                    }) {
                        flattened.using_directives.push(directive.clone());
                    }
                }
                for lib_name in &lib.using_for_libraries {
                    if !flattened.using_for_libraries.contains(lib_name) {
                        flattened.using_for_libraries.push(lib_name.clone());
                    }
                }
                flattened.has_using_for_star =
                    flattened.has_using_for_star || lib.has_using_for_star;
                flattened.has_using_function_list =
                    flattened.has_using_function_list || lib.has_using_function_list;
            }
        }
        apply_modifiers_and_base_constructors(&mut flattened, contract_map)?;
        library_references::retain_referenced_helpers(&mut flattened, host_functions);
        storage_namespaces::bind_accessors(&mut flattened);
        let mut metadata =
            convert_contract(flattened, &[], contract_types, selector_registry.clone());
        metadata.flatten_warnings = flatten_warnings;
        metadatas.push(metadata);
    }

    Ok(metadatas)
}
