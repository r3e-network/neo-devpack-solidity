//! ## Low-Level Call Lowering (`address.call`, `address.staticcall`, `address.delegatecall`)
//!
//! This module lowers EVM-style low-level calls into Neo N3 runtime operations.
//! It handles signature resolution, precompile dispatch, pseudo-runtime
//! emulation, and re-encoding of return data.
//!
//! ### Pipeline
//!
//! | Section | Purpose |
//! |---------|---------|
//! | Signature parsing | Resolve `abi.encodeWithSignature` / `abi.encodeCall` payloads to method names |
//! | Call data resolution | Parse low-level call payload into (method, arguments) |
//! | Target resolution | Map target addresses to precompile indices or pseudo-runtime indices |
//! | Emit helpers | Build VM instructions for success tuples and staticcall dispatch |
//! | Precompile support | Precompile index naming, error recording, staticcall emission |
//! | Main dispatch | `try_lower_low_level_address_call` — the main entry point |
//! | Return data | Re-encode return data after a call completes |

use super::*;
pub(crate) fn try_lower_low_level_address_call(
    func: &Expression,
    args: &[Expression],
    attached_value: Option<usize>,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> Option<bool> {
    // Limited low-level call support:
    // `address.call(abi.encodeWithSignature("foo(T1,T2)", a, b))`
    // `address.staticcall(abi.encodeWithSignature("foo(T1,T2)", a, b))`
    // `address.delegatecall(abi.encodeWithSignature("foo(T1,T2)", a, b))`
    // `bytes data = abi.encodeWithSignature(...); address.call(data)`
    // `bytes data = abi.encodeWithSelector(...); address.staticcall(data)`
    //
    // These are lowered into Neo `System.Contract.Call` invocations and return
    // `(success, Serialize(ret))`, mirroring Solidity's `(bool, bytes)` low-level calls.
    // We wrap only the contract call itself in NeoVM TRY/ENDTRY so that callee faults
    // become `success=false` with empty return data, while local evaluation errors still
    // abort execution.
    if let Expression::MemberAccess(_, inner, member) = func {
        let member_name = member.name.as_str();
        let is_staticcall = member_name == "staticcall";
        let is_delegatecall = member_name == "delegatecall";
        let is_callcode = member_name == "callcode";
        // Task #101 — delegatecall is not supported on Neo N3; there is no
        // semantic equivalent. Previously the compiler emitted a warning and
        // silently lowered `target.delegatecall(data)` to `System.Contract.Call`,
        // which runs the callee's bytecode in the CALLEE's storage context —
        // the inverse of EVM semantics. That silent miscompile broke EIP-1967 /
        // OpenZeppelin TransparentProxy / UUPS / Beacon proxy patterns at
        // runtime with no user-visible warning. We now reject the construct at
        // compile time so users are forced to rewrite using Neo's upgrade
        // primitive (ContractManagement.update) or inheritance. `.callcode` is
        // the deprecated EVM symmetric form and receives the same treatment.
        if (is_delegatecall || is_callcode) && args.len() == 1 {
            let which = if is_delegatecall {
                "delegatecall"
            } else {
                "callcode"
            };
            // Self-delegation — the OpenZeppelin `Multicall` / Uniswap
            // `Multicall_v4` shape, which routes through
            // `Address.functionDelegateCall(address(this), data)` — IS
            // expressible on Neo N3 as a same-frame internal dispatch. It
            // keeps `msg.sender` and the storage context pinned to this
            // contract. See `self_delegate.rs` for the measured semantics and
            // the documented rollback deviation.
            //
            // The receiver is an opaque `address` parameter in that helper, so
            // the self-check happens at runtime; a non-self target still falls
            // through to the trap below.
            if let Some(result) =
                try_lower_self_delegate(inner, &args[0], which, ctx, instructions)
            {
                return Some(result);
            }
            // Neo N3 has no semantic equivalent for delegatecall — you cannot
            // execute another contract's code against the caller's storage.
            // Previously the compiler rejected this at compile time, which
            // is correct *if* the user is actually trying to use delegatecall
            // semantics. But many real-world contracts only include
            // delegatecall through dead inheritance paths (every contract
            // that imports OZ Address.sol gets `functionDelegateCall` in its
            // function table even if it never calls it). Reject at runtime
            // instead, via ABORTMSG — the contract compiles, deploys, and
            // only fails if execution actually reaches the delegatecall.
            //
            // Compile-time guards are still emitted as warnings so users
            // know they need to rewrite proxy/upgrade patterns. Note that
            // this still doesn't silently miscompile to a wrong-storage
            // System.Contract.Call (which was the original Task #101 bug);
            // it's a hard runtime trap.
            ctx.record_warning_with_suggestion(
                format!(
                    "{which} is not supported on Neo N3; the compiler emitted \
                     a runtime trap at this call site — invoking this code \
                     path will revert. Use ContractManagement.update for \
                     upgradeability or inherit the target contract instead."
                ),
                "Neo N3 has no semantic equivalent for delegatecall/callcode: there \
				 is no way to execute another contract's code against the caller's \
				 storage. Rewrite proxy/upgrade patterns using ContractManagement.update, \
				 or replace delegation with inheritance (library calls / abstract \
				 contracts) or explicit cross-contract calls via address.call().",
            );
            instructions.push(Instruction::PushLiteral(LiteralValue::ByteArray(
                format!("{which} is not supported on Neo N3").into_bytes(),
            )));
            instructions.push(Instruction::AbortMsg);
            // Push a `(bool, bytes)` tuple shape so downstream stack
            // consumers see a well-typed value. The abort traps before
            // these literals are observed at runtime.
            instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                BigInt::from(2u8),
            )));
            instructions.push(Instruction::NewArray {
                element_type: ValueType::Any,
            });
            return Some(true);
        }
        if (member_name == "call" || is_staticcall) && args.len() == 1 {
            if ctx.is_safe && member_name == "call" {
                // This arm only fires for `.call`; delegatecall has its own
                // handler/message above, so don't mention it here.
                ctx.record_error(
                    "address.call(...) is not allowed in view/pure functions; use address.staticcall(...) or an external view/pure interface call",
                );
                return Some(false);
            }

            let target = system_target(inner, ctx);
            if is_staticcall {
                if target == Some(SystemTarget::History) {
                    return Some(emit_history_call(&args[0], ctx, instructions));
                }
                if let Some(index) = pseudo_runtime_index_from_target(inner.as_ref()) {
                    if let Some(ok) =
                        emit_pseudo_runtime_staticcall(index, &args[0], ctx, instructions)
                    {
                        return Some(ok);
                    }
                }
            }

            // Only static calls use the dedicated byte adapters. Reject
            // unsupported precompiles before trying generic ABI forwarding.
            if let Some(SystemTarget::Precompile(idx)) = target {
                if matches!(idx, 0x06..=0x09) {
                    record_unsupported_precompile_error(idx, member_name, ctx);
                    return Some(false);
                }

                if is_staticcall {
                    if let Some(ok) = emit_precompile_staticcall(idx, &args[0], ctx, instructions) {
                        if ok {
                            instructions.extend([
                                Instruction::Dup,
                                Instruction::PushLiteral(LiteralValue::int(1)),
                                Instruction::ArrayGet,
                                Instruction::StoreReturnData,
                            ]);
                        }
                        return Some(ok);
                    }
                }
            }

            let resolved = match parse_low_level_call_data(&args[0], ctx) {
                Ok(Some((method, inputs))) => {
                    let output = low_level_output(&args[0], &method, inputs.len(), ctx);
                    Some((method, output, None, inputs))
                }
                Ok(None) => resolve_call_data_local(&args[0], ctx)
                    .map(|(slot, method, output)| (method, output, Some(slot), Vec::new())),
                Err(message) => {
                    ctx.record_error(message);
                    return Some(false);
                }
            };
            if let Some((method, output, saved, inputs)) = resolved {
                use Instruction::{
                    CallBuiltin, Convert, EndTry, GetSize, IsType, JumpIf, Label, LoadLocal,
                    NewArray, Pack, PushLiteral, StoreLocal, Try,
                };
                let int = |n: usize| PushLiteral(LiteralValue::int(n));
                // Read before `method` is moved into the literal below.
                let output_is_encoded = low_level_output_is_encoded(&method, ctx);
                if !lower_expression(inner, ctx, instructions) {
                    return Some(false);
                }
                instructions.push(PushLiteral(LiteralValue::String(method.into_bytes())));
                if let Some(slot) = saved {
                    instructions.push(LoadLocal(slot));
                } else if inputs.is_empty() {
                    instructions.extend([
                        int(0),
                        NewArray {
                            element_type: ValueType::Any,
                        },
                        CallBuiltin {
                            builtin: BuiltinCall::NativeCall {
                                contract: NativeContract::StdLib,
                                method: "serialize".into(),
                            },
                            arg_count: 1,
                        },
                    ]);
                } else {
                    for input in &inputs {
                        if !lower_expression(input, ctx, instructions) {
                            return Some(false);
                        }
                    }
                    instructions.push(CallBuiltin {
                        builtin: BuiltinCall::AbiEncode,
                        arg_count: inputs.len(),
                    });
                }
                let catch = ctx.next_label();
                let data = ctx.allocate_local(format!("#call_result_{catch}"), None);
                let done = ctx.next_label();
                let ok = ctx.allocate_local(format!("#call_ok_{done}"), None);
                // Evaluate the target and arguments exactly once even when
                // Neo cannot deliver the attached value. Never dispatch a
                // zero-value substitute for a requested payment.
                if let Some(amount) = attached_value {
                    let send = ctx.next_label();
                    instructions.extend([
                        LoadLocal(amount),
                        JumpIf { target: send },
                        Instruction::Drop(ValueType::Any),
                        Instruction::Drop(ValueType::Any),
                        Instruction::Drop(ValueType::Any),
                        PushLiteral(LiteralValue::ByteArray(Vec::new())),
                        StoreLocal(data),
                        PushLiteral(LiteralValue::Boolean(false)),
                        StoreLocal(ok),
                        Instruction::Jump { target: done },
                        Label(send),
                    ]);
                }
                instructions.push(Try {
                    catch_target: catch,
                });
                if is_staticcall {
                    instructions.extend([
                        int(5),
                        CallBuiltin {
                            builtin: BuiltinCall::ContractCallWithFlags,
                            arg_count: 4,
                        },
                    ]);
                } else {
                    instructions.push(CallBuiltin {
                        builtin: BuiltinCall::ContractCall,
                        arg_count: 3,
                    });
                }
                instructions.push(StoreLocal(data));
                if let Some(ty) = output {
                    let empty = ctx.next_label();
                    instructions.extend([LoadLocal(data), GetSize, JumpIf { target: empty }]);
                    emit_reencoded_low_level_return_data(
                        data,
                        &ty,
                        output_is_encoded,
                        ctx,
                        instructions,
                    );
                    instructions.push(Label(empty));
                }
                // Reverts already carry their own bytes. Keep them intact for
                // both the Solidity tuple and later Yul returndata reads.
                //
                // A bare `revert()` lowers to `PUSHNULL; THROW`, so the caught
                // item is null, and `CONVERT` leaves it typed `Any` on a real
                // node — the caller's `bytes` encoding then faults with
                // "Invalid type for SIZE: Any". Solidity's bare revert has
                // EMPTY returndata, so normalise anything that is not already
                // a ByteString to an empty one instead of converting it.
                let not_bytes = ctx.next_label();
                let stored = ctx.next_label();
                instructions.extend([
                    PushLiteral(LiteralValue::Boolean(true)),
                    StoreLocal(ok),
                    EndTry { target: done },
                    Label(catch),
                    // `Convert` keeps a revert's own payload as a ByteString
                    // (that is how `revert("boom")` arrives). It cannot turn a
                    // bare `revert()`'s null into one on a real node — the
                    // result stays typed `Any` and the caller's `bytes`
                    // encoding faults with "Invalid type for SIZE: Any".
                    Convert {
                        target: ConvertTarget::ByteArray,
                    },
                    Instruction::Dup,
                    IsType {
                        target: ConvertTarget::ByteArray,
                    },
                    // IR `JumpIf` branches when the condition is FALSE, so
                    // this jumps on "not a ByteString".
                    JumpIf { target: not_bytes },
                    Instruction::Jump { target: stored },
                    Label(not_bytes),
                    Instruction::Drop(ValueType::Any),
                    PushLiteral(LiteralValue::ByteArray(Vec::new())),
                    Label(stored),
                    StoreLocal(data),
                    PushLiteral(LiteralValue::Boolean(false)),
                    StoreLocal(ok),
                    EndTry { target: done },
                    Label(done),
                    LoadLocal(data),
                    Instruction::Dup,
                    Instruction::StoreReturnData,
                    LoadLocal(ok),
                    int(2),
                    Pack,
                ]);
                return Some(true);
            }

            if forward_solidity(
                inner,
                &args[0],
                is_staticcall,
                attached_value,
                ctx,
                instructions,
            )
            .is_some()
            {
                return Some(true);
            }

            // Keep the empty-payload compatibility result for zero value.
            // Reset returndata even when the preceding call returned bytes.
            if is_empty_low_level_payload(&args[0]) {
                if !lower_expression(inner, ctx, instructions) {
                    return Some(false);
                }
                instructions.extend([
                    Instruction::Drop(ValueType::Any),
                    Instruction::PushLiteral(LiteralValue::ByteArray(Vec::new())),
                    Instruction::Dup,
                    Instruction::StoreReturnData,
                ]);
                if let Some(amount) = attached_value {
                    instructions.extend([Instruction::LoadLocal(amount), Instruction::LogicalNot]);
                } else {
                    instructions.push(Instruction::PushLiteral(LiteralValue::Boolean(true)));
                }
                instructions.extend([
                    Instruction::PushLiteral(LiteralValue::int(2)),
                    Instruction::Pack,
                ]);
                return Some(true);
            }

            // Opaque `bytes memory` payloads prevent static method-name
            // inference. We can't emit a real `System.Contract.Call`, but we
            // also don't want to refuse compilation outright — many real-world
            // contracts (every OZ contract that imports `Address.sol`, every
            // Safe handler that relays generic calldata) just transitively
            // include opaque-call helpers as dead code that's never reached
            // from the entry points the user actually deploys.
            //
            // Compromise: emit a warning at compile time, then lower the call
            // to a runtime trap (`ABORTMSG`) that surfaces a clear diagnostic
            // if execution ever reaches this point. The contract compiles,
            // unrelated functions work, and only the specific opaque-call
            // path fails — at runtime, not at compile time. Manifest
            // permission analysis won't see a `System.Contract.Call` here,
            // which is fine because no call is actually emitted.
            ctx.record_warning_with_suggestion(
                format!(
                    "address.{member_name}(<opaque bytes>) cannot be statically \
                     lowered to a Neo N3 contract call because the method name \
                     is not known at compile time. The compiler emitted a \
                     runtime trap at this call site — invoking it will revert.",
                ),
                "rewrite the payload as a literal `abi.encodeWithSignature(\"method(T1,T2)\", a, b)` \
                 or `abi.encodeCall(Iface.method, (a, b))` at the call site so the compiler can \
                 lower a real System.Contract.Call and emit the correct permission entry.",
            );
            // Push a static error message and ABORTMSG. ABORTMSG halts the
            // current invocation with that message — equivalent to an EVM
            // revert with reason.
            instructions.push(Instruction::PushLiteral(LiteralValue::ByteArray(
                format!("opaque address.{member_name}(<bytes>) is not lowerable on Neo N3")
                    .into_bytes(),
            )));
            instructions.push(Instruction::AbortMsg);
            // Per the (bool success, bytes returndata) shape that callers
            // expect, push a default tuple so any pending stack consumers see
            // a well-typed value before the abort traps execution. The
            // abort happens BEFORE these literals would actually be read,
            // but the IR-level type checker (and any downstream peephole
            // optimizer that walks past the abort) wants a typed result.
            instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                BigInt::from(2u8),
            )));
            instructions.push(Instruction::NewArray {
                element_type: ValueType::Any,
            });
            return Some(true);
        }
    }

    None
}
