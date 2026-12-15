use super::*;
mod array_views;
mod storage_paths;
pub(crate) use storage_paths::*;

impl FunctionMetadata {
    /// Direct storage-pointer forwarder. The caller still checks that the
    /// returned identifier names a state variable in the current contract.
    pub fn storage_root_name(&self) -> Option<String> {
        let [result] = self.return_parameters.as_slice() else {
            return None;
        };
        if !self.parameters.is_empty() || result.storage.as_deref() != Some("storage") {
            return None;
        }
        match extract_return_expression(&self.body)? {
            Expression::Variable(id) => Some(id.name),
            _ => None,
        }
    }

    /// Recognize an exact one-field storage view, independent of library and
    /// member names. Extra statements or a different return pointer must
    /// continue through ordinary assembly lowering and diagnostics.
    pub(crate) fn is_slot_accessor(&self) -> bool {
        use solang_parser::pt::{YulExpression as Expr, YulStatement as Stmt};
        let ([arg], [ret]) = (
            self.parameters.as_slice(),
            self.return_parameters.as_slice(),
        ) else {
            return false;
        };
        let Some(NeoType::Struct { fields, .. }) = &ret.neo_type else {
            return false;
        };
        let [field] = fields.as_slice() else {
            return false;
        };
        if ret.storage.as_deref() != Some("storage")
            || !matches!(
                field.ty.as_ref(),
                NeoType::Integer { .. }
                    | NeoType::Address
                    | NeoType::Boolean
                    | NeoType::String
                    | NeoType::ByteArray { .. }
            )
        {
            return false;
        }
        let Some(Statement::Block { statements, .. }) = &self.body else {
            return false;
        };
        let [Statement::Assembly { block, .. }] = statements.as_slice() else {
            return false;
        };
        let [Stmt::Assign(_, targets, source)] = block.statements.as_slice() else {
            return false;
        };
        let [Expr::SuffixAccess(_, pointer, slot)] = targets.as_slice() else {
            return false;
        };
        if slot.name != "slot"
            || !matches!(pointer.as_ref(), Expr::Variable(id) if ret.name.as_ref() == Some(&id.name))
        {
            return false;
        }
        match source {
            Expr::Variable(id) => {
                arg.name.as_ref() == Some(&id.name)
                    && arg.neo_type == Some(NeoType::bytes_fixed(32))
            }
            Expr::SuffixAccess(_, base, suffix) => {
                suffix.name == "slot"
                    && arg.storage.as_deref() == Some("storage")
                    && matches!(base.as_ref(), Expr::Variable(id) if arg.name.as_ref() == Some(&id.name))
                    && arg.neo_type.as_ref() == Some(field.ty.as_ref())
            }
            _ => false,
        }
    }

    /// A storage parameter can follow ordinary arguments, for example the
    /// fallback string in ShortStrings.toShortStringWithFallback.
    pub(crate) fn storage_template_index(&self) -> Option<usize> {
        if !matches!(
            self.visibility,
            VisibilityKind::Internal | VisibilityKind::Private
        ) || self.kind != FunctionKind::Regular
            || self.body.is_none()
            || self
                .parameters
                .iter()
                .any(|p| p.name.as_ref().is_none_or(String::is_empty))
        {
            return None;
        }
        if self.is_slot_accessor() {
            return Some(0);
        }
        let mut pointers = self
            .parameters
            .iter()
            .enumerate()
            .filter(|(_, p)| p.storage.as_deref() == Some("storage"));
        let (index, p) = pointers.next()?;
        if matches!(
            p.neo_type,
            Some(NeoType::Mapping { .. } | NeoType::Struct { .. })
        ) || self.is_array_length_writer()
        {
            return Some(index);
        }
        // Any single-or-multiple storage-pointer parameters of value-like
        // storage types (`string`, `bytes`, fixed `bytesN`, fixed or dynamic
        // arrays, and scalar slots) are specialized per call site too. Fixed
        // arrays and fixed bytes previously fell through to a by-value call,
        // so a helper `set(uint256[2] storage r)` mutated a copy (or faulted
        // on SETITEM) instead of storage.
        matches!(
            p.neo_type,
            Some(
                NeoType::String
                    | NeoType::ByteArray { .. }
                    | NeoType::Array(_, _)
                    | NeoType::Integer { .. }
                    | NeoType::Boolean
                    | NeoType::Address
            )
        )
        .then_some(index)
    }

    pub fn is_storage_template(&self) -> bool {
        self.storage_template_index().is_some()
    }

    /// A storage array's root holds its length on both backends. Only
    /// specialize an exact root write, never arbitrary EVM slot arithmetic.
    pub fn is_array_length_writer(&self) -> bool {
        use solang_parser::pt::{YulExpression as Expr, YulStatement as Stmt};
        let [array, len] = self.parameters.as_slice() else {
            return false;
        };
        if array.storage.as_deref() != Some("storage")
            || !matches!(array.neo_type, Some(NeoType::Array(_, None)))
            || !self.return_parameters.is_empty()
        {
            return false;
        }
        let Some(Statement::Block { statements, .. }) = self.body.as_ref() else {
            return false;
        };
        let [Statement::Assembly { block, .. }] = statements.as_slice() else {
            return false;
        };
        let [Stmt::FunctionCall(call)] = block.statements.as_slice() else {
            return false;
        };
        let [Expr::SuffixAccess(_, base, suffix), Expr::Variable(value)] =
            call.arguments.as_slice()
        else {
            return false;
        };
        call.id.name == "sstore"
            && suffix.name == "slot"
            && matches!(base.as_ref(), Expr::Variable(id) if array.name.as_ref() == Some(&id.name))
            && len.name.as_ref() == Some(&value.name)
    }
}

/// A typed external call can reconstruct an ABI return word even when
/// the caller declares no local method of the same name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalMethod {
    pub name: String,
    pub inputs: Vec<String>,
    pub output: Option<crate::type_system::NeoType>,
}

#[derive(Debug, Clone, Default)]
pub struct SelectorRegistry {
    /// Keep the original owner before sibling type sharing merges identically named enums.
    pub qualified_enums: std::collections::HashMap<(String, String), Vec<String>>,
    /// Declared constructor argument types for canonical literal encoding.
    pub constructor_types: std::collections::HashMap<String, Vec<String>>,
    /// Preserve the declared type of struct fields after ABI lowering
    /// erases interfaces and address-backed user-defined types. Conflicting
    /// declarations across namespaces have no unambiguous owner.
    pub field_types: std::collections::HashMap<(String, String), Option<String>>,
    /// Disjoint library ranges keyed by (source file, start), with end and owner.
    /// A copied helper or initializer still belongs to its original declaration.
    pub library_scopes: std::collections::BTreeMap<(usize, usize), (usize, String)>,
    /// Bases inherited by concrete contracts in this compilation unit.
    pub concrete_bases: std::collections::HashSet<String>,
    /// Owner and selector identify the declaration. A collision within
    /// one owner has no unambiguous ABI.
    pub external_methods: std::collections::HashMap<(String, [u8; 4]), Option<ExternalMethod>>,
    /// A unique signature within a library can become overloaded after
    /// merging peers (e.g. Math.min and SignedMath.min). None means there
    /// are multiple candidates even within the declaring library.
    pub library_signatures: std::collections::HashMap<(String, String, usize), Option<String>>,
    pub library_value_types: std::collections::HashSet<(String, String)>,
    /// Internal functions that can be referenced as code pointers by library
    /// name. Keep the declaring namespace even after merging helper bodies.
    pub internal_library_functions:
        std::collections::HashMap<String, std::collections::HashSet<String>>,
    /// Mapping of Solidity type name -> method name -> list of selectors (one per overload).
    ///
    /// This supports lowering expressions like `IERC20.transfer.selector` into a constant
    /// `bytes4` value and allows recovering Neo method names from `.selector` expressions in
    /// low-level EVM call shims (`abi.encodeWithSelector(...)`).
    pub type_method_selectors:
        std::collections::HashMap<String, std::collections::HashMap<String, Vec<[u8; 4]>>>,
    /// EIP-165 interface identifiers computed from the functions declared in
    /// each interface itself (inherited functions are excluded, matching solc).
    pub interface_ids: std::collections::HashMap<String, [u8; 4]>,
    /// Set of known Solidity interface type names visible to the compilation unit.
    pub interface_types: std::collections::HashSet<String>,
}

impl SelectorRegistry {
    pub(crate) fn library_owner(&self, loc: solang_parser::pt::Loc) -> Option<&str> {
        let solang_parser::pt::Loc::File(file, start, end) = loc else {
            return None;
        };
        let (_, (limit, owner)) = self
            .library_scopes
            .range((file, 0)..=(file, start))
            .next_back()?;
        (end <= *limit).then_some(owner.as_str())
    }

    pub(crate) fn merged_constant_owner<'a>(
        &'a self,
        host: &str,
        initializer: Option<&Expression>,
    ) -> Option<&'a str> {
        use solang_parser::pt::CodeLocation;
        self.library_owner(initializer?.loc())
            .filter(|owner| *owner != host)
    }
}

impl ContractMetadata {
    /// Keep Solidity names intact for metadata consumers. Only the internal
    /// symbol table qualifies constants imported from other libraries.
    pub(crate) fn state_key(&self, state: &StateVariableMetadata) -> Option<String> {
        let name = state.name.as_ref()?;
        if state.is_constant {
            if let Some(owner) = self
                .selector_registry
                .merged_constant_owner(&self.name, state.initializer.as_ref())
            {
                return Some(format!("{owner}.{name}"));
            }
        }
        Some(name.clone())
    }
}

#[derive(Debug, Clone)]
pub struct ContractMetadata {
    /// Effective Solidity source semantics, including legacy arithmetic.
    pub dialect: crate::frontend::SolidityDialect,
    pub name: String,
    pub is_abstract: bool,
    /// Whether this contract was declared as an `interface`.
    pub is_interface: bool,
    /// Whether this contract was declared as a `library`.
    pub is_library: bool,
    pub methods: Vec<FunctionMetadata>,
    pub events: Vec<EventMetadata>,
    /// Declared custom `error` definitions (contract-level, file-level, and
    /// inherited). Consumed by IR lowering to compute EVM custom-error
    /// selectors from the DECLARED parameter types.
    pub errors: Vec<ErrorMetadata>,
    pub uses_storage: bool,
    pub state_variables: Vec<StateVariableMetadata>,
    pub structs: Vec<StructMetadata>,
    pub enums: Vec<EnumMetadata>,
    /// All contract/interface type names visible to this compilation unit.
    ///
    /// This is used during IR lowering to recognize Solidity-style contract casts
    /// like `IERC20(token).transfer(...)` without accidentally treating unknown
    /// function calls as casts.
    pub contract_types: Vec<String>,
    /// Registry of known function selectors for contract/interface types visible to this
    /// compilation unit (shared across contracts via `Arc`).
    pub selector_registry: std::sync::Arc<SelectorRegistry>,
    /// Natspec documentation for the contract
    pub documentation: NatspecDoc,
    /// Whether this contract contains `using X for *` directives.
    pub has_using_for_star: bool,
    /// Whether this contract contains `using { f, g } for Y` directives.
    pub has_using_function_list: bool,
    /// Library names referenced by `using X for Y` directives.
    pub using_for_libraries: Vec<String>,
    /// Structured `using` directives used for type-aware member-call lowering.
    pub using_directives: Vec<UsingDirectiveMetadata>,
    /// Whether this contract contains `type X is Y` definitions.
    pub has_type_definitions: bool,
    /// User-defined value type aliases (`type X is Y`).
    /// Maps type name to underlying Solidity type string.
    pub type_aliases: std::collections::HashMap<String, String>,
    /// Warnings collected during inheritance flattening (e.g. virtual/override checks).
    pub flatten_warnings: Vec<String>,
    /// Names of contract-level functions declared without an explicit visibility
    /// specifier. Solidity 0.5.0+ rejects these; collected during conversion
    /// (where the original `FunctionIR.explicit_visibility` is still available)
    /// so `validate_methods` can emit a hard error instead of silently
    /// defaulting them to `internal` and dropping them from the ABI.
    pub functions_missing_visibility: Vec<String>,
    /// Mapping from original method name to the renamed super-method name.
    /// Populated during inheritance flattening so `super.method()` can resolve.
    pub super_method_map: std::collections::HashMap<String, String>,
}

#[derive(Debug, Clone)]
pub struct UsingDirectiveMetadata {
    /// `None` means wildcard target (`for *`), otherwise normalized target type.
    pub target_type: Option<String>,
    /// Function-name allowlist for `using {f, g} for T`.
    ///
    /// `None` means library-form directive (`using Lib for T`) where all compatible
    /// library functions are eligible.
    pub function_names: Option<Vec<String>>,
    /// Operator symbols bound by a user-defined-operator directive
    /// (`using {add as +} for T global`, 0.8.19+); empty otherwise.
    pub overloaded_operators: Vec<String>,
    /// `(operator_symbol, bound_function_name)` pairs for a user-defined-
    /// operator directive. Used to lower `a + b` to `add(a, b)` when `add`
    /// is bound to `+` for the operand's user-defined value type.
    pub operator_bindings: Vec<(String, String)>,
}

#[derive(Debug, Clone)]
pub struct FunctionMetadata {
    pub name: String,
    /// Neo entrypoint name. This may be mangled to disambiguate overloaded
    /// Solidity functions because Neo ABI dispatches by name+arg count.
    pub neo_name: String,
    pub kind: FunctionKind,
    pub parameters: Vec<ParameterMetadata>,
    pub return_parameters: Vec<ParameterMetadata>,
    pub state_mutability: StateMutability,
    pub visibility: VisibilityKind,
    pub offset: u32,
    pub body: Option<Statement>,
    pub selector: [u8; 4],
    /// Whether this function is marked `virtual`.
    pub is_virtual: bool,
    /// Whether this function is marked `override`.
    pub is_override: bool,
    /// Natspec documentation for the function
    pub documentation: NatspecDoc,
    /// Task #114 — set during modifier expansion when at least one applied
    /// modifier had an epilogue (statements after the `_;` placeholder).
    /// The IR lowerer uses this to redirect `return expr;` in the expanded
    /// body to synthetic slots + a jump past the epilogue so modifier tail
    /// statements still run before the function actually returns.
    pub had_modifier_epilogue: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FunctionKind {
    Constructor,
    Regular,
}

#[derive(Debug, Clone)]
pub struct ParameterMetadata {
    pub name: Option<String>,
    pub ty: String,
    pub neo_type: Option<NeoType>,
    pub storage: Option<String>,
}

#[derive(Debug, Clone)]
pub struct EventMetadata {
    pub name: String,
    pub normalized_name: String,
    pub parameters: Vec<EventParameter>,
    /// `true` when the event was declared `anonymous` in Solidity source.
    /// Anonymous events suppress the `keccak256(signature)` topic0 per the
    /// EVM ABI; the IR lowering reads this to skip the topic0 prepend.
    pub anonymous: bool,
}

#[derive(Debug, Clone)]
pub struct EventParameter {
    pub name: Option<String>,
    pub ty: String,
    pub indexed: bool,
    pub neo_type: Option<NeoType>,
}

/// Declared custom `error` definition.
#[derive(Debug, Clone)]
pub struct ErrorMetadata {
    pub name: String,
    /// Declared parameters in declaration order.
    pub parameters: Vec<ErrorParameterMetadata>,
}

/// One declared parameter of a custom `error`.
#[derive(Debug, Clone)]
pub struct ErrorParameterMetadata {
    pub name: Option<String>,
    /// Raw Solidity type string as written in the declaration (canonicalized
    /// against enums/structs in scope at IR-lowering time).
    pub ty: String,
}

#[derive(Debug, Clone)]
pub struct StateVariableMetadata {
    pub name: Option<String>,
    pub ty: String,
    pub is_constant: bool,
    pub is_immutable: bool,
    /// `transient` data location (0.8.28+). Scoped to one NeoVM invocation.
    pub is_transient: bool,
    pub visibility: Option<String>,
    pub neo_type: Option<NeoType>,
    pub has_initializer: bool,
    pub initializer: Option<Expression>,
}

#[derive(Debug, Clone)]
pub struct StructMetadata {
    pub name: String,
    pub fields: Vec<StructFieldMetadata>,
}

#[derive(Debug, Clone)]
pub struct StructFieldMetadata {
    pub name: String,
    pub ty: String,
}

#[derive(Debug, Clone)]
pub struct EnumMetadata {
    pub name: String,
    pub values: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StateMutability {
    Pure,
    View,
    NonPayable,
    Payable,
}

impl StateMutability {
    pub fn is_safe(self) -> bool {
        matches!(self, StateMutability::Pure | StateMutability::View)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiagnosticSeverity {
    Warning,
    Error,
}

#[derive(Debug, Clone)]
pub struct Diagnostic {
    pub severity: DiagnosticSeverity,
    pub message: String,
    pub code: Option<String>,
    pub suggestion: Option<String>,
}

impl Diagnostic {
    /// Create a warning diagnostic.
    pub fn warning(message: impl Into<String>) -> Self {
        Self {
            severity: DiagnosticSeverity::Warning,
            message: message.into(),
            code: None,
            suggestion: None,
        }
    }

    /// Create an error diagnostic.
    pub fn error(message: impl Into<String>) -> Self {
        Self {
            severity: DiagnosticSeverity::Error,
            message: message.into(),
            code: None,
            suggestion: None,
        }
    }

    /// Attach a diagnostic code (e.g. "W101", "E042").
    pub fn with_code(mut self, code: impl Into<String>) -> Self {
        self.code = Some(code.into());
        self
    }

    /// Attach an actionable fix suggestion.
    pub fn with_suggestion(mut self, suggestion: impl Into<String>) -> Self {
        self.suggestion = Some(suggestion.into());
        self
    }
}
