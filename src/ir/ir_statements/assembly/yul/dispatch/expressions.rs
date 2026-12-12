use super::*;

/// Lower a yul expression, leaving its integer value on the NeoVM stack.
pub(crate) fn lower_yul_expression(
    expr: &solang_parser::pt::YulExpression,
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> bool {
    use solang_parser::pt::YulExpression;
    match expr {
        YulExpression::NumberLiteral(_, integer, _exp, _) => match integer.parse::<BigInt>() {
            Ok(value) => {
                instructions.push(Instruction::PushLiteral(LiteralValue::Integer(value)));
                true
            }
            Err(_) => false,
        },
        YulExpression::HexNumberLiteral(_, raw, _) => {
            let digits = raw.trim_start_matches("0x").trim_start_matches("0X");
            match BigInt::parse_bytes(digits.as_bytes(), 16) {
                Some(value) => {
                    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(value)));
                    true
                }
                None => false,
            }
        }
        YulExpression::BoolLiteral(_, value, _) => {
            instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                BigInt::from(u8::from(*value)),
            )));
            true
        }
        YulExpression::Variable(ident) => {
            if let Some(&slot) = state.yul_locals.get(&ident.name) {
                instructions.push(Instruction::LoadLocal(slot));
                return true;
            }
            // Task #183 — a yul identifier may also resolve to a function
            // parameter (e.g. `function f(bytes32 x) { assembly { mstore(0, x) }}`).
            // Parameters live in `param_index_map` and are read via
            // `LoadParameter` / NeoVM LDARG. Task #99 covered yul-locals and
            // Solidity-locals (both in `local_index_map`) but missed params.
            // Mirror `lower_variable_expression`: check params first, then
            // Solidity-locals.
            if let Some(&param_index) = ctx.param_index_map.get(&ident.name) {
                instructions.push(Instruction::LoadParameter(param_index));
                return true;
            }
            if let Some(slot) = ctx.resolve_local(&ident.name) {
                instructions.push(Instruction::LoadLocal(slot));
                return true;
            }
            if ctx
                .state_index_map
                .get(&ident.name)
                .and_then(|i| ctx.state_metadata(*i))
                .is_some_and(|m| m.is_constant && m.initializer.is_some())
            {
                return lower_variable_expression(ident, ctx, instructions);
            }
            false
        }
        YulExpression::FunctionCall(call) => {
            if call.id.name == "add" && arrays::begin(expr, state, ctx, instructions).is_some() {
                return true;
            }
            lower_yul_function_call_as_expression(call, state, ctx, instructions)
        }
        _ => false,
    }
}

pub(crate) fn lower_yul_function_call_as_expression(
    call: &solang_parser::pt::YulFunctionCall,
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> bool {
    let name = call.id.name.as_str();
    match name {
        "byte" => buffers::byte(&call.arguments, state, ctx, instructions),
        "mload" => {
            if call.arguments.len() != 1 {
                return false;
            }
            if state.memory_local.is_none() && ctx.yul_input_words > 0 {
                if let Some(i) = arrays::input_index(&call.arguments[0], ctx.yul_input_words) {
                    instructions.extend([
                        Instruction::LoadParameter(0),
                        Instruction::PushLiteral(LiteralValue::Integer(i.into())),
                        Instruction::ArrayGet,
                    ]);
                    return true;
                }
            }
            if let Some((array, index)) = arrays::array_index(&call.arguments[0], state, ctx) {
                if !lower_yul_expression(array, state, ctx, instructions)
                    || !lower_yul_expression(index, state, ctx, instructions)
                {
                    return false;
                }
                instructions.push(Instruction::ArrayGet);
                return true;
            }
            if let Some(ok) =
                buffers::read_payload(&call.arguments[0], state, ctx, instructions, true)
            {
                return ok;
            }
            arrays::indirect(&call.arguments[0], None, state, ctx, instructions)
                .unwrap_or_else(|| lower_yul_mload(&call.arguments[0], state, ctx, instructions))
        }
        "tload" => {
            // Unset keys yield zero, including on a fresh invocation.
            if call.arguments.len() != 1 {
                return false;
            }
            lower_yul_tload(&call.arguments[0], state, ctx, instructions)
        }
        "returndatasize" => {
            // Task #184 — `returndatasize()` returns the byte length of the
            // last-call returndata buffer. Because the Task #184 minimal
            // surface leaves `__yul_returndata` at its empty-byte seed, this
            // evaluates to 0 on any top-level call. Added here so yul bodies
            // that guard `returndatacopy` with a `returndatasize()` check
            // (idiomatic EVM pattern: `if lt(returndatasize(), len) { revert }`)
            // compile without dropping to the legacy no-op warning path.
            if !call.arguments.is_empty() {
                return false;
            }
            let rd_local = state.ensure_returndata(ctx);
            instructions.push(Instruction::LoadLocal(rd_local));
            instructions.push(Instruction::GetSize);
            true
        }
        "add" | "sub" | "mul" => {
            let [a, b] = call.arguments.as_slice() else {
                return false;
            };
            if !lower_yul_expression(a, state, ctx, instructions)
                || !lower_yul_expression(b, state, ctx, instructions)
            {
                return false;
            }
            instructions.push(Instruction::CallFunction {
                name: format!("#yul_{name}"),
                arg_count: 2,
            });
            true
        }
        "div" | "mod" => {
            // Yul (EVM) semantics: division/modulo by zero yields 0, NOT a fault.
            // (Unlike high-level Solidity, which Panics 0x12 — that guard lives in
            // the binary-expression path, not here.)
            if call.arguments.len() != 2 {
                return false;
            }
            if !lower_yul_expression(&call.arguments[0], state, ctx, instructions) {
                return false;
            }
            if !lower_yul_expression(&call.arguments[1], state, ctx, instructions) {
                return false;
            }
            let tmp = ctx.next_label();
            let b_local = ctx.allocate_local(format!("__yul_div_b_{tmp}"), None);
            let a_local = ctx.allocate_local(format!("__yul_div_a_{tmp}"), None);
            instructions.push(Instruction::StoreLocal(b_local)); // divisor (top)
            instructions.push(Instruction::StoreLocal(a_local)); // dividend
            let nonzero = ctx.next_label();
            let done = ctx.next_label();
            // `JumpIf` jumps when the condition is FALSE: divisor != 0 -> divide.
            instructions.push(Instruction::LoadLocal(b_local));
            instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                BigInt::zero(),
            )));
            instructions.push(Instruction::BinaryOp(BinaryOperator::Eq));
            instructions.push(Instruction::JumpIf { target: nonzero });
            instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                BigInt::zero(),
            )));
            instructions.push(Instruction::Jump { target: done });
            instructions.push(Instruction::Label(nonzero));
            instructions.push(Instruction::LoadLocal(a_local));
            instructions.push(Instruction::LoadLocal(b_local));
            // EVM div/mod are UNSIGNED; native NeoVM DIV/MOD are signed and
            // wrong for operands >= 2^255. Route through the software unsigned
            // divmod (the divisor is provably non-zero here).
            emit_u256_divmod_ir(ctx, instructions, name == "mod");
            instructions.push(Instruction::Label(done));
            true
        }
        "and" | "or" | "xor" => {
            lower_two_arg_yul_call(call, state, ctx, instructions, |n| match n {
                "and" => BinaryOperator::BitAnd,
                "or" => BinaryOperator::BitOr,
                _ => BinaryOperator::BitXor, // "xor" — the only remaining arm
            })
        }
        "shl" | "shr" => {
            // Yul shift args are (shift_amount, value); NeoVM's BinaryOp
            // Shl/Shr take (value, shift_amount) bottom-up.
            if call.arguments.len() != 2 {
                return false;
            }
            if !lower_yul_expression(&call.arguments[1], state, ctx, instructions) {
                return false;
            }
            if !lower_yul_expression(&call.arguments[0], state, ctx, instructions) {
                return false;
            }
            // Stack: [value, shift]. EVM `shr` is a LOGICAL shift; native NeoVM
            // SHR is arithmetic and sign-extends a high-bit-set 256-bit word.
            if name == "shr" {
                emit_u256_logical_shr_ir(ctx, instructions);
            } else {
                instructions.push(Instruction::BinaryOp(BinaryOperator::Shl));
            }
            true
        }
        // Yul `sar`(shift_amount, value): arithmetic right shift. NeoVM SHR is
        // already arithmetic on BigIntegers (sign bit preserved), so reverse the
        // EVM arg order `(shift, value)` into NeoVM's `(value, shift)` and emit
        // native Shr directly — no short-circuit needed.
        "sar" => {
            if call.arguments.len() != 2 {
                return false;
            }
            if !lower_yul_expression(&call.arguments[1], state, ctx, instructions) {
                return false;
            }
            if !lower_yul_expression(&call.arguments[0], state, ctx, instructions) {
                return false;
            }
            // Stack: [value, shift_amount] -> Shr -> value >> shift (arithmetic).
            instructions.push(Instruction::BinaryOp(BinaryOperator::Shr));
            true
        }
        // Yul `exp(base, exponent)`: exponentiation mod 2^256.
        "exp" => {
            if call.arguments.len() != 2 {
                return false;
            }
            lower_yul_exp(
                &call.arguments[0],
                &call.arguments[1],
                state,
                ctx,
                instructions,
            )
        }
        // Yul `addmod(a, b, m)`: (a + b) mod m with 257-bit intermediate.
        // EVM addmod/mulmod by zero yields 0; the helper handles the guard.
        "addmod" => {
            if call.arguments.len() != 3 {
                return false;
            }
            lower_yul_addmod(
                &call.arguments[0],
                &call.arguments[1],
                &call.arguments[2],
                state,
                ctx,
                instructions,
            )
        }
        // Yul `mulmod(a, b, m)`: (a * b) mod m with 512-bit intermediate.
        "mulmod" => {
            if call.arguments.len() != 3 {
                return false;
            }
            lower_yul_mulmod(
                &call.arguments[0],
                &call.arguments[1],
                &call.arguments[2],
                state,
                ctx,
                instructions,
            )
        }
        // Yul `signextend(byte_index, value)`: sign-extend low 8*(b+1) bits.
        "signextend" => {
            if call.arguments.len() != 2 {
                return false;
            }
            lower_yul_signextend(
                &call.arguments[0],
                &call.arguments[1],
                state,
                ctx,
                instructions,
            )
        }
        // Yul `slt`/`sgt`(a, b): SIGNED 256-bit comparison; native NeoVM LT/GT
        // are signed, so emit directly then convert bool→int.
        "slt" | "sgt" => {
            if call.arguments.len() != 2 {
                return false;
            }
            if !lower_yul_expression(&call.arguments[0], state, ctx, instructions) {
                return false;
            }
            if !lower_yul_expression(&call.arguments[1], state, ctx, instructions) {
                return false;
            }
            match name {
                "slt" => instructions.push(Instruction::BinaryOp(BinaryOperator::Lt)),
                _ => instructions.push(Instruction::BinaryOp(BinaryOperator::Gt)),
            }
            instructions.push(Instruction::Convert {
                target: ConvertTarget::Integer,
            });
            true
        }
        "lt" | "gt" | "eq" => {
            if call.arguments.len() != 2 {
                return false;
            }
            if !lower_yul_expression(&call.arguments[0], state, ctx, instructions) {
                return false;
            }
            if !lower_yul_expression(&call.arguments[1], state, ctx, instructions) {
                return false;
            }
            // EVM `lt`/`gt` are UNSIGNED comparisons; native NeoVM LT/GT are
            // signed and wrong for 256-bit words >= 2^255 (e.g. after a `sub`
            // underflow produces a negative-looking value). Route lt/gt through
            // the unsigned-256 compare; `eq` is sign-agnostic.
            match name {
                "lt" => emit_u256_unsigned_compare(instructions, BinaryOperator::Lt),
                "gt" => emit_u256_unsigned_compare(instructions, BinaryOperator::Gt),
                _ => instructions.push(Instruction::BinaryOp(BinaryOperator::Eq)),
            }
            // Yul returns 0/1; convert the NeoVM Boolean to an Integer so
            // the value can chain into arithmetic (e.g. `add(lt(...), 1)`).
            instructions.push(Instruction::Convert {
                target: ConvertTarget::Integer,
            });
            true
        }
        "iszero" => {
            if call.arguments.len() != 1 {
                return false;
            }
            if !lower_yul_expression(&call.arguments[0], state, ctx, instructions) {
                return false;
            }
            // EVM words have no Boolean/Integer distinction. NeoVM EQUAL
            // compares stack item types too, so false != Integer(0) there.
            // NOT tests the value and also handles nested iszero(iszero(b)).
            instructions.push(Instruction::LogicalNot);
            instructions.push(Instruction::Convert {
                target: ConvertTarget::Integer,
            });
            true
        }
        "not" => {
            if call.arguments.len() != 1 {
                return false;
            }
            if !lower_yul_expression(&call.arguments[0], state, ctx, instructions) {
                return false;
            }
            // EVM `not(x)` is the 256-bit complement `2^256-1-x`, NOT NeoVM
            // INVERT's arbitrary-precision `-x-1`. XOR with the 256-bit all-ones
            // literal routes through the runtime's wide BitXor, which masks the
            // result to 256 bits (so `not(0)` == 2^256-1, and `and(x, not(mask))`
            // is correct).
            let max_u256: BigInt = (BigInt::one() << 256usize) - BigInt::one();
            instructions.push(Instruction::PushLiteral(LiteralValue::Integer(max_u256)));
            instructions.push(Instruction::BinaryOp(BinaryOperator::BitXor));
            true
        }
        "caller" => {
            // caller() returns msg.sender (the calling script hash).
            if !call.arguments.is_empty() {
                return false;
            }
            instructions.push(Instruction::CallBuiltin {
                builtin: BuiltinCall::Syscall("System.Runtime.GetCallingScriptHash".to_string()),
                arg_count: 0,
            });
            true
        }
        "callvalue" => {
            // callvalue() returns msg.value. Neo has no attached value; return 0.
            if !call.arguments.is_empty() {
                return false;
            }
            instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                BigInt::zero(),
            )));
            true
        }
        "calldatasize" => {
            // calldatasize() returns the size of the current calldata. Neo has no
            // calldata region; return 0 (approximation, matching msg.data = selector+args).
            if !call.arguments.is_empty() {
                return false;
            }
            instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                BigInt::zero(),
            )));
            true
        }
        "calldatacopy" => {
            // calldatacopy(dst, src, len): copy from calldata to memory. Neo has no
            // calldata; for len==0 this is a no-op, otherwise we copy zeros.
            if call.arguments.len() != 3 {
                return false;
            }
            let mem_local = state.ensure_memory(ctx);
            // Evaluate dst, src, len.
            if !lower_yul_expression(&call.arguments[0], state, ctx, instructions) {
                return false;
            }
            let dst_local = ctx.allocate_local("__yul_cdc_dst".to_string(), None);
            instructions.push(Instruction::StoreLocal(dst_local));
            if !lower_yul_expression(&call.arguments[1], state, ctx, instructions) {
                return false;
            }
            let _src_local = ctx.allocate_local("__yul_cdc_src".to_string(), None);
            instructions.push(Instruction::StoreLocal(_src_local));
            if !lower_yul_expression(&call.arguments[2], state, ctx, instructions) {
                return false;
            }
            let len_local = ctx.allocate_local("__yul_cdc_len".to_string(), None);
            instructions.push(Instruction::StoreLocal(len_local));
            // Allocate a zero buffer of length `len` and copy into memory at dst.
            instructions.push(Instruction::LoadLocal(len_local));
            instructions.push(Instruction::NewBuffer);
            let zero_local = ctx.allocate_local("__yul_cdc_zero".to_string(), None);
            instructions.push(Instruction::StoreLocal(zero_local));
            instructions.push(Instruction::LoadLocal(mem_local));
            instructions.push(Instruction::LoadLocal(dst_local));
            instructions.push(Instruction::LoadLocal(zero_local));
            instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                BigInt::zero(),
            )));
            instructions.push(Instruction::LoadLocal(len_local));
            instructions.push(Instruction::MemCpy);
            true
        }
        "keccak256" => {
            // keccak256(ptr, size): hash the memory slice.
            if call.arguments.len() != 2 {
                return false;
            }
            let mem_local = state.ensure_memory(ctx);
            instructions.push(Instruction::LoadLocal(mem_local));
            if !lower_yul_expression(&call.arguments[0], state, ctx, instructions) {
                return false;
            }
            if !lower_yul_expression(&call.arguments[1], state, ctx, instructions) {
                return false;
            }
            instructions.push(Instruction::Substr);
            instructions.push(Instruction::CallBuiltin {
                builtin: BuiltinCall::Keccak256,
                arg_count: 1,
            });
            true
        }
        "sload" => {
            // sload(slot): read from contract storage. Neo storage is key-value;
            // we approximate by treating the slot as a storage key.
            if call.arguments.len() != 1 {
                return false;
            }
            if !lower_yul_expression(&call.arguments[0], state, ctx, instructions) {
                return false;
            }
            instructions.push(Instruction::LoadStorageDynamic);
            true
        }
        "sstore" => {
            // sstore(slot, value): write to contract storage.
            if call.arguments.len() != 2 {
                return false;
            }
            if !lower_yul_expression(&call.arguments[0], state, ctx, instructions) {
                return false;
            }
            if !lower_yul_expression(&call.arguments[1], state, ctx, instructions) {
                return false;
            }
            // Storage.put expects [key, value] on the stack; we already have
            // them. Use the StoragePut builtin.
            instructions.push(Instruction::CallBuiltin {
                builtin: BuiltinCall::StoragePut,
                arg_count: 2,
            });
            true
        }
        // ===== Task #201 — environment / block / tx access (expression form) =====
        "number" | "timestamp" | "gaslimit" | "gasprice" | "chainid" | "coinbase"
        | "difficulty" | "prevrandao" | "basefee" | "blobbasefee" | "origin" | "gas"
        | "blockhash" | "selfbalance" | "balance" | "extcodesize" | "extcodecopy"
        | "extcodehash" => lower_yul_env_call(call, state, ctx, instructions),
        // ===== Task #205 — codesize/codecopy (expression form) =====
        "codesize" => {
            // codesize() returns the size of the executing contract's NEF script.
            // GetExecutingScriptHash -> GetContractScript (returns NEF.Script bytes).
            if !call.arguments.is_empty() {
                return false;
            }
            instructions.push(Instruction::CallBuiltin {
                builtin: BuiltinCall::Syscall("System.Runtime.GetExecutingScriptHash".to_string()),
                arg_count: 0,
            });
            instructions.push(Instruction::CallBuiltin {
                builtin: BuiltinCall::GetContractScript,
                arg_count: 1,
            });
            instructions.push(Instruction::GetSize);
            true
        }
        "codecopy" => {
            // codecopy(dst, src, len): copy from executing contract's NEF script
            // into yul memory. src beyond script length yields zero bytes.
            if call.arguments.len() != 3 {
                return false;
            }
            let mem_local = state.ensure_memory(ctx);
            let tmp = ctx.next_label();
            let dst_local = ctx.allocate_local(format!("__yul_cc_dst_{tmp}"), None);
            let src_local = ctx.allocate_local(format!("__yul_cc_src_{tmp}"), None);
            let len_local = ctx.allocate_local(format!("__yul_cc_len_{tmp}"), None);
            if !lower_yul_expression(&call.arguments[0], state, ctx, instructions) {
                return false;
            }
            instructions.push(Instruction::StoreLocal(dst_local));
            if !lower_yul_expression(&call.arguments[1], state, ctx, instructions) {
                return false;
            }
            instructions.push(Instruction::StoreLocal(src_local));
            if !lower_yul_expression(&call.arguments[2], state, ctx, instructions) {
                return false;
            }
            instructions.push(Instruction::StoreLocal(len_local));
            // Fetch script bytes: GetExecutingScriptHash -> GetContractScript.
            instructions.push(Instruction::CallBuiltin {
                builtin: BuiltinCall::Syscall("System.Runtime.GetExecutingScriptHash".to_string()),
                arg_count: 0,
            });
            instructions.push(Instruction::CallBuiltin {
                builtin: BuiltinCall::GetContractScript,
                arg_count: 1,
            });
            let script_local = ctx.allocate_local(format!("__yul_cc_script_{tmp}"), None);
            instructions.push(Instruction::StoreLocal(script_local));
            // if src >= script.len(): zero-fill len bytes.
            let oob_label = ctx.next_label();
            let copy_label = ctx.next_label();
            let count_end = ctx.next_label();
            let end_label = ctx.next_label();
            instructions.push(Instruction::LoadLocal(src_local));
            instructions.push(Instruction::LoadLocal(script_local));
            instructions.push(Instruction::GetSize);
            instructions.push(Instruction::BinaryOp(BinaryOperator::Ge));
            instructions.push(Instruction::JumpIf { target: oob_label });
            // in-bounds: count = min(len, script.len() - src)
            let avail_local = ctx.allocate_local(format!("__yul_cc_avail_{tmp}"), None);
            instructions.push(Instruction::LoadLocal(script_local));
            instructions.push(Instruction::GetSize);
            instructions.push(Instruction::LoadLocal(src_local));
            instructions.push(Instruction::BinaryOp(BinaryOperator::Sub));
            instructions.push(Instruction::StoreLocal(avail_local));
            let count_local = ctx.allocate_local(format!("__yul_cc_count_{tmp}"), None);
            instructions.push(Instruction::LoadLocal(len_local));
            instructions.push(Instruction::LoadLocal(avail_local));
            instructions.push(Instruction::BinaryOp(BinaryOperator::Lt));
            instructions.push(Instruction::JumpIf { target: copy_label });
            instructions.push(Instruction::LoadLocal(avail_local));
            instructions.push(Instruction::Jump { target: count_end });
            instructions.push(Instruction::Label(copy_label));
            instructions.push(Instruction::LoadLocal(len_local));
            instructions.push(Instruction::Label(count_end));
            instructions.push(Instruction::StoreLocal(count_local));
            instructions.push(Instruction::LoadLocal(mem_local));
            instructions.push(Instruction::LoadLocal(dst_local));
            instructions.push(Instruction::LoadLocal(script_local));
            instructions.push(Instruction::LoadLocal(src_local));
            instructions.push(Instruction::LoadLocal(count_local));
            instructions.push(Instruction::MemCpy);
            instructions.push(Instruction::Jump { target: end_label });
            // oob: zero-fill
            instructions.push(Instruction::Label(oob_label));
            instructions.push(Instruction::LoadLocal(len_local));
            instructions.push(Instruction::NewBuffer);
            let zero_local = ctx.allocate_local(format!("__yul_cc_zero_{tmp}"), None);
            instructions.push(Instruction::StoreLocal(zero_local));
            instructions.push(Instruction::LoadLocal(mem_local));
            instructions.push(Instruction::LoadLocal(dst_local));
            instructions.push(Instruction::LoadLocal(zero_local));
            instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                BigInt::zero(),
            )));
            instructions.push(Instruction::LoadLocal(len_local));
            instructions.push(Instruction::MemCpy);
            instructions.push(Instruction::Label(end_label));
            true
        }
        _ => false,
    }
}
