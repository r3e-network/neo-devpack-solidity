use super::*;

pub fn validate_contract(metadata: &ContractMetadata) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();

    if metadata.dialect != crate::frontend::SolidityDialect::Modern {
        let semantics = if metadata.dialect.wrapping() {
            "pre-0.8 wrapping arithmetic and left-associative exponentiation"
        } else {
            "checked Solidity 0.8 arithmetic"
        };
        diagnostics.push(
            Diagnostic::warning(format!(
                "older Solidity source uses {semantics} in compatibility mode"
            ))
            .with_code("W_LEGACY_SOLIDITY")
            .with_suggestion(
                "verify legacy ABI behavior and Neo-specific calls against the original compiler",
            ),
        );
    }

    let method_name_counts = build_method_name_counts(metadata);
    let constructor_count = validate_methods(metadata, &mut diagnostics);

    // Task #206 — multiple constructors are now supported via a dispatch
    // pattern: the first constructor is the default; additional constructors
    // are reachable by passing a `uint256 which` as the first deploy-data
    // element. The deploy prologue inspects `data[0]` to select which
    // constructor body to run. No hard error here; a warning is emitted
    // when >1 constructor is present so users know the dispatch convention.
    if constructor_count > 1 {
        diagnostics.push(
            Diagnostic::warning(format!(
                "multiple constructors defined ({constructor_count} total); \
                 the first is the default, others are selected by passing \
                 `uint256 which` as the first deploy-data element (0-indexed)"
            ))
            .with_code("W_MULTIPLE_CONSTRUCTORS")
            .with_suggestion(
                "deploy with data=[which, ...args] where `which` is the \
                 0-based constructor index",
            ),
        );
    }

    validate_state_variables(metadata, &method_name_counts, &mut diagnostics);
    validate_events(metadata, &mut diagnostics);
    validate_return_types(metadata, &mut diagnostics);
    validate_erc_nep_patterns(metadata, &mut diagnostics);
    validate_using_directives(metadata, &mut diagnostics);
    validate_type_definitions(metadata, &mut diagnostics);
    validate_library(metadata, &mut diagnostics);
    validate_abstract_contract(metadata, &mut diagnostics);
    validate_flatten_warnings(metadata, &mut diagnostics);

    diagnostics
}

fn validate_using_directives(metadata: &ContractMetadata, diagnostics: &mut Vec<Diagnostic>) {
    // Member-style `using` (`x.f()`) is validated during IR lowering where the
    // receiver type and overload information are available. USER-DEFINED
    // OPERATORS (Solidity 0.8.19+, `using {add as +, eq as ==} for T global`)
    // are now dispatched during IR lowering (`try_lower_user_defined_operator`
    // in `src/ir/ir_expressions/calls/user_defined_operator.rs`): `a + b`
    // lowers to `add(a, b)` when the operand's UDT target type matches a
    // binding. A warning is emitted here ONLY when a directive binds an
    // operator symbol that has no corresponding `(op, func)` pair — that
    // indicates a frontend parse gap rather than an unsupported feature, and
    // the operator will silently run raw arithmetic.
    for directive in &metadata.using_directives {
        if directive.overloaded_operators.is_empty() {
            continue;
        }
        // If every declared operator symbol has a resolved (op, func)
        // binding, dispatch is wired — no warning.
        let all_bound = directive
            .overloaded_operators
            .iter()
            .all(|op| directive.operator_bindings.iter().any(|(bop, _)| bop == op));
        if all_bound {
            continue;
        }
        let ops = directive.overloaded_operators.join(", ");
        let target = directive.target_type.as_deref().unwrap_or("*");
        diagnostics.push(
            Diagnostic::warning(format!(
                "user-defined operator overloading (`using {{ … as {ops} }} for {target}`) has \
                 an operator symbol with no resolved bound function; that operator will compile \
                 to raw arithmetic on the underlying representation"
            ))
            .with_code("W_USER_DEFINED_OPERATOR")
            .with_suggestion(
                "check the `using { f as <op> } for T` directive — the bound function name could \
                 not be resolved; call the function explicitly (e.g. `add(a, b)`) as a fallback",
            ),
        );
    }
}

fn validate_type_definitions(_metadata: &ContractMetadata, _diagnostics: &mut [Diagnostic]) {
    // User-defined value types (`type X is Y`) are now supported.
    // They are treated as transparent type aliases; `wrap`/`unwrap` compile to no-ops.
}

fn validate_abstract_contract(metadata: &ContractMetadata, diagnostics: &mut Vec<Diagnostic>) {
    let unimplemented: Vec<&str> = metadata
        .methods
        .iter()
        .filter(|m| matches!(m.kind, FunctionKind::Regular) && m.body.is_none())
        .map(|m| m.name.as_str())
        .collect();

    if unimplemented.is_empty() {
        return;
    }

    if metadata.is_interface {
        return;
    }

    if metadata.is_abstract {
        // Abstract contracts: informational warning listing unimplemented methods.
        // This helps developers track what still needs implementation in derived contracts.
        diagnostics.push(
            Diagnostic::warning(format!(
                "abstract contract '{}' has {} unimplemented function(s): [{}]",
                metadata.name,
                unimplemented.len(),
                unimplemented.join(", "),
            ))
            .with_suggestion(
                "derived contracts must implement these functions or also be declared abstract",
            ),
        );
    } else {
        // Non-abstract contracts must implement all declared functions.
        diagnostics.push(
            Diagnostic::error(format!(
                "contract '{}' has {} unimplemented function(s) [{}] but is not declared abstract; \
                 either provide implementations or declare the contract as 'abstract contract {}'",
                metadata.name,
                unimplemented.len(),
                unimplemented.join(", "),
                metadata.name,
            ))
            .with_suggestion(
                "add 'abstract' before 'contract', or provide function bodies for all declared functions"
            ),
        );
    }
}

fn validate_flatten_warnings(metadata: &ContractMetadata, diagnostics: &mut Vec<Diagnostic>) {
    for warning in &metadata.flatten_warnings {
        diagnostics.push(
            Diagnostic::warning(warning.clone())
                .with_code("W200")
                .with_suggestion(
                    "mark the base function 'virtual' and the overriding function 'override'",
                ),
        );
    }
}
