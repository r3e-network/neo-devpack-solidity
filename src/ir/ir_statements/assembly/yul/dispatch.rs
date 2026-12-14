use super::*;

mod expressions;
pub(crate) use expressions::*;

pub(crate) fn lower_yul_statement(
    stmt: &solang_parser::pt::YulStatement,
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> bool {
    use solang_parser::pt::YulStatement;
    // A conditional or loop may reassign a slot variable on only some
    // paths. Do not propagate a field type through a control-flow join.
    let join = matches!(
        stmt,
        YulStatement::If(..)
            | YulStatement::Switch(..)
            | YulStatement::For(..)
            | YulStatement::Block(..)
    );
    if join {
        state.address_slots.clear();
    }
    let ok = match stmt {
        YulStatement::VariableDeclaration(_, idents, init) => {
            functions::declare(idents, init.as_ref(), state, ctx, instructions)
        }
        YulStatement::Assign(_, targets, value) => {
            functions::assign(targets, value, state, ctx, instructions)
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
            // Init bindings are visible across all four parts of the loop.
            functions::scope(
                &for_stmt.init_block.statements,
                state,
                ctx,
                instructions,
                |state, ctx, instructions| {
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
                    if !lower_yul_block_stmts(
                        &for_stmt.post_block.statements,
                        state,
                        ctx,
                        instructions,
                    ) {
                        return false;
                    }
                    instructions.push(Instruction::Jump { target: loop_start });
                    instructions.push(Instruction::Label(loop_end));
                    true
                },
            )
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
                instructions.push(Instruction::WordEqual);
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
        YulStatement::Leave(_) => {
            let Some(target) = state.leave_target else {
                return false;
            };
            instructions.push(Instruction::Jump { target });
            true
        }
        // Declarations are hoisted by functions::scope.
        YulStatement::FunctionDefinition(_) => true,
        _ => false,
    };
    if join {
        state.address_slots.clear();
    }
    ok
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
    if let Some(ok) = functions::call(call, 0, state, ctx, instructions) {
        return ok;
    }
    let Some(ordered) = functions::ordered(call, state, ctx, instructions) else {
        return false;
    };
    let call = ordered.as_ref();
    let name = call.id.name.as_str();
    match name {
        "pop" => {
            let [value] = call.arguments.as_slice() else {
                return false;
            };
            if !lower_yul_expression(value, state, ctx, instructions) {
                return false;
            }
            instructions.push(Instruction::Drop(ValueType::Any));
            true
        }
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
            if suffix.name != "slot" || state.yul_locals.contains_key(&id.name) {
                return false;
            }
            // A plain `sstore(x.slot, v)` goes through the generic slot path,
            // which resolves both library storage pointers and the contract's
            // own state variables. Only an array root needs the typed
            // element store below.
            let reference = slots::reference_of(base, state, ctx);
            if !matches!(
                reference.as_ref().map(|r| &r.value_type),
                Some(ValueType::Array(_))
            ) {
                return slots::store(&call.arguments, state, ctx, instructions);
            }
            let Some(reference) = reference else {
                return false;
            };
            if !lower_yul_expression(value, state, ctx, instructions) {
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
            if let Some(array) = arrays::header(&call.arguments[0], state, ctx) {
                return arrays::trim(array, &call.arguments[1], state, ctx, instructions);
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
            let [addr, value] = call.arguments.as_slice() else {
                return false;
            };
            buffers::store_byte(addr, value, state, ctx, instructions)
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
        "calldatacopy" => buffers::copy_calldata(&call.arguments, state, ctx, instructions),
        "keccak256" => {
            if !hash_memory(&call.arguments, state, ctx, instructions) {
                return false;
            }
            instructions.push(Instruction::Drop(ValueType::Any));
            true
        }
        "sload" => {
            if !slots::load(&call.arguments, state, ctx, instructions) {
                return false;
            }
            instructions.push(Instruction::Drop(ValueType::Any));
            true
        }
        "sstore" => slots::store(&call.arguments, state, ctx, instructions),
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
            // `revert(add(32, ptr), mload(ptr))` bubbles a whole `bytes memory`
            // payload — the shape OpenZeppelin's `Address._revert` uses to
            // forward a callee's revert reason. NeoVM has no EVM memory
            // pointer to offset from, so `add` would try to convert the
            // ByteString itself to an integer and fault. Throw the value.
            if let Some(base) =
                buffers::whole_payload(&call.arguments[0], &call.arguments[1], state, ctx)
            {
                if !lower_yul_expression(base, state, ctx, instructions) {
                    return false;
                }
                instructions.push(Instruction::Convert {
                    target: ConvertTarget::ByteArray,
                });
                instructions.push(Instruction::Throw);
                return true;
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
            let n = usize::from(name.as_bytes()[3] - b'0');
            call.arguments.len() == n + 2 && logs::lower(&call.arguments, state, ctx, instructions)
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

/// A flat struct lives as a Neo array. Its Solidity memory representation
/// is one ABI word per field, so hashing the whole struct needs no pointer.
fn hash_memory(
    args: &[solang_parser::pt::YulExpression],
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> bool {
    let [ptr, size] = args else { return false };
    let structure = arrays::variable(ptr)
        .filter(|name| !state.yul_locals.contains_key(*name) && ctx.storage_alias(name).is_none())
        .and_then(|name| ctx.variable_type(name));
    if let Some(ref ty @ ValueType::Struct { ref fields, .. }) = structure {
        if fields.is_empty()
            || !arrays::number(size, fields.len() as u64 * 32)
            || !fields.iter().all(|f| is_static_abi_slot_value_type(&f.ty))
            || !lower_yul_expression(ptr, state, ctx, out)
        {
            return false;
        }
        let slot = ctx.allocate_local("#hash_struct".into(), None);
        out.push(Instruction::StoreLocal(slot));
        if emit_abi_static_slots_from_local(slot, ty, ctx, out) != Some(fields.len()) {
            return false;
        }
        out.push(Instruction::CallBuiltin {
            builtin: BuiltinCall::BytesConcat,
            arg_count: fields.len(),
        });
    } else {
        if !buffers::location(ptr, false, state, ctx, out)
            || !lower_yul_expression(size, state, ctx, out)
        {
            return false;
        }
        out.push(Instruction::Substr);
    }
    out.push(Instruction::CallBuiltin {
        builtin: BuiltinCall::Keccak256,
        arg_count: 1,
    });
    true
}
