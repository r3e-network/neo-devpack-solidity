use super::*;

#[derive(Clone, Copy)]
pub(crate) struct StructFieldAccess<'a> {
    pub(crate) field_keys: &'a [ir::StorageFieldKey],
    pub(crate) ty: &'a ValueType,
}

#[derive(Clone, Copy)]
pub(crate) struct StructArrayElementAccess<'a> {
    pub(crate) field_keys: &'a [ir::StorageFieldKey],
    pub(crate) element_type: &'a ValueType,
}
