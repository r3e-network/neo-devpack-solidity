use super::*;

pub(crate) struct LoopLabels {
    pub(crate) continue_label: usize,
    pub(crate) break_label: usize,
}

pub(crate) struct MappingAccess<'a> {
    pub(crate) state_index: usize,
    pub(crate) key_expressions: Vec<&'a Expression>,
    pub(crate) key_types: Vec<ValueType>,
    pub(crate) value_type: ValueType,
}

#[derive(Clone)]
pub(crate) struct StorageReference {
    /// A single-field view over an existing slot adds no extra field hash.
    pub(crate) transparent: bool,
    pub(crate) state_index: usize,
    pub(crate) key_expressions: Vec<Expression>,
    pub(crate) key_types: Vec<ValueType>,
    pub(crate) value_type: ValueType,
    pub(crate) field_path: Vec<StorageReferenceField>,
    // Task #82: inner-mapping key chain applied AFTER `field_path`.
    // Populated when the reference walks through a struct-field mapping such as
    // `slots[k].balances[a]`.
    pub(crate) trailing_key_expressions: Vec<Expression>,
    pub(crate) trailing_key_types: Vec<ValueType>,
}

#[derive(Clone)]
pub(crate) struct StorageReferenceField {
    pub(crate) key: StorageFieldKey,
    pub(crate) ty: ValueType,
}

impl StorageReference {
    pub(crate) fn root(state_index: usize, value_type: ValueType) -> Self {
        Self {
            transparent: false,
            state_index,
            key_expressions: vec![],
            key_types: vec![],
            value_type,
            field_path: vec![],
            trailing_key_expressions: vec![],
            trailing_key_types: vec![],
        }
    }

    pub(crate) fn select_index(&mut self, index_expr: &Expression) -> Option<()> {
        let (key_type, value_type) = match &self.value_type {
            ValueType::Mapping { key, value } => ((**key).clone(), (**value).clone()),
            ValueType::Array(element) => (
                ValueType::Integer {
                    signed: false,
                    bits: 256,
                },
                (**element).clone(),
            ),
            _ => return None,
        };
        if self.field_path.is_empty() {
            self.key_expressions.push(index_expr.clone());
            self.key_types.push(key_type);
        } else {
            self.trailing_key_expressions.push(index_expr.clone());
            self.trailing_key_types.push(key_type);
        }
        self.value_type = value_type;
        Some(())
    }

    // When a subscript is followed by another field, promote the
    // trailing keys into the main path. Each field records how many
    // indexes must be hashed before it, preserving source order.
    pub(crate) fn select_field(&mut self, key: [u8; 32], ty: ValueType) {
        if self.transparent {
            self.transparent = false;
            self.value_type = ty;
            return;
        }
        self.key_expressions
            .append(&mut self.trailing_key_expressions);
        self.key_types.append(&mut self.trailing_key_types);
        self.field_path.push(StorageReferenceField {
            key: StorageFieldKey {
                key,
                after_keys: self.key_types.len(),
            },
            ty: ty.clone(),
        });
        self.value_type = ty;
    }

    pub(crate) fn field_keys(&self) -> Vec<StorageFieldKey> {
        self.field_path.iter().map(|field| field.key).collect()
    }
}

impl MappingAccess<'_> {
    pub(crate) fn to_storage_reference(&self) -> StorageReference {
        StorageReference {
            transparent: false,
            state_index: self.state_index,
            key_expressions: self
                .key_expressions
                .iter()
                .map(|expr| (*expr).clone())
                .collect(),
            key_types: self.key_types.clone(),
            value_type: self.value_type.clone(),
            field_path: Vec::new(),
            trailing_key_expressions: Vec::new(),
            trailing_key_types: Vec::new(),
        }
    }
}
