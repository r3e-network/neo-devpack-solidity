use super::*;

/// Declared enum shape of a struct field: variant count plus array nesting
/// depth (`0` scalar `E`, `1` `E[]`/`E[2]`, ...). `ValueType::Struct` flattens
/// enums to `uint8` and arrays to `Array`, so the ABI decoder consults this.
#[derive(Debug, Clone, Copy)]
pub(crate) struct StructEnumField {
    pub(crate) variants: usize,
    pub(crate) array_depth: usize,
}

#[derive(Debug, Clone)]
pub(crate) enum SlotSource {
    MappingElement(MappingKey),
    Keyed(usize),
    Existing,
    ArrayElement { wrapped: bool },
}

/// Storage parameters carry a symbolic path at the call site. Ordinary
/// arguments retain their original positions in both parameter vectors.
#[derive(Debug, Clone)]
pub(crate) struct LibraryStorageBody {
    pub(crate) storage_indices: Vec<usize>,
    pub(crate) slot: Option<SlotSource>,
    pub(crate) param_names: Vec<String>,
    pub(crate) value_param_types: Vec<Option<ValueType>>,
    pub(crate) body: Statement,
    pub(crate) returns: Vec<(Option<String>, ValueType)>,
}

/// Task #186 — per-binding metadata for an internal function-pointer local or
/// parameter. Knowing `arg_count` lets the bytecode emitter pick the correct
/// REVERSEN window size; `has_return` controls whether the `CallIndirect`
/// result is treated as a value or a statement-expression.
#[derive(Debug, Clone, Copy)]
pub(crate) struct FunctionPointerBinding {
    pub(crate) arg_count: usize,
    pub(crate) has_return: bool,
}

impl<'a> LoweringContext<'a> {
    pub(crate) fn state_type(&self, index: usize) -> Option<&ValueType> {
        self.state_types.get(index)
    }

    pub(crate) fn state_metadata(&self, index: usize) -> Option<&StateVariableMetadata> {
        self.state_variables.get(index)
    }

    /// Compile-time bound `N` when `struct_name.field_name` is declared as a
    /// fixed-size array (`T[N]`), `None` for dynamic (`T[]`) or non-array
    /// fields. See `struct_fixed_array_bounds`.
    pub(crate) fn struct_fixed_array_bound(
        &self,
        struct_name: &str,
        field_name: &str,
    ) -> Option<u64> {
        self.struct_field_fixed_dims(struct_name, field_name)
            .and_then(|dims| dims.first().copied())
            .map(|bound| bound as u64)
    }

    /// Declared fixed-size bounds of a struct field, outermost dimension
    /// first. `ValueType::Array` collapses fixed and dynamic arrays, so the
    /// ABI encoder consults this table to classify a `T[N]` field as static.
    pub(crate) fn struct_field_fixed_dims(
        &self,
        struct_name: &str,
        field_name: &str,
    ) -> Option<Vec<usize>> {
        self.struct_fixed_array_bounds
            .get(&(struct_name.to_string(), field_name.to_string()))
            .cloned()
    }

    /// Declared enum shape when `struct_name.field_name` is an enum or an
    /// array of enums (`E`, `E[]`, `E[2]`, ...), else `None`. See
    /// `struct_enum_fields`.
    pub(crate) fn struct_field_enum(
        &self,
        struct_name: &str,
        field_name: &str,
    ) -> Option<StructEnumField> {
        self.struct_enum_fields
            .get(&(struct_name.to_string(), field_name.to_string()))
            .copied()
    }

    /// Canonical name and fields of the declared struct type `name` (looked
    /// up among the compilation unit's defined struct types, accepting a
    /// short name when the metadata stores it contract-qualified). Used to
    /// validate enum fields of externally supplied struct parameters.
    pub(crate) fn defined_struct_fields(&self, name: &str) -> Option<(String, Vec<StructField>)> {
        self.defined_struct_types.iter().find_map(|ty| match ty {
            ValueType::Struct { name: n, fields } if n == name => {
                Some((n.clone(), fields.clone()))
            }
            _ => None,
        })
    }

    pub(crate) fn can_write_state(&self, state_index: usize) -> bool {
        let Some(meta) = self.state_metadata(state_index) else {
            return true;
        };

        if !meta.is_immutable {
            return true;
        }

        // Inheritance flattening additionally preserves a base constructor
        // body under `__super_<original>` / `__super2_<original>` etc. when
        // a derived contract overrides the constructor's name. Those super-
        // bodies also run as construction code from the derived constructor,
        // so they need the same exemption. Concrete repro: Chainlink
        // AutomationRegistry2_3 inherits from AutomationForwarder whose
        // constructor writes to `immutable i_target`; the flattener stores
        // the base body as `__super___ctor__AutomationForwarder` and the
        // immutable-write check rejected it without this clause.
        self.function_name == "constructor"
            || self.function_name == "_deploy"
            || self.function_name.contains("__ctor__")
    }

    pub(crate) fn ensure_state_writable(&mut self, state_index: usize) -> bool {
        if self.can_write_state(state_index) {
            return true;
        }

        let variable_name = self
            .state_metadata(state_index)
            .and_then(|meta| meta.name.as_deref())
            .unwrap_or("<unnamed>")
            .to_string();

        self.record_error_with_suggestion(
            format!(
                "cannot assign to immutable state variable '{variable_name}' outside constructor/deploy initialization"
            ),
            "initialize immutable values in the declaration or constructor only",
        );
        false
    }

    pub(crate) fn parameter_type(&self, name: &str) -> Option<&ValueType> {
        self.param_index_map
            .get(name)
            .and_then(|idx| self.param_types.get(*idx))
    }

    /// Source locations survive modifier expansion, storage-helper inlining,
    /// and constant substitution. Looking up the declaring range also keeps
    /// free functions copied into a library in their source-unit scope.
    pub(crate) fn state_index_for(&self, id: &Identifier) -> Option<&usize> {
        if let Some(owner) = self.selector_registry.library_owner(id.loc) {
            if owner != self.current_contract_name() {
                if let Some(index) = self.state_index_map.get(&format!("{owner}.{}", id.name)) {
                    return Some(index);
                }
            }
        }
        self.state_index_map.get(&id.name)
    }

    pub(crate) fn member_state_index(&self, owner: &str, name: &str) -> Option<&usize> {
        if owner != self.current_contract_name()
            && self
                .selector_registry
                .internal_library_functions
                .contains_key(owner)
        {
            self.state_index_map.get(&format!("{owner}.{name}"))
        } else {
            self.state_index_map.get(name)
        }
    }

    pub(crate) fn identifier_type(&self, id: &Identifier) -> Option<ValueType> {
        self.lexical_type(&id.name)
            .or_else(|| self.state_type(*self.state_index_for(id)?).cloned())
    }

    pub(crate) fn variable_type(&self, name: &str) -> Option<ValueType> {
        self.lexical_type(name)
            .or_else(|| self.state_type(*self.state_index_map.get(name)?).cloned())
    }

    fn lexical_type(&self, name: &str) -> Option<ValueType> {
        if !self.resolving_constants.is_empty() {
            return None;
        }
        if let Some(reference) = self.storage_alias(name) {
            return Some(reference.value_type.clone());
        }
        if let Some(ty) = self.parameter_type(name) {
            return Some(ty.clone());
        }
        if let Some(local_index) = self.resolve_local(name) {
            if let Some(ty) = self.local_type(local_index) {
                return Some(ty.clone());
            }
        }
        None
    }

    /// Get the specialization for a resolved storage helper or slot view.
    pub(crate) fn library_storage_body(
        &self,
        name: &str,
        arg_count: usize,
    ) -> Option<&LibraryStorageBody> {
        self.library_storage_bodies
            .get(&(name.to_string(), arg_count))
    }

    pub(crate) fn event_signature(&self, event_name: &str) -> Option<&[ManifestType]> {
        self.event_signature_map
            .get(event_name)
            .map(|sig| sig.as_slice())
    }

    pub(crate) fn event_evm_signature_for_args(
        &self,
        name: &str,
        args: &[Expression],
    ) -> Option<&EventSignature> {
        if let Some(sig) = self.event_params_map.get(name) {
            return Some(sig);
        }
        let prefix = format!("{name}(");
        let inferred: Vec<String> = args
            .iter()
            .map(|arg| crate::ir::revert_arg_canonical_type(arg, self))
            .collect();
        self.event_params_map
            .iter()
            .filter(|(k, v)| k.starts_with(&prefix) && v.params.len() == args.len())
            .find(|(_, v)| {
                v.params
                    .iter()
                    .map(|p| p.canonical_type.as_str())
                    .eq(inferred.iter().map(String::as_str))
            })
            .map(|(_, v)| v)
            .or_else(|| {
                self.event_params_map
                    .iter()
                    .find(|(k, v)| k.starts_with(&prefix) && v.params.len() == args.len())
                    .map(|(_, v)| v)
            })
    }

    pub(crate) fn error_key(&self, id: &Identifier, qualifier: Option<&str>) -> String {
        let owner = qualifier.or_else(|| self.selector_registry.library_owner(id.loc));
        if let Some(owner) = owner.filter(|owner| *owner != self.current_contract_name()) {
            let qualified = format!("{owner}.{}", id.name);
            if self.error_signature(&qualified).is_some() {
                return qualified;
            }
        }
        id.name.clone()
    }

    /// Declared signature for a custom `error`, or `None` when the name was
    /// never declared in (or inherited by / file-level-merged into) the
    /// current contract — callers then fall back to inferring canonical
    /// types from the revert-site argument expressions.
    pub(crate) fn error_signature(&self, error_name: &str) -> Option<&ErrorAbiSignature> {
        // The registry uses canonical signature keys. Resolve a bare
        // name only when it denotes exactly one declaration.
        let prefix = format!("{error_name}(");
        let mut matches = self
            .error_signature_map
            .iter()
            .filter(|(key, _)| key.starts_with(&prefix));
        let (_, sig) = matches.next()?;
        matches.next().is_none().then_some(sig)
    }

    pub(crate) fn error_signature_for_args(
        &self,
        name: &str,
        args: &[Expression],
    ) -> Option<&ErrorAbiSignature> {
        if let Some(sig) = self.error_signature_map.get(name) {
            return Some(sig);
        }
        let prefix = format!("{name}(");
        let inferred: Vec<String> = args
            .iter()
            .map(|arg| crate::ir::revert_arg_canonical_type(arg, self))
            .collect();
        self.error_signature_map
            .iter()
            .filter(|(key, sig)| key.starts_with(&prefix) && sig.param_types.len() == args.len())
            .find(|(_, sig)| {
                sig.param_types
                    .iter()
                    .map(|ty| crate::ir::declared_error_param_canonical(ty, self))
                    .eq(inferred.iter().cloned())
            })
            .map(|(_, sig)| sig)
            .or_else(|| {
                self.error_signature_map
                    .iter()
                    .find(|(key, sig)| {
                        key.starts_with(&prefix) && sig.param_types.len() == args.len()
                    })
                    .map(|(_, sig)| sig)
            })
    }
}
