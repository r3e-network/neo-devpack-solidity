use super::*;
use crate::opcode::OpCode;

/// Output of [`emit_ir_function`]: the emitted bytes plus the call / token
/// patches the caller must still resolve against the full bytecode buffer.
type EmitIrOutput = Result<(Vec<u8>, Vec<CallPatch>, Vec<MethodTokenPatch>), String>;

pub(crate) fn emit_ir_function(
    function: &ir::Function,
    module: &ir::Module,
    nominal_arg_count: usize,
    storage_calls: StorageCalls,
    optimizer_level: u8,
    shared: &HashMap<&ir::Instruction, String>,
    callbacks: bool,
) -> EmitIrOutput {
    use std::{collections::HashMap, convert::TryFrom};

    let use_callt = storage_calls == StorageCalls::Tokens;
    let mut storage = StoragePatches {
        mode: storage_calls,
        calls: Vec::new(),
        tokens: Vec::new(),
    };
    let mut local = Vec::new();
    // INITSLOT's `args` operand is the number of evaluation-stack items the
    // method pops into its argument slots, which must equal the number of
    // arguments a conformant caller pushes — i.e. the NOMINAL parameter count.
    // On Neo N3 a struct argument is passed as a single `Array` StackItem (the
    // manifest declares it as one `Array` parameter) and the body reads its
    // fields with `LDARG; PICKITEM`, so it occupies exactly one arg slot.
    //
    // (Earlier, Task #106 set this to the FLATTENED struct-field count on the
    // theory that EVM-style callers push tuple fields individually. That is the
    // shape of the `abi.encodeCall` *byte payload*, not Neo's calling
    // convention — see `member_access.rs`/`abi_structs_notify.rs`, which build
    // that payload independently of these arg slots. Over-counting made
    // INITSLOT pop more items than the caller pushes: every external/public
    // function taking a struct parameter then underflowed the eval stack and
    // FAULTed on a real node. The in-tree simulator masked it by substituting
    // `Null` on an empty pop.)
    let arg_count = u8::try_from(nominal_arg_count).unwrap_or(u8::MAX);
    let local_count = u8::try_from(function.local_count).unwrap_or(u8::MAX);
    let constants = if optimizer_level >= 2 {
        repeated_integers(function, local_count)
    } else {
        Default::default()
    };
    let local_count = local_count + constants.len() as u8;
    if local_count > 0 || arg_count > 0 {
        local.push(OpCode::INITSLOT.byte());
        local.push(local_count);
        local.push(arg_count);
    }
    let mut call_patches: Vec<CallPatch> = Vec::new();
    // Initialize after INITSLOT, before the first label. Branches never
    // bypass initialization and a loop back-edge need not repeat it.
    for (value, slot) in &constants {
        // Keep hot constants in locals even when the initializer is
        // shared with other functions.
        let literal = ir::Instruction::PushLiteral(LiteralValue::Integer((*value).clone()));
        if let Some(target) = shared.get(&literal) {
            emit_shared_call(&mut local, &mut call_patches, target);
        } else {
            push_compact_integer(&mut local, value);
        }
        emit_store_local(&mut local, *slot);
    }
    let mut label_offsets: HashMap<usize, u32> = HashMap::new();
    let mut jump_patches: Vec<(usize, usize)> = Vec::new();
    let mut token_patches: Vec<MethodTokenPatch> = Vec::new();

    for block in &function.basic_blocks {
        for instruction in &block.instructions {
            if let ir::Instruction::PushLiteral(LiteralValue::Integer(value)) = instruction {
                if let Some(slot) = constants.get(value) {
                    emit_load_local(&mut local, *slot);
                    continue;
                }
            }
            if let Some(target) = shared.get(instruction) {
                emit_shared_call(&mut local, &mut call_patches, target);
                continue;
            }
            match instruction {
                ir::Instruction::Drop(_) => local.push(OpCode::DROP.byte()),
                ir::Instruction::LoadParameter(index) => emit_load_parameter(&mut local, *index),
                ir::Instruction::StoreParameter(index) => emit_store_parameter(&mut local, *index),
                ir::Instruction::PushLiteral(LiteralValue::Integer(value))
                    if optimizer_level >= 2 =>
                {
                    push_compact_integer(&mut local, value);
                }
                ir::Instruction::PushLiteral(literal) => {
                    push_literal_value(&mut local, literal);
                }
                ir::Instruction::WordEqual => local.push(OpCode::NUMEQUAL.byte()),
                ir::Instruction::BinaryOp(operator) => emit_binary_op(&mut local, *operator),
                ir::Instruction::Return | ir::Instruction::ReturnVoid => {
                    local.push(OpCode::RET.byte())
                }
                ir::Instruction::ReturnDefault(value_type) => {
                    append_default_value(&mut local, value_type);
                    local.push(OpCode::RET.byte());
                }
                ir::Instruction::LoadState(index) => emit_load_state(&mut local, module, *index),
                ir::Instruction::StoreState(index) => emit_store_state(&mut local, module, *index),
                ir::Instruction::LoadStorageDynamic => emit_load_storage_dynamic(&mut local),
                ir::Instruction::LoadLocal(index) => emit_load_local(&mut local, *index),
                ir::Instruction::StoreLocal(index) => emit_store_local(&mut local, *index),
                ir::Instruction::LoadMappingElement {
                    state_index,
                    key_types,
                } => emit_load_mapping(&mut local, module, *state_index, key_types, &mut storage),
                ir::Instruction::StoreMappingElement {
                    state_index,
                    key_types,
                } => emit_store_mapping(&mut local, module, *state_index, key_types, &mut storage),
                ir::Instruction::StoreArrayDeepCopy {
                    state_index,
                    key_types,
                } => emit_store_mapping_array_deep_copy(
                    &mut local,
                    module,
                    *state_index,
                    key_types,
                    &mut storage,
                ),
                ir::Instruction::StorageSlot {
                    state_index,
                    key_types,
                    field_keys,
                } => emit_struct_field_slot(
                    &mut local,
                    module,
                    *state_index,
                    key_types,
                    field_keys,
                    &mut storage,
                ),
                ir::Instruction::LoadStructField {
                    state_index,
                    key_types,
                    field_keys,
                    field_type,
                    ..
                } => emit_load_struct_field(
                    &mut local,
                    module,
                    *state_index,
                    key_types,
                    StructFieldAccess {
                        field_keys: field_keys.as_slice(),
                        ty: field_type,
                    },
                    &mut storage,
                ),
                ir::Instruction::StoreStructField {
                    state_index,
                    key_types,
                    field_keys,
                    field_type,
                    ..
                } => emit_store_struct_field(
                    &mut local,
                    module,
                    *state_index,
                    key_types,
                    StructFieldAccess {
                        field_keys: field_keys.as_slice(),
                        ty: field_type,
                    },
                    &mut storage,
                ),
                ir::Instruction::LoadStructArrayElement {
                    state_index,
                    key_types,
                    field_keys,
                    element_type,
                } => emit_load_struct_array_element(
                    &mut local,
                    module,
                    *state_index,
                    key_types,
                    StructArrayElementAccess {
                        field_keys: field_keys.as_slice(),
                        element_type,
                    },
                    &mut storage,
                ),
                ir::Instruction::StoreStructArrayElement {
                    state_index,
                    key_types,
                    field_keys,
                    element_type,
                } => emit_store_struct_array_element(
                    &mut local,
                    module,
                    *state_index,
                    key_types,
                    StructArrayElementAccess {
                        field_keys: field_keys.as_slice(),
                        element_type,
                    },
                    &mut storage,
                ),
                ir::Instruction::LoadStructFieldMappingElement {
                    state_index,
                    key_types,
                    field_keys,
                    trailing_key_types,
                    value_type,
                } => {
                    let slot = StructFieldMappingSlot {
                        module,
                        state_index: *state_index,
                        key_types,
                        field_keys: field_keys.as_slice(),
                        trailing_key_types,
                    };
                    emit_load_struct_field_mapping_element(
                        &mut local,
                        &slot,
                        value_type,
                        &mut storage,
                    )
                }
                ir::Instruction::StoreStructFieldMappingElement {
                    state_index,
                    key_types,
                    field_keys,
                    trailing_key_types,
                } => {
                    let slot = StructFieldMappingSlot {
                        module,
                        state_index: *state_index,
                        key_types,
                        field_keys: field_keys.as_slice(),
                        trailing_key_types,
                    };
                    emit_store_struct_field_mapping_element(&mut local, &slot, &mut storage)
                }
                ir::Instruction::LoadRuntimeValue(value) => {
                    emit_load_runtime_value(&mut local, value, use_callt, &mut token_patches)
                }
                ir::Instruction::GetSize => local.push(OpCode::SIZE.byte()),
                ir::Instruction::CallBuiltin { builtin, arg_count } => {
                    let sync = callbacks && callbacks::outgoing(builtin);
                    if sync {
                        callbacks::call(&mut local, &mut call_patches, callbacks::PUBLISH);
                    }
                    emit_builtin_call(
                        &mut local,
                        builtin,
                        *arg_count,
                        use_callt,
                        &mut token_patches,
                        &mut call_patches,
                    );
                    if sync {
                        callbacks::call(&mut local, &mut call_patches, callbacks::REFRESH);
                    }
                }
                ir::Instruction::CallFunction { name, arg_count } => {
                    // NeoVM's `INITSLOT` assigns argument slots by popping values from the
                    // evaluation stack in order, meaning the callee sees the last-pushed value
                    // as `arg0`. Solidity evaluates arguments left-to-right, so call sites push
                    // `arg0, arg1, ...` onto the stack. Before calling, reverse the argument
                    // segment so that `arg0` is on top and parameters arrive in the expected
                    // order inside the callee.
                    if *arg_count > 1 {
                        push_integer_bigint(&mut local, &BigInt::from(*arg_count));
                        local.push(OpCode::REVERSEN.byte());
                    }
                    // NeoVM CALL_L uses a 4-byte signed offset relative to the
                    // beginning of the CALL_L instruction. We always use the
                    // wide form for simplicity.
                    local.push(OpCode::CALL_L.byte());
                    let patch_pos = local.len();
                    local.extend_from_slice(&[0, 0, 0, 0]);
                    call_patches.push(CallPatch {
                        position: patch_pos,
                        target: name.clone(),
                        kind: CallPatchKind::CallRelative,
                    });
                }
                ir::Instruction::PushFunctionOffset { name } => {
                    // Task #186 — push the target function as a code POINTER via
                    // PUSHA (a signed offset relative to the PUSHA opcode, fixed
                    // up after all methods are emitted), which `CALLA` consumes.
                    // Real NeoVM `CALLA` requires a `Pointer` produced by `PUSHA`;
                    // the previous `PUSHINT32` pushed a bare Integer that faults
                    // on-chain ("not a Pointer"), even though the local runtime —
                    // which models CALLA as popping an integer position — masked it.
                    local.push(OpCode::PUSHA.byte());
                    let patch_pos = local.len();
                    local.extend_from_slice(&[0, 0, 0, 0]);
                    call_patches.push(CallPatch {
                        position: patch_pos,
                        target: name.clone(),
                        kind: CallPatchKind::AbsoluteOffset,
                    });
                }
                ir::Instruction::CallIndirect { arg_count, .. } => {
                    // Task #186 — indirect call through an internal function-
                    // pointer value.
                    //
                    // IR-layer convention: emit `PushFunctionOffset` FIRST,
                    // then the N argument expressions left-to-right. The stack
                    // going into this instruction is therefore:
                    //     [..., target, arg0, arg1, ..., argN-1]
                    // (argN-1 on top).
                    //
                    // NeoVM `INITSLOT` binds arg0 = first popped = top-of-stack,
                    // so the callee needs `arg0` on top after CALLA consumes
                    // `target`. REVERSEN(arg_count + 1) flips the window to:
                    //     [..., argN-1, ..., arg1, arg0, target]
                    // CALLA then pops `target` and jumps, leaving:
                    //     [..., argN-1, ..., arg1, arg0]
                    // which INITSLOT pops into slot 0 = arg0, slot 1 = arg1, ...
                    if *arg_count >= 1 {
                        push_integer_bigint(&mut local, &BigInt::from(*arg_count + 1));
                        local.push(OpCode::REVERSEN.byte());
                    }
                    local.push(OpCode::CALLA.byte());
                }
                ir::Instruction::EmitEvent {
                    event_index,
                    arg_count,
                } => emit_event(&mut local, module, *event_index, *arg_count),
                ir::Instruction::EmitEventByName { name, arg_count } => {
                    emit_event_by_name(&mut local, name, *arg_count)
                }
                ir::Instruction::Convert { target } => emit_convert(&mut local, *target),
                ir::Instruction::IsType { target } => emit_is_type(&mut local, *target),
                ir::Instruction::NewMap => local.push(OpCode::NEWMAP.byte()),
                ir::Instruction::AbiInteger { width, sign_extend } => {
                    emit_abi_field(&mut local, *width, true, *sign_extend)?;
                }
                ir::Instruction::AbiFixedBytes(width) => {
                    emit_abi_field(&mut local, *width, false, false)?;
                }
                ir::Instruction::NewBuffer => emit_new_buffer(&mut local),
                ir::Instruction::NewArray { .. } => emit_new_array(&mut local),
                ir::Instruction::LoadReturnData => local.push(OpCode::LDSFLD3.byte()),
                ir::Instruction::StoreReturnData => local.push(OpCode::STSFLD3.byte()),
                ir::Instruction::LoadTransientMap => local.push(OpCode::LDSFLD0.byte()),
                ir::Instruction::NativeModPow => local.push(OpCode::MODPOW.byte()),
                ir::Instruction::NativeModMul => local.push(OpCode::MODMUL.byte()),
                ir::Instruction::ContractCode { name, .. }
                | ir::Instruction::Create2 { name, .. }
                | ir::Instruction::PredictAddress { name, .. }
                | ir::Instruction::Instantiate { name, .. } => {
                    return Err(format!("unlinked child contract '{name}'"));
                }
                ir::Instruction::LoadFactorySender => {
                    local.extend([
                        OpCode::LDSFLD6.byte(),
                        OpCode::DUP.byte(),
                        OpCode::ISNULL.byte(),
                    ]);
                    let jump = local.len();
                    local.push(OpCode::JMPIFNOT_L.byte());
                    local.extend_from_slice(&[0; 4]);
                    local.push(OpCode::DROP.byte());
                    emit_load_runtime_value(
                        &mut local,
                        &ir::RuntimeValue::MsgSender,
                        use_callt,
                        &mut token_patches,
                    );
                    let delta = (local.len() - jump) as i32;
                    local[jump + 1..jump + 5].copy_from_slice(&delta.to_le_bytes());
                }
                ir::Instruction::LoadDeploymentFlag => local.push(OpCode::LDSFLD4.byte()),
                ir::Instruction::LoadYulArrays => local.push(OpCode::LDSFLD2.byte()),
                ir::Instruction::Pack => local.push(OpCode::PACK.byte()),
                ir::Instruction::ArrayGet => emit_array_get(&mut local),
                ir::Instruction::ArraySet => emit_array_set(&mut local),
                ir::Instruction::HasKey => local.push(OpCode::HASKEY.byte()),
                ir::Instruction::MemCpy => {
                    local.push(OpCode::MEMCPY.byte());
                }
                ir::Instruction::Substr => {
                    local.push(OpCode::SUBSTR.byte());
                }
                ir::Instruction::ArrayPop => {
                    local.extend([OpCode::POPITEM.byte(), OpCode::DROP.byte()]);
                }
                ir::Instruction::ReverseItems => {
                    local.push(OpCode::REVERSEITEMS.byte());
                }
                ir::Instruction::BitwiseNot => {
                    local.push(OpCode::INVERT.byte());
                }
                ir::Instruction::LogicalNot => {
                    local.push(OpCode::NOT.byte()); // NOT (logical boolean negation)
                }
                ir::Instruction::Try { catch_target } => {
                    // NeoVM TRY_L uses 4-byte signed offsets (catch, finally) relative to
                    // the beginning of the TRY_L instruction. We always emit the wide form
                    // and omit `finally` (offset = 0).
                    local.push(OpCode::TRY_L.byte());
                    let position = local.len();
                    local.extend_from_slice(&[0, 0, 0, 0]); // catch offset placeholder
                    jump_patches.push((position, *catch_target));
                    local.extend_from_slice(&[0, 0, 0, 0]); // finally offset (absent)
                }
                ir::Instruction::EndTry { target } => {
                    // NeoVM ENDTRY_L uses a 4-byte signed offset relative to the beginning
                    // of the ENDTRY_L instruction. We always emit the wide form.
                    local.push(OpCode::ENDTRY_L.byte());
                    let position = local.len();
                    local.extend_from_slice(&[0, 0, 0, 0]);
                    jump_patches.push((position, *target));
                }
                ir::Instruction::Jump { target } => {
                    // NeoVM JMP_L uses a 4-byte signed offset relative to the
                    // beginning of the JMP_L instruction. Shorten after layout.
                    local.push(OpCode::JMP_L.byte());
                    let position = local.len();
                    local.extend_from_slice(&[0, 0, 0, 0]);
                    jump_patches.push((position, *target));
                }
                ir::Instruction::JumpIf { target } => {
                    // IR JumpIf branches when the condition is false.
                    // NeoVM JMPIFNOT_L uses a 4-byte signed offset relative to the
                    // beginning of the JMPIFNOT_L instruction.
                    local.push(OpCode::JMPIFNOT_L.byte());
                    let position = local.len();
                    local.extend_from_slice(&[0, 0, 0, 0]);
                    jump_patches.push((position, *target));
                }
                ir::Instruction::Label(label) => {
                    label_offsets.insert(*label, local.len() as u32);
                }
                ir::Instruction::AbortMsg => {
                    local.push(OpCode::ABORTMSG.byte());
                }
                ir::Instruction::Abort => {
                    local.push(OpCode::ABORT.byte());
                }
                ir::Instruction::Throw => {
                    local.push(OpCode::THROW.byte());
                }
                ir::Instruction::Depth => local.push(OpCode::DEPTH.byte()),
                ir::Instruction::Dup => {
                    local.push(OpCode::DUP.byte());
                }
                ir::Instruction::Swap => {
                    local.push(OpCode::SWAP.byte());
                }
            }
        }
    }

    call_patches.extend(storage.calls);
    token_patches.extend(storage.tokens);
    // Select short local branches against the original offsets. Removing
    // bytes between a branch and its target can only reduce the distance.
    // Never scan the payload of a literal for opcodes.
    let mut shortened = Vec::new();
    if optimizer_level >= 2 {
        for &(position, label) in &jump_patches {
            let Some(&target) = label_offsets.get(&label) else {
                continue;
            };
            let opcode = local[position - 1];
            if (opcode == OpCode::JMP_L.byte() || opcode == OpCode::JMPIFNOT_L.byte())
                && i8::try_from(i64::from(target) - (position - 1) as i64).is_ok()
            {
                shortened.push(position);
            }
        }
    }
    let relocate = |offset: usize| offset - 3 * shortened.partition_point(|&p| p < offset);
    for (position, label) in jump_patches {
        // M-BC1 fix — guard against an unresolved label or an out-of-range
        // patch position. An unresolved label previously fell through to
        // `local.len()` silently (turning the jump into a jump-to-RET); an
        // out-of-range `position` (possible if the dead-code pruner removed a
        // label but left its jump operand) would panic the slice write. Both
        // are compiler-internal bugs; surface them as a hard error instead.
        let Some(&target) = label_offsets.get(&label) else {
            return Err(format!(
                "bytecode emission: jump target label {label} unresolved                  (dead-code pruner likely removed it)"
            ));
        };
        if position + 4 > local.len() {
            return Err(format!(
                "bytecode emission: jump patch position {position} out of                  range (local len {})",
                local.len()
            ));
        }
        let relative = relocate(target as usize) as i64 - relocate(position - 1) as i64;
        if shortened.binary_search(&position).is_ok() {
            local[position - 1] = if local[position - 1] == OpCode::JMP_L.byte() {
                OpCode::JMP.byte()
            } else {
                OpCode::JMPIFNOT.byte()
            };
            local[position] = i8::try_from(relative).map_err(|_| "short jump exceeds i8")? as u8;
        } else {
            let delta = i32::try_from(relative).map_err(|_| "long jump exceeds i32")?;
            local[position..position + 4].copy_from_slice(&delta.to_le_bytes());
        }
    }

    if !shortened.is_empty() {
        for patch in &mut call_patches {
            patch.position = relocate(patch.position);
        }
        for patch in &mut token_patches {
            patch.position = relocate(patch.position);
        }
        let mut start = 0;
        let mut compact = Vec::with_capacity(relocate(local.len()));
        for operand in shortened {
            compact.extend_from_slice(&local[start..=operand]);
            start = operand + 4;
        }
        compact.extend_from_slice(&local[start..]);
        local = compact;
    }

    Ok((local, call_patches, token_patches))
}

/// Emit common limb masks and powers in at most six bytes. Always shift
/// -1 for bit 255: +1 << 255 would fault on NeoVM before INVERT executes.
fn push_compact_integer(out: &mut Vec<u8>, value: &BigInt) {
    let bits = value.bits();
    if (64..=256).contains(&bits) {
        let power = BigInt::from(1) << (bits - 1);
        let mask = bits < 256 && value == &((&power << 1usize) - 1);
        if mask || value == &power || value == &(-power) {
            let negative = mask || bits == 256 || value < &BigInt::from(0);
            out.push(
                if negative {
                    OpCode::PUSHM1
                } else {
                    OpCode::PUSH1
                }
                .byte(),
            );
            push_integer_bigint(out, &BigInt::from(if mask { bits } else { bits - 1 }));
            out.push(OpCode::SHL.byte());
            if mask {
                out.push(OpCode::INVERT.byte());
            }
            return;
        }
    }
    push_integer_bigint(out, value);
}

/// The software uint256 operations repeat large limb masks. Reserve a
/// bounded number of spare frame slots for immutable integers only. Count
/// after IR optimization, and break savings ties by value for reproducible
/// scripts. Never spill an existing local or change the method's arity.
fn repeated_integers(
    function: &ir::Function,
    locals: u8,
) -> std::collections::BTreeMap<&BigInt, usize> {
    let limit = usize::from(u8::MAX - locals).min(8);
    if limit == 0 {
        return Default::default();
    }
    let mut counts = std::collections::BTreeMap::<&BigInt, usize>::new();
    for instruction in function.basic_blocks.iter().flat_map(|b| &b.instructions) {
        if let ir::Instruction::PushLiteral(LiteralValue::Integer(value)) = instruction {
            if value.bits() >= 64 {
                *counts.entry(value).or_default() += 1;
            }
        }
    }
    let mut candidates = Vec::new();
    for (value, count) in counts {
        if count < 4 {
            continue;
        }
        // Include both the initial push/store and generic two-byte loads.
        let mut encoded = Vec::new();
        push_compact_integer(&mut encoded, value);
        let saved = (count * encoded.len()).saturating_sub(encoded.len() + 2 + 2 * count);
        if saved >= 32 {
            candidates.push((std::cmp::Reverse(saved), value));
        }
    }
    candidates.sort_unstable();
    candidates
        .into_iter()
        .take(limit)
        .enumerate()
        .map(|(i, (_, value))| (value, usize::from(locals) + i))
        .collect()
}

pub(crate) fn append_default_value(bytecode: &mut Vec<u8>, value_type: &ValueType) {
    match value_type {
        ValueType::Integer { .. } => bytecode.push(OpCode::PUSH0.byte()),
        // Solidity booleans are represented as 0/1 values on the stack. Use PUSH0 for the
        // default `false` to match numeric/ABI semantics.
        ValueType::Boolean => bytecode.push(OpCode::PUSH0.byte()),
        ValueType::String => push_data(bytecode, &[]),
        ValueType::Address => push_data(bytecode, &[0u8; 20]),
        ValueType::ByteArray { fixed_len } => {
            if let Some(len) = fixed_len {
                let zeros = vec![0u8; *len as usize];
                push_data(bytecode, &zeros);
            } else {
                push_data(bytecode, &[]);
            }
        }
        ValueType::Array(_) => bytecode.push(OpCode::NEWARRAY0.byte()),
        ValueType::Mapping { .. } => bytecode.push(OpCode::NEWMAP.byte()),
        ValueType::Struct { .. } => bytecode.push(OpCode::NEWSTRUCT0.byte()),
        ValueType::Any => bytecode.push(OpCode::PUSHNULL.byte()),
    }
}

pub(crate) fn emit_shared_call(code: &mut Vec<u8>, patches: &mut Vec<CallPatch>, target: &str) {
    code.push(OpCode::CALL_L.byte());
    patches.push(CallPatch {
        position: code.len(),
        target: target.to_owned(),
        kind: CallPatchKind::CallRelative,
    });
    code.extend_from_slice(&[0; 4]);
}

/// Only operations that consume their operands directly from the evaluation
/// stack are eligible. None may access a caller local, jump out of the
/// operation, or depend on a particular instruction pointer.
fn shareable(op: &ir::Instruction, use_callt: bool) -> bool {
    use ir::Instruction::{
        LoadMappingElement, LoadRuntimeValue, LoadState, LoadStructArrayElement, LoadStructField,
        LoadStructFieldMappingElement, PushLiteral, StorageSlot, StoreArrayDeepCopy,
        StoreMappingElement, StoreState, StoreStructArrayElement, StoreStructField,
        StoreStructFieldMappingElement,
    };
    // Dynamic native calls embed a method name, contract hash and syscall.
    // CALLT already reduces these to a three-byte token instruction.
    if let ir::Instruction::CallBuiltin { builtin, .. } = op {
        return !use_callt
            && matches!(
                builtin,
                ir::BuiltinCall::Keccak256
                    | ir::BuiltinCall::NativeCall {
                        contract: ir::NativeContract::CryptoLib | ir::NativeContract::StdLib,
                        ..
                    }
            );
    }
    if let PushLiteral(LiteralValue::Integer(value)) = op {
        if value.bits() < 64 {
            return false;
        }
        let mut encoded = Vec::new();
        push_compact_integer(&mut encoded, value);
        // Two five-byte calls and the helper RET must cost less than
        // a second copy of the compact literal.
        return encoded.len() >= 12;
    }
    if let PushLiteral(
        LiteralValue::ByteArray(bytes) | LiteralValue::String(bytes) | LiteralValue::Address(bytes),
    ) = op
    {
        // A shared 20-byte literal saves six bytes even at two uses.
        return bytes.len() >= 20;
    }
    matches!(
        op,
        ir::Instruction::AbiInteger { .. }
            | ir::Instruction::AbiFixedBytes(_)
            | ir::Instruction::LoadFactorySender
            | LoadRuntimeValue(ir::RuntimeValue::MsgSender)
            | LoadState(_)
            | StoreState(_)
            | LoadMappingElement { .. }
            | StoreMappingElement { .. }
            | StoreArrayDeepCopy { .. }
            | StorageSlot { .. }
            | LoadStructField { .. }
            | StoreStructField { .. }
            | LoadStructArrayElement { .. }
            | StoreStructArrayElement { .. }
            | LoadStructFieldMappingElement { .. }
            | StoreStructFieldMappingElement { .. }
    )
}

/// Share repeated storage accesses, native calls, sender resolution and large immutable
/// literals. CALL_L without INITSLOT shares the evaluation stack, so
/// each outlined operation preserves its exact input/output order. Assign
/// names in second-occurrence order, independent of HashMap iteration.
pub(crate) fn shared_stack_operations(
    module: &ir::Module,
    use_callt: bool,
) -> (HashMap<&ir::Instruction, String>, Vec<ir::Function>) {
    let mut seen = std::collections::HashSet::new();
    let mut names = HashMap::new();
    let mut helpers = Vec::new();
    for op in module
        .functions
        .iter()
        .flat_map(|f| &f.basic_blocks)
        .flat_map(|b| &b.instructions)
    {
        if !shareable(op, use_callt) || seen.insert(op) || names.contains_key(op) {
            continue;
        }
        let name = format!("#stack:{}", helpers.len());
        names.insert(op, name.clone());
        helpers.push(ir::Function {
            name,
            kind: ir::FunctionKind::Regular,
            parameters: vec![],
            returns: vec![],
            basic_blocks: vec![ir::BasicBlock {
                instructions: vec![op.clone(), ir::Instruction::Return],
            }],
            local_count: 0,
        });
    }
    (names, helpers)
}
