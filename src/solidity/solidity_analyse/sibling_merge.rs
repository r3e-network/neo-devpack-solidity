//! Stage 3 — Sibling contract merge.
//!
//! Contracts participating in a deployment use separate programs. Other
//! references via casts, typed parameters or low-level calls can still
//! use the simulator's zero-address self-dispatch table.

use super::*;

/// Merge sibling primary contracts into each referencing primary contract.
///
/// Mutates `primary` in place. Returns `Ok(())` on success or a Solidity
/// analysis error when merged state variables have conflicting types.
pub(crate) fn perform_sibling_merge(
    primary: &mut [ContractIR],
    pre_merge_contract_map: &std::collections::HashMap<String, ContractIR>,
) -> Result<(), SolidityError> {
    // A contract created with new has its own NEF, manifest and storage.
    // Other sibling references still participate in simulator self-dispatch.
    let sibling_fn_map: std::collections::HashMap<String, Vec<FunctionIR>> = primary
        .iter()
        .map(|c| {
            (
                c.name.clone(),
                c.functions
                    .iter()
                    .filter(|f| {
                        // Task #126 — include Fallback (and Receive) alongside
                        // ordinary external/public named functions so that a
                        // primary contract whose only entrypoint is
                        // `fallback()` still contributes its dispatcher to
                        // the caller's merged function table when the caller
                        // invokes a method the callee doesn't declare.
                        //
                        // Without this, `try Target(t).nonExistentMethod()`
                        // (where TargetImpl only defines `fallback()`)
                        // would never be able to route through the zero-
                        // placeholder self-offsets path: the fallback entry
                        // simply wouldn't be in the merge set, and the
                        // runtime's unknown-method path would silently
                        // return Null rather than propagating the fallback's
                        // revert back to the caller's catch clause.
                        let is_named_external = matches!(f.ty, FunctionTy::Function)
                            && matches!(
                                f.visibility,
                                VisibilityKind::External | VisibilityKind::Public
                            )
                            && f.body.is_some();
                        let is_fallback_like =
                            matches!(f.ty, FunctionTy::Fallback | FunctionTy::Receive);
                        // Task #18/#20 — a merged PUBLIC body may CALL_L into
                        // its own contract's CONCRETE internal/private helper
                        // (e.g. `H.pub()` calls `H.helper()` which does
                        // `c += 10`, or `Base.f()` dispatches to an internal
                        // implementation). Those helpers are not entrypoints,
                        // so they were dropped from the merge and lowered to
                        // a PUSH0 placeholder — the SSTORE never ran and the
                        // callee's writes vanished. Merge body-bearing
                        // internals too so the CALL_L target is real. They
                        // still never reach the manifest ABI (export gates on
                        // Public|External) nor `self_method_offsets`; they are
                        // reachable only via the merged public method's
                        // internal CALL_L, matching EVM semantics. Abstract
                        // (bodyless) internals stay excluded (body.is_some()).
                        let is_concrete_internal = matches!(f.ty, FunctionTy::Function)
                            && f.body.is_some()
                            && matches!(
                                f.visibility,
                                VisibilityKind::Internal | VisibilityKind::Private
                            );
                        is_named_external || is_fallback_like || is_concrete_internal
                    })
                    .cloned()
                    .collect::<Vec<_>>(),
            )
        })
        .collect();
    // Companion map: every sibling's modifier definitions — INCLUDING
    // modifiers reachable through the sibling's inheritance chain. When
    // sibling functions are merged into a host below, any modifier they
    // apply (`function upgrade(...) public payable virtual onlyOwner`)
    // must still resolve in the host. The host's local `modifier_defs`
    // only sees ITS OWN modifier declarations — so without a parallel
    // merge pass, merged `upgrade`'s `onlyOwner` lookup fails with
    // "unresolved modifier 'onlyOwner' with 0 argument(s)". Repro: OZ
    // TransparentUpgradeableProxy / ProxyAdmin import cycle, where
    // ProxyAdmin's `onlyOwner` lives in its base contract Ownable.
    //
    // Because the sibling's own inheritance flattening hasn't happened
    // yet at this point in the pipeline, we walk each sibling's
    // linearized base chain ourselves and union their modifier
    // definitions per sibling, keyed by (name, arity), preferring
    // bodied modifiers over abstract declarations.
    let sibling_modifier_map: std::collections::HashMap<String, Vec<FunctionIR>> = primary
        .iter()
        .map(|c| {
            let mut seen: std::collections::HashMap<(String, usize), FunctionIR> =
                std::collections::HashMap::new();
            let mut visit = |contract: &ContractIR| {
                for f in &contract.functions {
                    if !matches!(f.ty, FunctionTy::Modifier) {
                        continue;
                    }
                    let key = (f.name.clone(), f.parameters.len());
                    match seen.get(&key) {
                        Some(existing) if existing.body.is_some() => {}
                        _ => {
                            seen.insert(key, f.clone());
                        }
                    }
                }
            };
            visit(c);
            // Try to walk the linearization. If it fails (shouldn't —
            // we already ran it during pre-merge analysis to detect
            // cycles), fall back to direct base inspection.
            if let Ok(chain) =
                contract_linearization_base_to_derived(&c.name, pre_merge_contract_map)
            {
                for ancestor_name in &chain {
                    if ancestor_name == &c.name {
                        continue;
                    }
                    if let Some(ancestor) = pre_merge_contract_map.get(ancestor_name) {
                        visit(ancestor);
                    }
                }
            }
            (c.name.clone(), seen.into_values().collect::<Vec<_>>())
        })
        .collect();
    // Task #197 — parallel state-variable map. When a sibling's external
    // function body references state variables (e.g. Mock.balanceOf
    // reading `_bal[a]`), merging only the FunctionIR leaves the
    // identifier unresolved in the caller's `state_index_map`, so the
    // variable lowering falls through to the `Integer(0)` placeholder
    // path (src/ir/expressions/variable.rs) and downstream opcodes like
    // SIZE/PICKITEM fault on the wrong StackItem type. The storage key
    // is derived from the state variable's name (see
    // `value_types.rs::compute_state_slot`), so merging Mock's `_bal`
    // into Client lets Client's compiled balanceOf read the same
    // storage slot Mock.mint wrote to.
    let mut sibling_state_map = std::collections::HashMap::<String, Vec<StateVariableIR>>::new();
    // Task #23 — parallel event-declaration map. When a sibling's external
    // body is merged into a host (above), any `emit Foo(...)` in that body
    // resolves `Foo` against the HOST contract's event table during IR
    // lowering (`event_evm_signature`). If the host never declared `Foo`,
    // the emit fails the "no resolved declaration" guard and the whole
    // compile errors — even though the sibling that owns `doSimple`
    // declares `Foo` perfectly well. Mirror the sibling function/state/
    // modifier merges by also carrying each sibling's event declarations so
    // the merged bodies can resolve their own events against the host.
    //
    // The event set must include events the sibling INHERITS, not just its
    // directly-declared ones: e.g. `contract A is IERC20 { function approve()
    // { emit Approval(); } }` where `Approval` lives in `IERC20`. When a host
    // casts to `A` and A's `approve` is merged in, carrying only `A.events`
    // would drop the inherited `Approval` and the merged emit would fail "no
    // resolved declaration". We must walk the FULL base closure — including
    // INTERFACE bases, which `contract_linearization_base_to_derived`
    // deliberately omits (interfaces don't affect storage/ctor order) but
    // which are the usual home of event declarations (IERC20, IPool). BFS
    // every transitive base regardless of kind.
    let sibling_event_map: std::collections::HashMap<String, Vec<EventIR>> = primary
        .iter()
        .map(|c| {
            let mut seen: std::collections::HashMap<String, EventIR> =
                std::collections::HashMap::new();
            let mut visited: std::collections::HashSet<String> = std::collections::HashSet::new();
            let mut queue: Vec<String> = vec![c.name.clone()];
            while let Some(name) = queue.pop() {
                if !visited.insert(name.clone()) {
                    continue;
                }
                if let Some(contract) = pre_merge_contract_map.get(&name) {
                    for e in &contract.events {
                        seen.entry(e.name.clone()).or_insert_with(|| e.clone());
                    }
                    for base in &contract.bases {
                        if let Some(base_name) = base_last_name(base) {
                            queue.push(base_name);
                        }
                    }
                }
            }
            (c.name.clone(), seen.into_values().collect::<Vec<_>>())
        })
        .collect();
    // Abstract types can supply selectors and be inherited, but cannot be
    // instantiated as a sibling. Copying their callbacks into a caller
    // exposes unrelated methods and can introduce unbound virtual calls.
    let primary_names: std::collections::HashSet<String> = primary
        .iter()
        .filter(|c| matches!(c.kind, ContractKind::Contract))
        .map(|c| c.name.clone())
        .collect();

    // Task #126 — a primary contract's `fallback()` acts as a universal
    // catch-all dispatcher: every unknown method name falls through to
    // it. For interface-cast routing `Target(t).someMethod()` where
    // `TargetImpl` has only `fallback()` (no named external methods),
    // we must still treat `TargetImpl` as a valid implementor of the
    // `Target` interface so the sibling-merge pass pulls its fallback
    // body into the caller's function table. This mirrors Solidity's
    // own runtime semantics: the ABI dispatcher routes unknown
    // selectors to `fallback()` when present.
    let primary_has_fallback: std::collections::HashSet<String> = primary
        .iter()
        .filter(|c| {
            c.functions
                .iter()
                .any(|f| matches!(f.ty, FunctionTy::Fallback))
        })
        .map(|c| c.name.clone())
        .collect();

    // Task #115 — collect interface kind names and their external method
    // sets. An expression like `I(t).getR()` in contract `C` (where `I`
    // is an interface declared in the same source unit) is a
    // cross-contract call routed through an `address`-typed receiver.
    // At runtime the 20-byte zero placeholder triggers self-offsets
    // dispatch (see `handle_contract_call` / Task #83 branch), so the
    // callee method must live in the caller's merged function table.
    // We match the interface to any sibling primary whose public/external
    // method set is a superset of the interface's method names, and
    // include those siblings in the sibling merge below.
    //
    // This mirrors the `B(addr)` / `B public b;` patterns
    // already handled — without this hook, interface-typed dispatch
    // silently returns `Null` (the `invoke_native_contract` fallback for
    // unknown-hash calls), which then blows up inside `r.a` /
    // `r.b` member accesses downstream.
    let interface_methods: std::collections::HashMap<String, std::collections::HashSet<String>> =
        pre_merge_contract_map
            .values()
            .filter(|c| matches!(c.kind, ContractKind::Interface))
            .map(|c| (c.name.clone(), public_external_method_names(c)))
            .collect();

    // Reverse map: interface name → list of primary contracts whose
    // method set covers the interface's method set. We pre-compute this
    // once so we don't re-walk the primary function tables per function
    // body.
    let primary_method_names: std::collections::HashMap<String, std::collections::HashSet<String>> =
        primary
            .iter()
            .filter(|c| primary_names.contains(&c.name))
            .map(|c| (c.name.clone(), public_external_method_names(c)))
            .collect();

    let interface_impls: std::collections::HashMap<String, Vec<String>> = interface_methods
        .iter()
        .map(|(iface_name, iface_method_set)| {
            let mut impls: Vec<String> = primary_method_names
                .iter()
                .filter_map(|(prim_name, prim_set)| {
                    // Task #126 — a primary with a `fallback()` catches
                    // any interface method that isn't explicitly declared,
                    // so it's always a valid implementor for sibling-
                    // merge purposes (at runtime the call routes through
                    // the merged `fallback` entry, which may itself
                    // revert — that revert is what we propagate to the
                    // caller's try/catch).
                    // A marker interface has no dispatchable methods. Its
                    // empty set would otherwise match every contract.
                    if (!iface_method_set.is_empty() && iface_method_set.is_subset(prim_set))
                        || primary_has_fallback.contains(prim_name)
                    {
                        Some(prim_name.clone())
                    } else {
                        None
                    }
                })
                .collect();
            // Deterministic order → reproducible bytecode offsets.
            impls.sort();
            (iface_name.clone(), impls)
        })
        .collect();

    let interface_names: std::collections::HashSet<String> =
        interface_methods.keys().cloned().collect();

    // Compute references on the original AST once. A child can call back
    // through an interface implemented by its creator. Copying that creator
    // into the child would introduce a fictitious recursive code reference.
    let mut direct = std::collections::HashMap::new();
    let mut linked = std::collections::HashSet::new();
    for contract in primary.iter() {
        let (references, created) = collect_direct_sibling_contract_refs(
            contract,
            &primary_names,
            &interface_names,
            &interface_impls,
            &primary_method_names,
        );
        if !created.is_empty() {
            linked.insert(contract.name.clone());
            linked.extend(created);
        }
        direct.insert(contract.name.clone(), references);
    }

    for contract in primary.iter_mut() {
        if linked.contains(&contract.name) {
            continue;
        }
        let mut referenced = std::collections::HashSet::new();
        let mut queue = vec![contract.name.clone()];
        while let Some(sibling) = queue.pop() {
            let Some(edges) = direct.get(&sibling) else {
                continue;
            };
            for name in edges {
                if name != &contract.name
                    && !linked.contains(name)
                    && referenced.insert(name.clone())
                {
                    queue.push(name.clone());
                }
            }
        }
        // The inheritance pass already includes these bodies and knows
        // which private fields to rename. Copying them here as siblings
        // would collapse distinct slots before that pass runs.
        for ancestor in
            contract_linearization_base_to_derived(&contract.name, pre_merge_contract_map)?
        {
            referenced.remove(&ancestor);
        }
        if referenced.is_empty() {
            continue;
        }
        let mut existing_sigs: std::collections::HashSet<(String, usize)> = contract
            .functions
            .iter()
            .map(|f| (f.name.clone(), f.parameters.len()))
            .collect();
        // Deterministic order → reproducible bytecode offsets.
        let mut sibling_names: Vec<String> = referenced.into_iter().collect();
        sibling_names.sort();
        for sibling_name in &sibling_names {
            let Some(sibling_fns) = sibling_fn_map.get(sibling_name) else {
                continue;
            };
            // Caller names of the sibling functions actually merged below.
            let mut merged_sibling_fn_names: std::collections::HashSet<String> =
                std::collections::HashSet::new();
            for sibling_fn in sibling_fns {
                let sig = (sibling_fn.name.clone(), sibling_fn.parameters.len());
                if existing_sigs.insert(sig) {
                    merged_sibling_fn_names.insert(sibling_fn.name.clone());
                    contract.functions.push(sibling_fn.clone());
                }
            }
            // Audit 2026-08 (P0) — merge the sibling's `super_method_map`
            // entries for the bodies that were just copied. The sibling's
            // flattened bodies are copied verbatim, including their internal
            // `__super{N}_*` chain slots (via the concrete-internal filter
            // above), so a merged body containing `super.foo()` must find its
            // caller-keyed entry in the HOST's map. Without this, the
            // resolver's unqualified fallback
            // (`ir_context::ctx_overloads::super_method_name`) resolves
            // `super.foo()` inside a merged `foo` to `foo` itself and the
            // call recurses until the node faults with
            // `Call stack overflow (MaxInvocationStackSize)` — a silent
            // wrong-codegen for any 2+ level override chain reached through
            // a sibling-merged contract.
            //
            // Only entries whose caller function was actually merged are
            // copied (host-wins-on-collision: when the host defines its own
            // `foo`, the sibling's `foo` body was not merged, so its entries
            // must not leak). Host entries always win on key collision.
            if let Some(sibling_contract) = pre_merge_contract_map.get(sibling_name) {
                for (key, target) in sibling_contract.super_method_map.iter() {
                    let caller = key.split("::").next().unwrap_or(key);
                    if merged_sibling_fn_names.contains(caller) {
                        contract
                            .super_method_map
                            .entry(key.clone())
                            .or_insert_with(|| target.clone());
                    }
                }
            }
            // Pull in the sibling's modifier definitions so the merged
            // external bodies can still resolve their `onlyOwner` /
            // `onlyRole` / etc. references when the host's modifier-
            // expansion pass runs. Modifiers don't conflict on plain
            // function-signature equality (different `ty`), so we track
            // them in a small local set keyed on (name, arity).
            if let Some(sibling_modifiers) = sibling_modifier_map.get(sibling_name) {
                for sibling_mod in sibling_modifiers {
                    let already_present = contract.functions.iter().any(|existing| {
                        matches!(existing.ty, FunctionTy::Modifier)
                            && existing.name == sibling_mod.name
                            && existing.parameters.len() == sibling_mod.parameters.len()
                    });
                    if !already_present {
                        contract.functions.push(sibling_mod.clone());
                    }
                }
            }
            // Also pull in the sibling's `using` directives. Merged
            // external bodies may rely on contract-scope `using L for T;`
            // declarations declared in the sibling — e.g. Gnosis Safe
            // declares `using SafeMath for uint256;` and its
            // `execTransaction` body calls `gas.max(other)`. When
            // CompatibilityFallbackHandler triggers a sibling-merge of
            // Safe's external methods, the `execTransaction` body needs
            // its `using SafeMath` directive to remain in scope or the
            // IR-lowering pass reports "member-style call '...' requires
            // an explicit `using` directive". We dedup on
            // (target_type, function_names) so reinjected duplicates
            // don't grow the table.
            if let Some(sibling_contract) = pre_merge_contract_map.get(sibling_name) {
                for directive in &sibling_contract.using_directives {
                    if !contract.using_directives.iter().any(|existing| {
                        existing.target_type == directive.target_type
                            && existing.function_names == directive.function_names
                    }) {
                        contract.using_directives.push(directive.clone());
                    }
                }
                for lib_name in &sibling_contract.using_for_libraries {
                    if !contract.using_for_libraries.contains(lib_name) {
                        contract.using_for_libraries.push(lib_name.clone());
                    }
                }
                contract.has_using_for_star =
                    contract.has_using_for_star || sibling_contract.has_using_for_star;
                contract.has_using_function_list =
                    contract.has_using_function_list || sibling_contract.has_using_function_list;
            }
            // Task #23 — merge the sibling's event declarations so a merged
            // external body's `emit Foo(...)` resolves against the host's
            // event table. Dedup by event name; a host event of the same
            // name already covers the declaration (matching manifest
            // dedup), so we only append events the host doesn't declare.
            if let Some(sibling_events) = sibling_event_map.get(sibling_name) {
                for sibling_event in sibling_events {
                    if !contract.events.iter().any(|e| e.name == sibling_event.name) {
                        contract.events.push(sibling_event.clone());
                    }
                }
            }
        }

        // Task #197 — merge sibling state variables after their external
        // functions. Without this, a merged stateful method like
        // `Mock.balanceOf` → `return _bal[a]` would resolve `_bal`
        // against the caller's (Client's) `state_index_map`, find no
        // match, and fall through `variable.rs::lower_variable_expression`'s
        // final compatibility arm which pushes `Integer(0)` as a neutral
        // placeholder. Downstream SIZE/PICKITEM opcodes then fault on
        // the scalar, surfacing as "SIZE: unsupported type" at runtime.
        //
        // Storage-key derivation is name-based (see
        // `value_types.rs::compute_state_slot`), so merging Mock's
        // `_bal` into Client produces the same keccak-derived slot
        // that Mock.mint writes to — the cross-contract read lands on
        // the same storage entry. Host-wins-on-collision preserves any
        // state variable the caller already declares.
        let mut existing_state_names: std::collections::HashSet<String> = contract
            .state_variables
            .iter()
            .filter_map(|s| s.name.clone())
            .collect();
        for sibling_name in &sibling_names {
            // Resolve inherited state only for actual siblings and reuse
            // the result across hosts. This preserves private slot renames.
            let sibling_states = match sibling_state_map.entry(sibling_name.clone()) {
                std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::hash_map::Entry::Vacant(entry) => {
                    let Some(sibling) = pre_merge_contract_map.get(sibling_name) else {
                        continue;
                    };
                    let (flat, _) =
                        flatten_contract_inheritance(sibling.clone(), pre_merge_contract_map)?;
                    entry.insert(flat.state_variables)
                }
            };
            for sibling_state in sibling_states.iter() {
                if let Some(name) = sibling_state.name.as_ref() {
                    if existing_state_names.insert(name.clone()) {
                        contract.state_variables.push(sibling_state.clone());
                    } else if let Some(existing) = contract
                        .state_variables
                        .iter()
                        .find(|s| s.name.as_deref() == Some(name.as_str()))
                    {
                        // Storage-soundness guard — slots are derived
                        // from the BARE variable name (`sha256(name)`,
                        // see `storage_key::compute_state_slot`), so a
                        // host/sibling pair declaring the same name with
                        // DIFFERENT types would silently collapse two
                        // semantically distinct lvalues onto one slot
                        // (e.g. a sibling's `mapping(address=>uint256)
                        // _bal` aliasing the host's scalar `uint256
                        // _bal`), miscompiling both. Same-name SAME-type
                        // sharing stays allowed: that is the documented
                        // Task #197 design (merged sibling bodies must
                        // hit the same name-keyed slot).
                        if normalize_state_type_for_merge(&existing.ty)
                            != normalize_state_type_for_merge(&sibling_state.ty)
                        {
                            return Err(SolidityError::analysis(format!(
                                "state variable '{name}' is declared with conflicting types \
                                 across merged contracts: '{}' in '{}' vs '{}' in '{sibling_name}'. \
                                 Storage slots are derived from the bare variable name, so both \
                                 declarations would silently alias the same storage entry; \
                                 rename one of the variables.",
                                existing.ty, contract.name, sibling_state.ty
                            )));
                        }
                    }
                }
            }
        }
    }

    Ok(())
}
