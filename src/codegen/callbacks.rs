//! Share transient maps across synchronous Neo contract callbacks.
//!
//! Neo static slots survive CALL_L but System.Contract.Call starts a new
//! execution context, even on reentry. Publish the two maps just before an
//! outgoing call, reload them on success and delete the temporary record
//! when the outer invocation returns. Faulted frames roll back with Neo
//! storage. Separate top-level calls still start with fresh maps.
use super::*;
use crate::opcode::OpCode;

// Ordinary Solidity storage keys are 32 bytes. Reserve a distinct length.
const KEY: &[u8] = b"\xffneo-solidity:callback:v1";
const ENTER: &str = "#callback.enter";
const SAVE: &str = "#callback.save";
const RETURN: &str = "#callback.return";
const RESTORE: &str = "#callback.unpack";
const EMPTY: &str = "#callback.empty";
const EXIT: &str = "#callback.exit";
pub(super) const PUBLISH: &str = "#callback.publish";
pub(super) const REFRESH: &str = "#callback.refresh";

pub(super) fn outgoing(builtin: &ir::BuiltinCall) -> bool {
    use ir::BuiltinCall::{
        ContractCall, ContractCallWithFlags, DeployContract, NativeCall, Syscall,
    };
    match builtin {
        ContractCall | ContractCallWithFlags | DeployContract => true,
        Syscall(name) => name == "System.Contract.Call",
        NativeCall { contract, method } => matches!(
            (contract, method.as_str()),
            (
                ir::NativeContract::Gas | ir::NativeContract::Neo,
                "transfer"
            ) | (ir::NativeContract::ContractManagement, "deploy" | "update")
        ),
        _ => false,
    }
}

pub(crate) fn shares_transient_state(module: &ir::Module) -> bool {
    let mut state = module.state_variables.iter().any(|v| v.is_transient);
    let mut calls = false;
    for op in module
        .functions
        .iter()
        .flat_map(|f| &f.basic_blocks)
        .flat_map(|b| &b.instructions)
    {
        match op {
            ir::Instruction::LoadTransientMap => state = true,
            ir::Instruction::CallBuiltin { builtin, .. } if outgoing(builtin) => calls = true,
            _ => {}
        }
        if state && calls {
            return true;
        }
    }
    false
}

fn branch(code: &mut Vec<u8>, patches: &mut Vec<CallPatch>, opcode: OpCode, target: &str) {
    code.push(opcode.byte());
    patches.push(CallPatch {
        position: code.len(),
        target: target.into(),
        kind: CallPatchKind::CallRelative,
    });
    code.extend_from_slice(&[0; 4]);
}

pub(super) fn call(code: &mut Vec<u8>, patches: &mut Vec<CallPatch>, target: &str) {
    branch(code, patches, OpCode::CALL_L, target);
}

// CALL_L shares the evaluation stack. Arguments are consumed by the body,
// and the exit helper leaves its result untouched. Internal calls target
// the body directly, so only the manifest entry owns the lifetime.
pub(super) fn wrapper(code: &mut Vec<u8>, patches: &mut Vec<CallPatch>, body: &str) {
    call(code, patches, ENTER);
    call(code, patches, body);
    branch(code, patches, OpCode::JMP_L, EXIT);
}

fn storage(code: &mut Vec<u8>, method: &str) {
    push_data(code, KEY);
    emit_syscall(code, "System.Storage.GetContext");
    emit_syscall(code, method);
}

fn writable(code: &mut Vec<u8>, patches: &mut Vec<CallPatch>) {
    emit_syscall(code, "System.Contract.GetCallFlags");
    code.extend([OpCode::PUSH2.byte(), OpCode::AND.byte()]);
    branch(code, patches, OpCode::JMPIFNOT_L, RETURN);
}

pub(super) fn helpers(
    code: &mut Vec<u8>,
    offsets: &mut HashMap<String, u32>,
    patches: &mut Vec<CallPatch>,
    tokens: &mut Vec<MethodTokenPatch>,
    callt: bool,
) {
    use OpCode::{
        DROP, DUP, ISNULL, JMPIFNOT_L, JMPIF_L, JMP_L, LDSFLD0, LDSFLD1, LDSFLD5, PACK, PUSH2,
        PUSHF, PUSHT, RET, STSFLD0, STSFLD1, STSFLD5, UNPACK,
    };
    // Slot 5 is Null on a fresh entry, false on an outer frame which
    // published state, and true on a callback that inherited state.
    offsets.insert(ENTER.into(), code.len() as u32);
    storage(code, "System.Storage.Get");
    code.extend([DUP.byte(), ISNULL.byte()]);
    branch(code, patches, JMPIF_L, EMPTY);
    code.extend([PUSHT.byte(), STSFLD5.byte()]);
    branch(code, patches, JMP_L, RESTORE);

    offsets.insert(REFRESH.into(), code.len() as u32);
    writable(code, patches);
    storage(code, "System.Storage.Get");
    offsets.insert(RESTORE.into(), code.len() as u32);
    emit_native_contract_call(
        code,
        ir::NativeContract::StdLib,
        "deserialize",
        1,
        callt,
        tokens,
    );
    code.extend([
        UNPACK.byte(),
        DROP.byte(),
        STSFLD1.byte(),
        STSFLD0.byte(),
        RET.byte(),
    ]);

    offsets.insert(EMPTY.into(), code.len() as u32);
    code.push(DROP.byte());
    offsets.insert(RETURN.into(), code.len() as u32);
    code.push(RET.byte());

    offsets.insert(EXIT.into(), code.len() as u32);
    writable(code, patches);
    code.extend([LDSFLD5.byte(), ISNULL.byte()]);
    branch(code, patches, JMPIF_L, RETURN);
    code.push(LDSFLD5.byte());
    branch(code, patches, JMPIF_L, SAVE);
    storage(code, "System.Storage.Delete");
    code.push(RET.byte());

    offsets.insert(PUBLISH.into(), code.len() as u32);
    writable(code, patches);
    code.extend([LDSFLD5.byte(), ISNULL.byte()]);
    branch(code, patches, JMPIFNOT_L, SAVE);
    code.extend([PUSHF.byte(), STSFLD5.byte()]);
    offsets.insert(SAVE.into(), code.len() as u32);
    code.extend([LDSFLD0.byte(), LDSFLD1.byte(), PUSH2.byte(), PACK.byte()]);
    emit_native_contract_call(
        code,
        ir::NativeContract::StdLib,
        "serialize",
        1,
        callt,
        tokens,
    );
    storage(code, "System.Storage.Put");
    code.push(RET.byte());
}
