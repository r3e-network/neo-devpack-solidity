//! ContractManagement children execute their own script with the caller's
//! transaction, gas meter and exception stack. Retain a separate storage
//! overlay for each hash, including during a callback into a suspended caller.
use super::types::context::ManifestPermission;
use super::*;
use crate::neo::{parse_nef, MethodToken};
use std::mem;

type Overlay = HashMap<Vec<u8>, OverlayEntry>;

#[derive(Debug, Default)]
pub(crate) struct LinkedCalls {
    frames: Vec<Boundary>,
    overlays: HashMap<String, Overlay>,
    initial_id: Option<u32>,
}

#[derive(Debug)]
struct Boundary {
    depth: usize,
    caller: Option<Program>,
    overlays: HashMap<String, Overlay>,
    next_id: u32,
    logs: usize,
    notifications: usize,
    deploy_result: Option<StackItem>,
}

#[derive(Debug, Clone)]
struct Program {
    code: Vec<u8>,
    tokens: Vec<MethodToken>,
    hash: Vec<u8>,
    account: String,
    storage: Option<String>,
    offsets: HashMap<String, u32>,
    arities: HashMap<String, u16>,
    permissions: Option<Vec<ManifestPermission>>,
    fields: Vec<StackItem>,
}

impl ExecutionContext {
    fn exchange_program(&mut self, mut program: Program) -> Program {
        if let Some(account) = &self.storage_account {
            self.linked
                .overlays
                .insert(account.clone(), mem::take(&mut self.storage_overlay));
        }
        mem::swap(&mut self.bytecode, &mut program.code);
        mem::swap(&mut self.method_tokens, &mut program.tokens);
        mem::swap(&mut self.default_account_bytes, &mut program.hash);
        mem::swap(&mut self.default_account, &mut program.account);
        mem::swap(&mut self.storage_account, &mut program.storage);
        mem::swap(&mut self.self_method_offsets, &mut program.offsets);
        mem::swap(&mut self.self_method_arg_counts, &mut program.arities);
        mem::swap(&mut self.manifest_permissions, &mut program.permissions);
        mem::swap(&mut self.static_fields, &mut program.fields);
        if let Some(account) = &self.storage_account {
            self.storage_overlay = self.linked.overlays.remove(account).unwrap_or_default();
        }
        program
    }

    pub(crate) fn checkpoint_call(&mut self) {
        self.linked.frames.push(Boundary {
            depth: self.call_stack.len(),
            caller: None,
            overlays: self.linked.overlays.clone(),
            next_id: self.next_contract_id,
            logs: self.logs.len(),
            notifications: self.notifications.len(),
            deploy_result: None,
        });
    }

    fn restore_boundary(&mut self, frame: Boundary, failed: bool) -> Option<StackItem> {
        if let Some(program) = frame.caller {
            self.exchange_program(program);
        }
        if failed {
            self.linked.overlays = frame.overlays;
            self.rollback_children(frame.next_id);
            self.logs.truncate(frame.logs);
            self.notifications.truncate(frame.notifications);
        }
        frame.deploy_result
    }

    fn rollback_children(&mut self, id: u32) {
        if self.next_contract_id != id {
            self.contract_registry.retain(|_, value| value.id < id);
            self.next_contract_id = id;
        }
    }

    pub(crate) fn leave_contract(&mut self, failed: bool) -> Option<StackItem> {
        if self.linked.frames.last()?.depth != self.call_stack.len() + 1 {
            return None;
        }
        let frame = self.linked.frames.pop()?;
        self.restore_boundary(frame, failed)
    }

    pub(crate) fn reset_linked_calls(&mut self) {
        while let Some(frame) = self.linked.frames.pop() {
            self.restore_boundary(frame, true);
        }
        if let Some(id) = self.linked.initial_id.take() {
            self.rollback_children(id);
        }
        self.linked.overlays.clear();
    }

    pub(crate) fn commit_children(&mut self) {
        self.linked.initial_id = None;
    }

    pub(crate) fn take_child_storage(&mut self) -> Vec<(String, StorageOverlayEntries)> {
        self.linked
            .overlays
            .drain()
            .filter_map(|(account, entries)| {
                let changes: StorageOverlayEntries = entries
                    .into_iter()
                    .filter(|(_, entry)| entry.dirty)
                    .map(|(key, entry)| (key, entry.value))
                    .collect();
                (!changes.is_empty()).then_some((account, changes))
            })
            .collect()
    }

    // Only participate for NEFs produced by the linker. Preserve native
    // registry behavior for opaque payloads used by low-level unit tests.
    pub(crate) fn enter_linked_call(
        &mut self,
        hash: &[u8; 20],
        method: &str,
        params: &StackItem,
        flags: u8,
        resume: u32,
    ) -> Result<bool, RuntimeError> {
        let deploying =
            method == "deploy" && spec::native_contract_name(hash) == Some("ContractManagement");
        if !deploying
            && !self.contract_registry.contains_key(hash.as_slice())
            && !self
                .linked
                .frames
                .iter()
                .any(|f| f.caller.as_ref().is_some_and(|p| p.hash == hash))
        {
            return Ok(false);
        }
        let mut args = match params {
            StackItem::Array(items) => items.borrow().clone(),
            _ => return Ok(false),
        };
        if deploying && args.len() != 3 {
            return Ok(false);
        }
        let before = self.next_contract_id;
        let mut result = None;
        let mut manifest = None;
        let method = if deploying { "_deploy" } else { method };
        let program = if let Some(caller) = self
            .linked
            .frames
            .iter()
            .filter_map(|f| f.caller.as_ref())
            .find(|p| p.hash == hash)
        {
            let mut p = caller.clone();
            p.fields.clear();
            p
        } else {
            let (nef, abi) = if deploying {
                (
                    Self::stack_item_to_bytes(args[0].clone()),
                    Self::stack_item_to_bytes(args[1].clone()),
                )
            } else if let Some(state) = self.contract_registry.get(hash.as_slice()) {
                (state.nef.clone(), state.manifest.clone())
            } else {
                return Ok(false);
            };
            let Ok(image) = parse_nef(&nef) else {
                return Ok(false);
            };
            if !image.source.starts_with("creationCode:") {
                return Ok(false);
            }
            let abi_value: serde_json::Value =
                serde_json::from_slice(&abi).map_err(|e| RuntimeError::ExecutionError {
                    message: e.to_string(),
                })?;
            let target = if deploying {
                self.linked.initial_id.get_or_insert(before);
                let state = self.register_contract(nef, abi);
                result = Some(self.contract_to_stackitem(&state));
                args = vec![args[2].clone(), StackItem::Boolean(false)];
                state.hash
            } else {
                *hash
            };
            let account = crate::neo::format_uint160_hex_be(&target);
            let mut offsets = HashMap::new();
            let mut arities = HashMap::new();
            for entry in abi_value["abi"]["methods"].as_array().into_iter().flatten() {
                let (Some(name), Some(offset), Some(inputs)) = (
                    entry["name"].as_str(),
                    entry["offset"].as_u64(),
                    entry["parameters"].as_array(),
                ) else {
                    continue;
                };
                if name != method || inputs.len() == args.len() {
                    offsets.insert(name.to_string(), offset as u32);
                    arities.insert(name.to_string(), inputs.len() as u16);
                }
            }
            manifest = Some(abi_value);
            Program {
                code: image.script,
                tokens: image.tokens,
                hash: target.to_vec(),
                storage: Some(account.clone()),
                account,
                offsets,
                arities,
                permissions: None,
                fields: Vec::new(),
            }
        };
        let offset = program.offsets.get(method).copied().or_else(|| {
            if deploying {
                return None;
            }
            let fallback = program.offsets.get("fallback").copied()?;
            args.clear();
            Some(fallback)
        });
        let Some(offset) = offset else {
            if let Some(result) = result {
                self.push_stack(result)?;
                self.instruction_pointer = resume;
                return Ok(true);
            }
            return Err(RuntimeError::ExecutionError {
                message: format!("missing child method {method}"),
            });
        };
        self.push_call_frame(resume)?;
        self.checkpoint_call();
        let caller = self.exchange_program(program);
        if let Some(manifest) = manifest {
            self.set_manifest_permissions(&manifest);
        }
        if let Some(frame) = self.call_stack.last_mut() {
            frame.saved_call_flags = Some(self.active_call_flags);
            frame.msg_sender_override = Some(
                self.pending_prank
                    .take()
                    .or_else(|| self.sticky_prank.clone())
                    .unwrap_or_else(|| caller.hash.clone()),
            );
            frame.expect_revert_guard = self.expect_revert.take();
            frame.syscall_result_expected = true;
            frame.storage_snapshot = caller
                .storage
                .as_ref()
                .and_then(|key| self.linked.overlays.get(key).cloned());
        }
        if let Some(boundary) = self.linked.frames.last_mut() {
            boundary.caller = Some(caller);
            boundary.deploy_result = result;
            boundary.next_id = before;
        }
        self.active_call_flags &= flags;
        self.instruction_pointer = offset;
        for arg in args.into_iter().rev() {
            self.push_stack(arg)?;
        }
        Ok(true)
    }
}
