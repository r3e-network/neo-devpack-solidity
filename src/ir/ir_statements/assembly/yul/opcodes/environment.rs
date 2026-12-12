use super::*;

/// Task #201 — lower a yul environment/block/tx accessor to the matching Neo N3
/// syscall or native call. Mirrors the high-level lowerings in
/// `src/ir/ir_expressions/member_access/runtime_values.rs` so yul and Solidity
/// stay consistent. The value is left on the NeoVM stack.
pub(crate) fn lower_yul_env_call(
    call: &solang_parser::pt::YulFunctionCall,
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> bool {
    let name = call.id.name.as_str();
    // All env accessors are nullary except blockhash(uint) / balance(addr) /
    // extcodesize(addr) / extcodecopy(addr, dst, len) / extcodehash(addr).
    let expected = match name {
        "blockhash" | "balance" | "extcodesize" | "extcodehash" => 1,
        "extcodecopy" => 3,
        _ => 0,
    };
    if call.arguments.len() != expected {
        return false;
    }
    // Lower any arguments first (in declaration order).
    for arg in &call.arguments {
        if !lower_yul_expression(arg, state, ctx, instructions) {
            return false;
        }
    }
    match name {
        "number" => instructions.push(Instruction::LoadRuntimeValue(RuntimeValue::BlockNumber)),
        "timestamp" => {
            instructions.push(Instruction::LoadRuntimeValue(RuntimeValue::BlockTimestamp))
        }
        "origin" => instructions.push(Instruction::LoadRuntimeValue(RuntimeValue::TxOrigin)),
        "gas" => instructions.push(Instruction::CallBuiltin {
            builtin: BuiltinCall::Syscall("System.Runtime.GasLeft".to_string()),
            arg_count: 0,
        }),
        "gasprice" | "basefee" | "blobbasefee" => instructions.push(Instruction::CallBuiltin {
            builtin: BuiltinCall::NativeCall {
                contract: NativeContract::Policy,
                method: "getFeePerByte".to_string(),
            },
            arg_count: 0,
        }),
        "gaslimit" => instructions.push(Instruction::CallBuiltin {
            builtin: BuiltinCall::NativeCall {
                contract: NativeContract::Policy,
                method: "getExecFeeFactor".to_string(),
            },
            arg_count: 0,
        }),
        "chainid" => instructions.push(Instruction::CallBuiltin {
            builtin: BuiltinCall::Syscall("System.Runtime.GetNetwork".to_string()),
            arg_count: 0,
        }),
        "coinbase" => {
            // dBFT has no PoW miner; return address(0) (20 zero bytes).
            instructions.push(Instruction::PushLiteral(LiteralValue::ByteArray(vec![
                0u8;
                20
            ])));
        }
        "difficulty" | "prevrandao" => instructions.push(Instruction::CallBuiltin {
            builtin: BuiltinCall::Syscall("System.Runtime.GetRandom".to_string()),
            arg_count: 0,
        }),
        "blockhash" => {
            emit_block_hash(ctx, instructions);
            // Numeric Yul words are big-endian. Copy before reversing so
            // the value returned by Ledger stays untouched.
            instructions.extend([
                Instruction::PushLiteral(LiteralValue::int(0)),
                Instruction::PushLiteral(LiteralValue::int(32)),
                Instruction::Substr,
            ]);
            reverse_word(instructions);
        }
        "selfbalance" => {
            // selfbalance() = address(this).balance. Neo has no `address(this)`
            // intrinsic that yields the executing contract's own hash directly,
            // but GetContractScriptHash via ContractManagement is overkill.
            // The simplest conformant lowering: push the contract's own script
            // hash (GetCallingScriptHash is wrong for self; use the entry
            // script hash which IS the executing contract at top-level calls,
            // and the calling script hash for internal calls — but for
            // selfbalance the contract is always the current context).
            // Neo N3 exposes the current contract hash via
            // `System.Runtime.GetExecutingScriptHash`.
            instructions.push(Instruction::CallBuiltin {
                builtin: BuiltinCall::Syscall("System.Runtime.GetExecutingScriptHash".to_string()),
                arg_count: 0,
            });
            instructions.push(Instruction::CallBuiltin {
                builtin: BuiltinCall::NativeCall {
                    contract: NativeContract::Gas,
                    method: "balanceOf".to_string(),
                },
                arg_count: 1,
            });
        }
        "balance" => instructions.push(Instruction::CallBuiltin {
            builtin: BuiltinCall::NativeCall {
                contract: NativeContract::Gas,
                method: "balanceOf".to_string(),
            },
            arg_count: 1,
        }),
        "extcodesize" => {
            // A Yul address can also be a numeric expression. Normalize its
            // low 160 bits to a fixed-width, little-endian UInt160.
            let ready = ctx.next_label();
            instructions.extend([
                Instruction::Dup,
                Instruction::IsType {
                    target: ConvertTarget::Integer,
                },
                Instruction::JumpIf { target: ready },
                Instruction::PushLiteral(LiteralValue::Integer((BigInt::one() << 160usize) - 1)),
                Instruction::BinaryOp(BinaryOperator::BitAnd),
                Instruction::Convert {
                    target: ConvertTarget::ByteArray,
                },
                Instruction::PushLiteral(LiteralValue::ByteArray(vec![0; 20])),
                Instruction::CallBuiltin {
                    builtin: BuiltinCall::BytesConcat,
                    arg_count: 2,
                },
                Instruction::PushLiteral(LiteralValue::int(0)),
                Instruction::PushLiteral(LiteralValue::int(20)),
                Instruction::Substr,
                Instruction::Convert {
                    target: ConvertTarget::ByteArray,
                },
                Instruction::Label(ready),
            ]);
            emit_external_code(ctx, instructions);
            instructions.push(Instruction::GetSize);
        }
        "extcodehash" => {
            // No EVM code hash on Neo; return bytes32(0).
            instructions.push(Instruction::Drop(ValueType::Any));
            instructions.push(Instruction::PushLiteral(LiteralValue::ByteArray(vec![
                0u8;
                32
            ])));
        }
        "extcodecopy" => {
            // extcodecopy(addr, dst, len): no EVM code; zero-fill memory[dst..].
            // Stack: [addr, dst, len]. Drop addr, NewBuffer(len), MEMCPY.
            let tmp = ctx.next_label();
            let dst_local = ctx.allocate_local(format!("__yul_extcc_dst_{tmp}"), None);
            let len_local = ctx.allocate_local(format!("__yul_extcc_len_{tmp}"), None);
            let zero_local = ctx.allocate_local(format!("__yul_extcc_zero_{tmp}"), None);
            let mem_local = state.ensure_memory(ctx);
            // Stack: [addr, dst, len] — stash len then dst, drop addr.
            instructions.push(Instruction::StoreLocal(len_local));
            instructions.push(Instruction::StoreLocal(dst_local));
            instructions.push(Instruction::Drop(ValueType::Any));
            instructions.push(Instruction::LoadLocal(len_local));
            instructions.push(Instruction::NewBuffer);
            instructions.push(Instruction::StoreLocal(zero_local));
            instructions.push(Instruction::LoadLocal(mem_local));
            instructions.push(Instruction::LoadLocal(dst_local));
            instructions.push(Instruction::LoadLocal(zero_local));
            instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                BigInt::zero(),
            )));
            instructions.push(Instruction::LoadLocal(len_local));
            instructions.push(Instruction::MemCpy);
            // extcodecopy returns nothing; push a dummy 0 for statement-form Drop.
            instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                BigInt::zero(),
            )));
        }
        _ => return false,
    }
    let _ = state; // state is used via ensure_memory in extcodecopy arm
    true
}
