use super::*;
use crate::opcode::OpCode;

pub(crate) fn emit_load_struct_array_element(
    bytecode: &mut Vec<u8>,
    module: &ir::Module,
    state_index: usize,
    key_types: &[ValueType],
    access: StructArrayElementAccess<'_>,
    patches: &mut StoragePatches,
) {
    // Stack before: [index, keyN, ..., key0]
    // Compute the base slot for the array length (struct field slot), then derive the element slot:
    // element_slot = keccak256(serialize(index) || field_slot)
    emit_struct_field_slot(
        bytecode,
        module,
        state_index,
        key_types,
        access.field_keys,
        patches,
    );

    // Stack: [index, field_slot]
    bytecode.push(OpCode::SWAP.byte()); // SWAP -> [field_slot, index]
    emit_serialize_key(
        bytecode,
        &ValueType::Integer {
            signed: false,
            bits: 256,
        },
        patches,
    ); // -> [field_slot, index_bytes]
    bytecode.push(OpCode::SWAP.byte()); // SWAP -> [index_bytes, field_slot]
    bytecode.push(OpCode::CAT.byte());
    KeyOp::Hash.emit(bytecode, patches);

    match access.element_type {
        ValueType::Struct { fields, .. } => {
            emit_load_struct_value_from_slot(bytecode, fields, patches);
        }
        _ => {
            emit_syscall(bytecode, "System.Storage.GetContext");
            emit_syscall(bytecode, "System.Storage.Get");
            emit_coerce_storage_value(bytecode, access.element_type);
        }
    }
}

pub(crate) fn emit_store_struct_array_element(
    bytecode: &mut Vec<u8>,
    module: &ir::Module,
    state_index: usize,
    key_types: &[ValueType],
    access: StructArrayElementAccess<'_>,
    patches: &mut StoragePatches,
) {
    // Stack before: [value, index, keyN, ..., key0]
    emit_struct_field_slot(
        bytecode,
        module,
        state_index,
        key_types,
        access.field_keys,
        patches,
    );

    // Stack: [value, index, field_slot]
    bytecode.push(OpCode::SWAP.byte()); // SWAP -> [value, field_slot, index]
    emit_serialize_key(
        bytecode,
        &ValueType::Integer {
            signed: false,
            bits: 256,
        },
        patches,
    ); // -> [value, field_slot, index_bytes]
    bytecode.push(OpCode::SWAP.byte()); // SWAP -> [value, index_bytes, field_slot]
    bytecode.push(OpCode::CAT.byte());
    KeyOp::Hash.emit(bytecode, patches);

    match access.element_type {
        ValueType::Struct { fields, .. } => {
            bytecode.push(OpCode::SWAP.byte());
            emit_store_struct_value_to_slot(bytecode, fields, patches);
        }
        _ => {
            emit_syscall(bytecode, "System.Storage.GetContext");
            emit_syscall(bytecode, "System.Storage.Put");
        }
    }
}
