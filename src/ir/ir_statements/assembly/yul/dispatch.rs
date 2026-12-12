use super::*;

pub(crate) fn lower_yul_statement(
    stmt: &solang_parser::pt::YulStatement,
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> bool {
    use solang_parser::pt::YulStatement;
    match stmt {
        YulStatement::VariableDeclaration(_, idents, init) => {
            if idents.len() != 1 {
                // Multi-return yul locals (`let a, b := f()`) are out of
                // scope for Task #99.
                return false;
            }
            let ident = &idents[0];
            let name = ident.id.name.clone();
            let slot = ctx.allocate_local(format!("__yul_var_{name}"), None);
            state.yul_locals.insert(name, slot);
            if let Some(expr) = init {
                if !lower_yul_expression(expr, state, ctx, instructions) {
                    return false;
                }
                instructions.push(Instruction::StoreLocal(slot));
            } else {
                // yul default-inits decls to 0.
                instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                    BigInt::zero(),
                )));
                instructions.push(Instruction::StoreLocal(slot));
            }
            true
        }
        YulStatement::Assign(_, targets, value) => {
            if targets.len() != 1 {
                return false;
            }
            let solang_parser::pt::YulExpression::Variable(ident) = &targets[0] else {
                return false;
            };
            // Task #100 — resolution order matches yul's reference semantics:
            // (1) yul-local `let x` bindings in this block; (2) outer Solidity
            // locals the assembly block has visibility on (e.g. `uint v; assembly { v := tload(0) }`).
            // Task #183 — also (3) outer Solidity parameters (`function f(uint v) { assembly { v := tload(0) }}`).
            // Parameters live in `param_index_map` and are written via
            // `StoreParameter` / NeoVM STARG. Mirror Task #156's tuple-assign
            // fix (TupleTarget::ExistingParameter) on the yul write side.
            enum YulAssignTarget {
                Local(usize),
                Parameter(usize),
            }
            let target = if let Some(&slot) = state.yul_locals.get(&ident.name) {
                YulAssignTarget::Local(slot)
            } else if let Some(&param_index) = ctx.param_index_map.get(&ident.name) {
                YulAssignTarget::Parameter(param_index)
            } else if let Some(slot) = ctx.resolve_local(&ident.name) {
                YulAssignTarget::Local(slot)
            } else {
                // Assigning to an un-declared yul identifier: out of scope.
                return false;
            };
            if !buffers::read_word(&ident.name, value, state, ctx, instructions)
                .unwrap_or_else(|| lower_yul_expression(value, state, ctx, instructions))
            {
                return false;
            }
            match target {
                YulAssignTarget::Local(slot) => {
                    instructions.push(Instruction::StoreLocal(slot));
                }
                YulAssignTarget::Parameter(param_index) => {
                    instructions.push(Instruction::StoreParameter(param_index));
                }
            }
            true
        }
        YulStatement::FunctionCall(call) => {
            lower_yul_function_call_as_statement(call, state, ctx, instructions)
        }
        YulStatement::Block(inner) => {
            lower_yul_block_stmts(&inner.statements, state, ctx, instructions)
        }
        // Task #200 — yul `if <cond> <body>`. The cond expression evaluates
        // to a yul uint256 (0 ⇒ false, non-zero ⇒ true). The NeoVM IR
        // `JumpIf` jumps when the top-of-stack is FALSY (see
        // `src/cli/bytecode/bytecode_emit_ir.rs:319` — "IR JumpIf branches
        // when the condition is false."), so the lowering is:
        //     <eval cond>
        //     JumpIf end_label      ; skip body when cond == 0
        //     <eval body>
        //     Label(end_label)
        YulStatement::If(_, cond, body) => {
            let end_label = ctx.next_label();
            if !lower_yul_expression(cond, state, ctx, instructions) {
                return false;
            }
            instructions.push(Instruction::JumpIf { target: end_label });
            if !lower_yul_block_stmts(&body.statements, state, ctx, instructions) {
                return false;
            }
            instructions.push(Instruction::Label(end_label));
            true
        }
        // Task #200 — yul `for { init } cond { post } { body }`. Classic
        // condition-top loop. `init` statements run once before entering;
        // `cond` is re-evaluated at the top of every iteration and a FALSY
        // value exits the loop; `post` runs after each body iteration and
        // is the continue-target (so `continue` re-enters at post, then
        // falls through to the condition check). Mirrors the canonical
        // Solidity `for` lowering in
        // src/ir/statements/dispatch/control_flow.rs::lower_for_statement.
        YulStatement::For(for_stmt) => {
            // Init statements are lowered in the enclosing scope so any
            // yul-locals they declare (via `let i := 0`) remain visible
            // to the condition / post / body — which matches yul semantics
            // (`for { let i := 0 } lt(i, n) { i := add(i, 1) } { ... }`).
            if !lower_yul_block_stmts(&for_stmt.init_block.statements, state, ctx, instructions) {
                return false;
            }

            let loop_start = ctx.next_label();
            let post_label = ctx.next_label();
            let loop_end = ctx.next_label();

            instructions.push(Instruction::Label(loop_start));
            if !lower_yul_expression(&for_stmt.condition, state, ctx, instructions) {
                return false;
            }
            instructions.push(Instruction::JumpIf { target: loop_end });

            // Register break/continue targets so yul `break` / `continue`
            // (if/when we lower them) and — for symmetry with the Solidity
            // control-flow lowering — land on the right labels. `continue`
            // jumps to `post_label` (run post, then re-check cond).
            ctx.push_loop(post_label, loop_end);
            let body_ok = lower_yul_block_stmts(
                &for_stmt.execution_block.statements,
                state,
                ctx,
                instructions,
            );
            ctx.pop_loop();
            if !body_ok {
                return false;
            }

            instructions.push(Instruction::Label(post_label));
            if !lower_yul_block_stmts(&for_stmt.post_block.statements, state, ctx, instructions) {
                return false;
            }
            instructions.push(Instruction::Jump { target: loop_start });
            instructions.push(Instruction::Label(loop_end));
            true
        }
        // Task #200 — yul `switch <expr> case v1 { ... } ... default { ... }`.
        // Evaluate the discriminant once into a fresh local, then emit a
        // linear case chain: for each case, compare the local against the
        // case literal and `JumpIf` over the body when unequal. After the
        // body, `Jump` to the shared end label. The default block (if any)
        // sits just before the end label so an unmatched dispatch falls
        // through to it naturally. Yul guarantees (per foundry-solang-parser
        // at solang-parser-0.3.5/src/pt.rs:1593) that `cases` contains only
        // `YulSwitchOptions::Case` and `default` is exactly `Default`.
        YulStatement::Switch(switch_stmt) => {
            if !lower_yul_expression(&switch_stmt.condition, state, ctx, instructions) {
                return false;
            }
            let disc_label = ctx.next_label();
            let disc_local = ctx.allocate_local(format!("__yul_switch_disc_{disc_label}"), None);
            instructions.push(Instruction::StoreLocal(disc_local));

            let end_label = ctx.next_label();

            for case_opt in &switch_stmt.cases {
                let solang_parser::pt::YulSwitchOptions::Case(_, value_expr, body) = case_opt
                else {
                    // Parser guarantees only Case here; defensive bail if
                    // that invariant ever slips.
                    return false;
                };
                let next_case_label = ctx.next_label();
                // Compare disc against the case literal; `JumpIf` skips the
                // body when they differ (Eq ⇒ 1 truthy, stays; Ne ⇒ 0 falsy,
                // JumpIf fires).
                instructions.push(Instruction::LoadLocal(disc_local));
                if !lower_yul_expression(value_expr, state, ctx, instructions) {
                    return false;
                }
                instructions.push(Instruction::BinaryOp(BinaryOperator::Eq));
                instructions.push(Instruction::Convert {
                    target: ConvertTarget::Integer,
                });
                instructions.push(Instruction::JumpIf {
                    target: next_case_label,
                });
                if !lower_yul_block_stmts(&body.statements, state, ctx, instructions) {
                    return false;
                }
                instructions.push(Instruction::Jump { target: end_label });
                instructions.push(Instruction::Label(next_case_label));
            }

            if let Some(default_opt) = &switch_stmt.default {
                let solang_parser::pt::YulSwitchOptions::Default(_, default_body) = default_opt
                else {
                    return false;
                };
                if !lower_yul_block_stmts(&default_body.statements, state, ctx, instructions) {
                    return false;
                }
            }
            instructions.push(Instruction::Label(end_label));
            true
        }
        // Task #200 — yul `break` / `continue` jump to the innermost loop's
        // break / continue labels (both pushed by the `For` arm above). If
        // these appear outside a loop, solang's parser already rejects the
        // source, but defensively we also return false so the enclosing
        // assembly bails to the no-op warning path rather than emit a Jump
        // with no matching Label.
        YulStatement::Break(_) => {
            if let Some(label) = ctx.break_target() {
                instructions.push(Instruction::Jump { target: label });
                true
            } else {
                false
            }
        }
        YulStatement::Continue(_) => {
            if let Some(label) = ctx.continue_target() {
                instructions.push(Instruction::Jump { target: label });
                true
            } else {
                false
            }
        }
        // Out of scope: leave/FunctionDefinition.
        _ => false,
    }
}

/// Lower a yul function-call used as a top-level statement. Handles the
/// side-effect opcodes (mstore, return) whose yul signatures have no return
/// values. `mload`, `add`, etc. are only valid as expressions.
pub(crate) fn lower_yul_function_call_as_statement(
    call: &solang_parser::pt::YulFunctionCall,
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> bool {
    let name = call.id.name.as_str();
    match name {
        "sstore"
            if matches!(
                call.arguments.first(),
                Some(solang_parser::pt::YulExpression::SuffixAccess(..))
            ) =>
        {
            use solang_parser::pt::YulExpression as Expr;
            let [Expr::SuffixAccess(_, base, suffix), value] = call.arguments.as_slice() else {
                return false;
            };
            let Expr::Variable(id) = base.as_ref() else {
                return false;
            };
            let Some(reference) = ctx.storage_alias(&id.name).cloned() else {
                return false;
            };
            if suffix.name != "slot"
                || state.yul_locals.contains_key(&id.name)
                || !matches!(reference.value_type, ValueType::Array(_))
                || !lower_yul_expression(value, state, ctx, instructions)
            {
                return false;
            }
            if reference.key_types.is_empty() && reference.field_path.is_empty() {
                instructions.push(Instruction::StoreState(reference.state_index));
                return true;
            }
            emit_storage_store(&reference, ctx, instructions)
        }
        "mstore" => {
            if call.arguments.len() != 2 {
                return false;
            }
            if let Some(ok) = arrays::indirect(
                &call.arguments[0],
                Some(&call.arguments[1]),
                state,
                ctx,
                instructions,
            ) {
                return ok;
            }
            lower_yul_mstore(
                &call.arguments[0],
                &call.arguments[1],
                state,
                ctx,
                instructions,
            )
        }
        "mstore8" => {
            if let [addr, value] = call.arguments.as_slice() {
                if let Some(ok) = buffers::store_byte(addr, value, state, ctx, instructions) {
                    return ok;
                }
            }
            // mstore8(offset, byte): write the low byte of `value` into
            // __yul_memory[offset]. EVM mstore8 writes the LOW byte of value
            // at memory[offset] (big-endian memory, so it lands at the
            // most-significant position of a 32-byte BE word).
            //
            // NeoVM integer→bytes CONVERT yields a MINIMAL little-endian span,
            // so we cannot just MEMCPY the converted value. Instead:
            //   1. Convert value→ByteArray (LE span, e.g. 0xab → [0xab]).
            //   2. Materialize it as a mutable Buffer (REVERSEITEMS needs a
            //      Buffer receiver; ByteString would fault).
            //   3. REVERSEITEMS to get big-endian.
            //   4. Right-align the BE bytes into a 32-byte scratch buffer
            //      (EVM mstore8 writes at memory[offset], i.e. the last byte
            //      of the BE word when offset is 32-byte aligned).
            //   5. MEMCPY the 32-byte scratch into __yul_memory[offset..].
            if call.arguments.len() != 2 {
                return false;
            }
            let mem_local = state.ensure_memory(ctx);
            // Evaluate value first and stash it.
            if !lower_yul_expression(&call.arguments[1], state, ctx, instructions) {
                return false;
            }
            let tmp_id = ctx.next_label();
            let value_local = ctx.allocate_local(format!("__yul_mstore8_value_{tmp_id}"), None);
            instructions.push(Instruction::StoreLocal(value_local));
            // Evaluate offset.
            if !lower_yul_expression(&call.arguments[0], state, ctx, instructions) {
                return false;
            }
            let offset_local = ctx.allocate_local(format!("__yul_mstore8_offset_{tmp_id}"), None);
            instructions.push(Instruction::StoreLocal(offset_local));
            // Convert value→ByteArray (LE span), materialize as Buffer, reverse
            // to BE.
            instructions.push(Instruction::LoadLocal(value_local));
            instructions.push(Instruction::Convert {
                target: ConvertTarget::ByteArray,
            });
            crate::ir::materialize_byte_array_buffer(ctx, instructions, true);
            let be_local = ctx.allocate_local(format!("__yul_mstore8_be_{tmp_id}"), None);
            instructions.push(Instruction::StoreLocal(be_local));
            // Allocate a 32-byte zero scratch buffer.
            let scratch_local = ctx.allocate_local(format!("__yul_mstore8_scratch_{tmp_id}"), None);
            instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                BigInt::from(32u64),
            )));
            instructions.push(Instruction::NewBuffer);
            instructions.push(Instruction::StoreLocal(scratch_local));
            // count = min(be.len(), 32)
            let size_local = ctx.allocate_local(format!("__yul_mstore8_size_{tmp_id}"), None);
            let count_local = ctx.allocate_local(format!("__yul_mstore8_count_{tmp_id}"), None);
            instructions.push(Instruction::LoadLocal(be_local));
            instructions.push(Instruction::GetSize);
            instructions.push(Instruction::StoreLocal(size_local));
            let ge_label = ctx.next_label();
            let end_label = ctx.next_label();
            instructions.push(Instruction::LoadLocal(size_local));
            instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                BigInt::from(32u64),
            )));
            instructions.push(Instruction::BinaryOp(BinaryOperator::Lt));
            instructions.push(Instruction::JumpIf { target: ge_label });
            instructions.push(Instruction::LoadLocal(size_local));
            instructions.push(Instruction::StoreLocal(count_local));
            instructions.push(Instruction::Jump { target: end_label });
            instructions.push(Instruction::Label(ge_label));
            instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                BigInt::from(32u64),
            )));
            instructions.push(Instruction::StoreLocal(count_local));
            instructions.push(Instruction::Label(end_label));
            // dst_offset = 32 - count (right-align the BE bytes).
            let dst_off_local = ctx.allocate_local(format!("__yul_mstore8_dstoff_{tmp_id}"), None);
            instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                BigInt::from(32u64),
            )));
            instructions.push(Instruction::LoadLocal(count_local));
            instructions.push(Instruction::BinaryOp(BinaryOperator::Sub));
            instructions.push(Instruction::StoreLocal(dst_off_local));
            // MEMCPY(scratch, dst_off, be, 0, count)
            instructions.push(Instruction::LoadLocal(scratch_local));
            instructions.push(Instruction::LoadLocal(dst_off_local));
            instructions.push(Instruction::LoadLocal(be_local));
            instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                BigInt::zero(),
            )));
            instructions.push(Instruction::LoadLocal(count_local));
            instructions.push(Instruction::MemCpy);
            // MEMCPY(mem, offset, scratch, 0, 32)
            instructions.push(Instruction::LoadLocal(mem_local));
            instructions.push(Instruction::LoadLocal(offset_local));
            instructions.push(Instruction::LoadLocal(scratch_local));
            instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                BigInt::zero(),
            )));
            instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                BigInt::from(32u64),
            )));
            instructions.push(Instruction::MemCpy);
            true
        }
        "caller" => {
            if !call.arguments.is_empty() {
                return false;
            }
            instructions.push(Instruction::CallBuiltin {
                builtin: BuiltinCall::Syscall("System.Runtime.GetCallingScriptHash".to_string()),
                arg_count: 0,
            });
            instructions.push(Instruction::Drop(ValueType::Any));
            true
        }
        "callvalue" => {
            if !call.arguments.is_empty() {
                return false;
            }
            instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                BigInt::zero(),
            )));
            instructions.push(Instruction::Drop(ValueType::Any));
            true
        }
        "calldatasize" => {
            if !call.arguments.is_empty() {
                return false;
            }
            instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                BigInt::zero(),
            )));
            instructions.push(Instruction::Drop(ValueType::Any));
            true
        }
        "calldatacopy" => {
            if call.arguments.len() != 3 {
                return false;
            }
            for arg in &call.arguments {
                if !lower_yul_expression(arg, state, ctx, instructions) {
                    return false;
                }
                instructions.push(Instruction::Drop(ValueType::Any));
            }
            true
        }
        "keccak256" => {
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
            instructions.push(Instruction::Drop(ValueType::Any));
            true
        }
        "sload" => {
            if call.arguments.len() != 1 {
                return false;
            }
            if !lower_yul_expression(&call.arguments[0], state, ctx, instructions) {
                return false;
            }
            instructions.push(Instruction::LoadStorageDynamic);
            instructions.push(Instruction::Drop(ValueType::Any));
            true
        }
        "sstore" => {
            if call.arguments.len() != 2 {
                return false;
            }
            if !lower_yul_expression(&call.arguments[0], state, ctx, instructions) {
                return false;
            }
            if !lower_yul_expression(&call.arguments[1], state, ctx, instructions) {
                return false;
            }
            instructions.push(Instruction::CallBuiltin {
                builtin: BuiltinCall::StoragePut,
                arg_count: 2,
            });
            true
        }
        "stop" => {
            // EVM `stop` halts execution successfully with no return data.
            // NeoVM has no HALT opcode; RET with an empty byte array is the
            // closest equivalent (returns empty bytes).
            instructions.push(Instruction::PushLiteral(
                LiteralValue::ByteArray(Vec::new()),
            ));
            instructions.push(Instruction::Return);
            true
        }
        "invalid" => {
            // EVM `invalid` consumes all gas and reverts with no data.
            // NeoVM THROW with empty payload is the closest equivalent.
            instructions.push(Instruction::PushLiteral(
                LiteralValue::ByteArray(Vec::new()),
            ));
            instructions.push(Instruction::Throw);
            true
        }
        "selfdestruct" => {
            // EVM selfdestruct(addr): transfer balance and mark for deletion.
            // Neo N3 has no selfdestruct; approximate by dropping the arg.
            // (Contract deletion is not modeled — the contract remains live,
            // matching Neo's non-destructive contract lifecycle.)
            if call.arguments.len() != 1 {
                return false;
            }
            if !lower_yul_expression(&call.arguments[0], state, ctx, instructions) {
                return false;
            }
            instructions.push(Instruction::Drop(ValueType::Any));
            true
        }
        // Yul `mcopy(dst, src, len)`: copy `len` bytes of memory.
        "mcopy" => {
            if call.arguments.len() != 3 {
                return false;
            }
            lower_yul_mcopy(
                &call.arguments[0],
                &call.arguments[1],
                &call.arguments[2],
                state,
                ctx,
                instructions,
            )
        }

        "revert" => {
            // revert(offset, size): terminate with the memory slice as the
            // revert payload, mirroring `return`. NeoVM has no dedicated
            // revert-with-data opcode; we emit THROW with the slice on the
            // stack. The enclosing Try/Catch (if any) can bind it via the
            // canonical Panic(uint256) envelope.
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
            instructions.push(Instruction::Throw);
            true
        }
        "log0" | "log1" | "log2" | "log3" | "log4" => {
            // EVM logN(offset, size, topic1, ..., topicN): emit a notification.
            // NeoVM has no native log opcodes; we approximate with
            // Runtime.Notify. The event name is "LogN" and the data is the
            // memory slice. Topics are ABI-encoded into the data payload.
            let n: usize = name[3..].parse().unwrap_or(0);
            if call.arguments.len() != 2 + n {
                return false;
            }
            let mem_local = state.ensure_memory(ctx);
            // data = mem[offset..offset+size]
            instructions.push(Instruction::LoadLocal(mem_local));
            if !lower_yul_expression(&call.arguments[0], state, ctx, instructions) {
                return false;
            }
            if !lower_yul_expression(&call.arguments[1], state, ctx, instructions) {
                return false;
            }
            instructions.push(Instruction::Substr);
            // Stash the data slice.
            let data_local = ctx.allocate_local(format!("__yul_log_data_{n}"), None);
            instructions.push(Instruction::StoreLocal(data_local));
            // Stash topics in declaration order.
            let mut topic_locals = Vec::with_capacity(n);
            for i in 0..n {
                if !lower_yul_expression(&call.arguments[2 + i], state, ctx, instructions) {
                    return false;
                }
                let tl = ctx.allocate_local(format!("__yul_log_topic_{n}_{i}"), None);
                instructions.push(Instruction::StoreLocal(tl));
                topic_locals.push(tl);
            }
            // Stack bottom-to-top: ["LogN", data, topic1, ..., topicN]
            instructions.push(Instruction::PushLiteral(LiteralValue::String(
                format!("Log{n}").into_bytes(),
            )));
            instructions.push(Instruction::LoadLocal(data_local));
            for tl in &topic_locals {
                instructions.push(Instruction::LoadLocal(*tl));
            }
            instructions.push(Instruction::CallBuiltin {
                builtin: BuiltinCall::RuntimeNotify,
                arg_count: 2 + n,
            });
            true
        }

        "tstore" => {
            // Internal calls share the invocation's static Yul map.
            if call.arguments.len() != 2 {
                return false;
            }
            lower_yul_tstore(
                &call.arguments[0],
                &call.arguments[1],
                state,
                ctx,
                instructions,
            )
        }
        "return" => {
            if call.arguments.len() != 2 {
                return false;
            }
            lower_yul_return(
                &call.arguments[0],
                &call.arguments[1],
                state,
                ctx,
                instructions,
            )
        }
        "returndatacopy" => {
            // Task #184 — `returndatacopy(dst, src, len)` copies `len` bytes
            // from the last-call returndata buffer into yul memory at `dst`,
            // reading from returndata offset `src`. Currently modeled against
            // a lazily-initialised empty `__yul_returndata` buffer (see
            // `ensure_returndata` comments): any non-zero-length read panics
            // with `"returndata: read past returndatasize"` because no prior
            // external call has populated the buffer. A follow-up task can
            // extend `Target(t).f()` / CALLT / DYNCALL sites to stash the
            // callee's return bytes into the same slot so this opcode
            // recovers the real payload.
            if call.arguments.len() != 3 {
                return false;
            }
            lower_yul_returndatacopy(
                &call.arguments[0],
                &call.arguments[1],
                &call.arguments[2],
                state,
                ctx,
                instructions,
            )
        }
        _ => false,
    }
}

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
