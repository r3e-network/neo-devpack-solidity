use super::*;

mod state;
pub(crate) use state::*;
mod mapping;
pub(crate) use mapping::*;
mod structs;
pub(crate) use structs::*;
mod dynamic;
pub(crate) use dynamic::*;

// Repeated storage paths otherwise embed a complete dynamic invocation of
// StdLib.serialize and CryptoLib.keccak256 for each key and struct field.
// Keep the token path unchanged and share only the stack-only native call.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum StorageCalls {
    Tokens,
    Inline,
    Shared,
}

impl StorageCalls {
    pub(crate) fn select(module: &ir::Module, level: u8, use_callt: bool) -> Self {
        if use_callt {
            return Self::Tokens;
        }
        if level < 2 {
            return Self::Inline;
        }
        // Identical accesses are already factored by shared_stack_operations.
        // Require at least two distinct instructions with a dynamic key.
        let mut first = None;
        for op in module
            .functions
            .iter()
            .flat_map(|f| &f.basic_blocks)
            .flat_map(|b| &b.instructions)
        {
            use ir::Instruction::{
                LoadMappingElement, LoadStructArrayElement, LoadStructField,
                LoadStructFieldMappingElement, StorageSlot, StoreArrayDeepCopy,
                StoreMappingElement, StoreStructArrayElement, StoreStructField,
                StoreStructFieldMappingElement,
            };
            let keys = match op {
                LoadMappingElement { key_types, .. }
                | StoreMappingElement { key_types, .. }
                | LoadStructField { key_types, .. }
                | StoreStructField { key_types, .. }
                | StorageSlot { key_types, .. }
                | StoreArrayDeepCopy { key_types, .. }
                | LoadStructFieldMappingElement { key_types, .. }
                | StoreStructFieldMappingElement { key_types, .. }
                | LoadStructArrayElement { key_types, .. }
                | StoreStructArrayElement { key_types, .. } => key_types,
                _ => continue,
            };
            if !keys.is_empty() && *first.get_or_insert(op) != op {
                return Self::Shared;
            }
        }
        Self::Inline
    }
}

pub(crate) struct StoragePatches {
    pub(crate) mode: StorageCalls,
    pub(crate) calls: Vec<CallPatch>,
    pub(crate) tokens: Vec<MethodTokenPatch>,
}

#[derive(Clone, Copy)]
pub(crate) enum KeyOp {
    Serialize,
    Hash,
}

impl KeyOp {
    fn info(self) -> (&'static str, ir::NativeContract, &'static str) {
        match self {
            Self::Serialize => ("#key:serialize", ir::NativeContract::StdLib, "serialize"),
            Self::Hash => ("#key:hash", ir::NativeContract::CryptoLib, "keccak256"),
        }
    }

    pub(crate) fn emit(self, code: &mut Vec<u8>, patches: &mut StoragePatches) {
        let (name, contract, method) = self.info();
        if patches.mode == StorageCalls::Shared {
            emit_shared_call(code, &mut patches.calls, name);
        } else {
            emit_native_contract_call(
                code,
                contract,
                method,
                1,
                patches.mode == StorageCalls::Tokens,
                &mut patches.tokens,
            );
        }
    }

    pub(crate) fn helpers(
        code: &mut Vec<u8>,
        offsets: &mut HashMap<String, u32>,
        calls: &[CallPatch],
    ) {
        for op in [Self::Serialize, Self::Hash] {
            let (name, contract, method) = op.info();
            if calls.iter().any(|p| p.target == name) {
                offsets.insert(name.into(), code.len() as u32);
                emit_native_contract_call(code, contract, method, 1, false, &mut Vec::new());
                code.push(crate::opcode::OpCode::RET.byte());
            }
        }
    }
}
