//! ## Self-Delegating `delegatecall` / `callcode` Lowering
//!
//! EVM `delegatecall` runs *another* contract's code against the *caller's*
//! storage while keeping `msg.sender` pinned to the original caller. Neo N3
//! has no primitive with that shape, so the compiler used to emit a hard
//! runtime trap (`ABORTMSG`) at every `delegatecall` site.
//!
//! That trap is still correct for cross-contract delegation (proxy / upgrade
//! patterns), which genuinely cannot be expressed on Neo N3. It is *not*
//! correct for the dominant real-world use of `delegatecall`: a contract
//! delegating to **itself**, which is exactly what OpenZeppelin `Multicall`
//! and Uniswap `Multicall_v4` do through
//! `Address.functionDelegateCall(address(this), data[i])`.
//!
//! ### Measured semantics on Neo N3 (Neo Express 3.10.1)
//!
//! | Property | EVM `delegatecall` | Cross-context `System.Contract.Call(self)` | Same-frame dispatch (this module) |
//! |---|---|---|---|
//! | storage context | caller | own contract | own contract |
//! | `msg.sender` | original caller | **contract itself** | original caller |
//! | sub-call failure rolls back | yes | yes | **no** |
//!
//! No single Neo lowering satisfies all three rows, so the compiler picks the
//! same-frame dispatch: preserving caller identity is the *purpose* of
//! `Multicall`, and the missing rollback is unobservable there because both
//! upstream implementations revert the whole batch when a sub-call fails.
//!
//! ### Emitted shape
//!
//! 1. Evaluate the delegation target once and compare it against
//!    `System.Runtime.GetExecutingScriptHash()`. A non-self target still takes
//!    the historical `ABORTMSG` trap.
//! 2. Evaluate the calldata payload once into a local.
//! 3. Read the 4-byte selector and walk a dispatch table built from the
//!    current contract's own external methods (inherited methods included —
//!    `SelectorRegistry::external_methods` is populated from the flattened
//!    contract).
//! 4. Validate the ABI head and every dynamic tail, materialise the decoded
//!    arguments **arg0-first** (the bytecode emitter emits `REVERSEN` before
//!    `CALL_L`), and invoke the method through an internal `CallFunction`.
//! 5. Wrap the invocation in `TRY`/`ENDTRY` so a Solidity `revert` (which
//!    lowers to `THROW`, the catchable Neo opcode) becomes
//!    `(false, revertData)` instead of unwinding the batch.
//!
//! ### Known deviation
//!
//! A reverting self-delegated sub-call does **not** roll back the storage
//! writes it already performed inside this frame. Callers that rely on
//! per-call rollback must compensate explicitly.

use super::*;
use crate::ir::ir_statements::assembly::yul::forwarded_dynamic;
use crate::solidity::ExternalMethod;

/// How an internally invoked, externally callable method leaves its result on
/// the caller's evaluation stack.
enum ReturnShape {
    /// `returns ()` — the epilogue emits a bare `RET`, so nothing is pushed.
    Void,
    /// Multi-return, or a single `T[]` return: the epilogue already produced
    /// EVM-canonical ABI bytes, so the value is used verbatim.
    Encoded,
    /// A single scalar / `bytes` / `string` return, left as a raw Neo item
    /// that still needs an ABI word (or head+tail) encoding.
    Single(ValueType),
}

/// One dispatchable entry in the current contract's own method table.
struct SelfMethod {
    key: [u8; 4],
    /// Type-mangled name the bytecode linker resolves `CALL_L` against.
    neo_name: String,
    /// Declared Solidity parameter count — one argument slot each, because a
    /// struct parameter travels as a single `StackItem::Array`.
    arg_count: usize,
    /// Flattened ABI head words; static tuple fields expand in place.
    words: Vec<ValueType>,
    /// Per declared parameter: `(first head word, word count, needs PACK)`.
    spans: Vec<(usize, usize, bool)>,
    returns: ReturnShape,
}

fn int(n: usize) -> Instruction {
    Instruction::PushLiteral(LiteralValue::int(n))
}

/// Build the self-dispatch table from the contract that owns this lowering
/// context. Only methods that resolve to a compiled, externally callable body
/// with a decodable ABI shape are admitted; everything else is skipped so a
/// selector the table does not cover fails closed at runtime.
fn self_methods(ctx: &LoweringContext) -> Vec<SelfMethod> {
    let owner = ctx.current_contract_name();
    let mut methods = Vec::new();
    for ((name, selector), entry) in &ctx.selector_registry.external_methods {
        if name != owner {
            continue;
        }
        let Some(declaration) = entry.as_ref() else {
            continue;
        };
        if let Some(method) = build_self_method(*selector, declaration, ctx) {
            methods.push(method);
        }
    }
    // `external_methods` is a HashMap — sort so the emitted dispatch order and
    // therefore the compiled script bytes are reproducible.
    methods.sort_by(|a, b| a.key.cmp(&b.key));
    methods
}

fn build_self_method(
    key: [u8; 4],
    declaration: &ExternalMethod,
    ctx: &LoweringContext,
) -> Option<SelfMethod> {
    let arity = declaration.inputs.len();
    if !ctx.function_names.contains(&declaration.name) {
        return None;
    }
    if !ctx.is_externally_callable_fn(&declaration.name, arity) {
        return None;
    }
    let types: Vec<ValueType> = declaration
        .inputs
        .iter()
        .map(|input| forwarded_type(input))
        .collect::<Option<Vec<_>>>()?;
    // Same-arity overloads are type-mangled into distinct neo names. Resolve
    // against the DECLARED input types so `f(uint256)` never dispatches to
    // `f(address)`; an ambiguous bucket is skipped rather than guessed.
    let arg_types: Vec<Option<ValueType>> = types.iter().cloned().map(Some).collect();
    let neo_name = ctx.resolve_overload(&declaration.name, arity, &arg_types, &vec![false; arity])?;

    let mut words = Vec::new();
    let mut spans = Vec::with_capacity(arity);
    for ty in types {
        match ty {
            ValueType::Struct { fields, .. } => {
                spans.push((words.len(), fields.len(), true));
                words.extend(fields.into_iter().map(|field| field.ty));
            }
            other => {
                spans.push((words.len(), 1, false));
                words.push(other);
            }
        }
    }

    Some(SelfMethod {
        key,
        neo_name,
        arg_count: arity,
        words,
        spans,
        returns: return_shape(declaration, ctx)?,
    })
}

fn return_shape(declaration: &ExternalMethod, ctx: &LoweringContext) -> Option<ReturnShape> {
    let Some(neotype) = declaration.output.as_ref() else {
        // `output` is `None` for both void and multi-return declarations.
        return Some(if ctx.is_void_function(&declaration.name) {
            ReturnShape::Void
        } else {
            ReturnShape::Encoded
        });
    };
    let ty = ValueType::from_neotype(neotype);
    match ty {
        // The epilogue wraps a single externally callable ARRAY return in its
        // canonical `offset || length || elements` envelope already.
        ValueType::Array(_) => Some(ReturnShape::Encoded),
        ValueType::Boolean
        | ValueType::Integer { .. }
        | ValueType::Address
        | ValueType::ByteArray { .. }
        | ValueType::String => {
            let encodable = if abi_value_type_is_dynamic(&ty) {
                abi_dynamic_value_type_is_supported(&ty)
            } else {
                abi_static_slot_count(&ty) == Some(1)
            };
            encodable.then_some(ReturnShape::Single(ty))
        }
        _ => None,
    }
}

/// Reject a malformed ABI frame before any argument is pushed, so a rejected
/// payload leaves the evaluation stack untouched. Mirrors the static-word
/// checks in `yul::forwarded::dispatch`.
fn validate_words(
    data: &Instruction,
    types: &[ValueType],
    failed: usize,
    out: &mut Vec<Instruction>,
) {
    for (i, ty) in types.iter().enumerate() {
        let start = 4 + i * 32;
        let (pos, pad) = match *ty {
            ValueType::Address => (start, 12),
            ValueType::Integer { signed: true, bits } if bits < 256 => {
                // A signed ABI word has a prefix of all zeroes or all ones
                // matching the first significant byte's sign bit.
                let pad = 32 - bits as usize / 8;
                out.extend([
                    data.clone(),
                    int(start),
                    int(pad),
                    Instruction::Substr,
                    Instruction::Convert {
                        target: ConvertTarget::ByteArray,
                    },
                    Instruction::Convert {
                        target: ConvertTarget::Integer,
                    },
                    int(0),
                    data.clone(),
                    int(start + pad),
                    Instruction::ArrayGet,
                    int(7),
                    Instruction::BinaryOp(BinaryOperator::Shr),
                    Instruction::BinaryOp(BinaryOperator::Sub),
                    Instruction::BinaryOp(BinaryOperator::Eq),
                    Instruction::JumpIf { target: failed },
                ]);
                continue;
            }
            ValueType::Boolean => {
                out.extend([
                    data.clone(),
                    int(start + 31),
                    Instruction::ArrayGet,
                    int(2),
                    Instruction::BinaryOp(BinaryOperator::Lt),
                    Instruction::JumpIf { target: failed },
                ]);
                (start, 31)
            }
            ValueType::ByteArray { fixed_len: Some(n) } => (start + n as usize, 32 - n as usize),
            ValueType::Integer {
                signed: false,
                bits,
            } => (start, 32 - bits as usize / 8),
            _ => continue,
        };
        if pad > 0 {
            out.extend([
                data.clone(),
                int(pos),
                int(pad),
                Instruction::Substr,
                Instruction::Convert {
                    target: ConvertTarget::ByteArray,
                },
                Instruction::Convert {
                    target: ConvertTarget::Integer,
                },
                Instruction::LogicalNot,
                Instruction::JumpIf { target: failed },
            ]);
        }
    }
}

/// Push one decoded argument per declared parameter, **arg0 first**.
///
/// `Instruction::CallFunction` emits `REVERSEN(arg_count)` before `CALL_L`, so
/// the callee's `INITSLOT` binds `arg0` from the top of the stack. This is the
/// opposite of `yul::forwarded::dispatch`, which pushes in reverse index order
/// and `PACK`s an argument array for `System.Contract.Call`.
fn materialize_args(
    data: &Instruction,
    method: &SelfMethod,
    slots: &[Option<usize>],
    out: &mut Vec<Instruction>,
) {
    for &(first_word, len, pack) in &method.spans {
        // `PACK` builds index 0 from the TOP of the stack, so a tuple's fields
        // must be pushed last-to-first to land in declaration order.
        for offset in (0..len).rev() {
            let i = first_word + offset;
            if let Some(slot) = slots[i] {
                out.push(Instruction::LoadLocal(slot));
                continue;
            }
            let ty = &method.words[i];
            let start = 4 + i * 32;
            match *ty {
                ValueType::ByteArray { fixed_len: Some(n) } => out.extend([
                    data.clone(),
                    int(start),
                    int(n as usize),
                    Instruction::Substr,
                    Instruction::Convert {
                        target: ConvertTarget::ByteArray,
                    },
                ]),
                ValueType::Boolean => out.extend([
                    data.clone(),
                    int(start + 31),
                    Instruction::ArrayGet,
                    Instruction::Convert {
                        target: ConvertTarget::Boolean,
                    },
                ]),
                _ => {
                    let padding = if *ty == ValueType::Address { 12 } else { 0 };
                    out.extend([
                        data.clone(),
                        int(start + padding),
                        int(32 - padding),
                        Instruction::Substr,
                        Instruction::Convert {
                            target: ConvertTarget::Buffer,
                        },
                        Instruction::Dup,
                        Instruction::ReverseItems,
                        Instruction::Convert {
                            target: match ty {
                                ValueType::Address => ConvertTarget::ByteArray,
                                _ => ConvertTarget::Integer,
                            },
                        },
                    ]);
                }
            }
        }
        if pack {
            out.extend([int(len), Instruction::Pack]);
        }
    }
}

/// Lower `target.delegatecall(data)` / `target.callcode(data)` as a same-frame
/// internal dispatch when `target` turns out to be this contract.
///
/// Returns `None` when the contract exposes no dispatchable method of its own,
/// leaving the caller to emit the historical runtime trap.
pub(crate) fn try_lower_self_delegate(
    inner: &Expression,
    payload: &Expression,
    which: &str,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> Option<bool> {
    // `delegatecall` is state-modifying by nature, so solc rejects it in
    // view/pure functions. A same-frame dispatch would let a read-only method
    // reach a mutating one, so keep the historical trap there and let the
    // caller emit it.
    if ctx.is_safe {
        return None;
    }
    let methods = self_methods(ctx);
    if methods.is_empty() {
        return None;
    }

    let snapshot = out.len();
    let id = ctx.next_label();

    // Evaluate the delegation target exactly once. OpenZeppelin routes it
    // through `Address.functionDelegateCall(address target, bytes data)`, so
    // the receiver is an opaque `address` parameter and the self-check has to
    // happen at runtime.
    if !lower_expression(inner, ctx, out) {
        out.truncate(snapshot);
        return Some(false);
    }
    let target = ctx.allocate_local(format!("#self_delegate_target_{id}"), None);
    out.push(Instruction::StoreLocal(target));

    let result = ctx.allocate_local(format!("#self_delegate_result_{id}"), None);
    let ok = ctx.allocate_local(format!("#self_delegate_ok_{id}"), None);

    let not_self = ctx.next_label();
    let end = ctx.next_label();
    let self_done = ctx.next_label();
    let failed = ctx.next_label();

    out.extend([
        Instruction::LoadLocal(target),
        Instruction::CallBuiltin {
            builtin: BuiltinCall::Syscall("System.Runtime.GetExecutingScriptHash".into()),
            arg_count: 0,
        },
        Instruction::BinaryOp(BinaryOperator::Eq),
        // `JumpIf` branches when the condition is FALSE — i.e. a non-self
        // target falls through to the trap below.
        Instruction::JumpIf { target: not_self },
    ]);

    if !lower_expression(payload, ctx, out) {
        out.truncate(snapshot);
        return Some(false);
    }
    let data_slot = ctx.allocate_local(format!("#self_delegate_data_{id}"), None);
    out.push(Instruction::StoreLocal(data_slot));
    let data = Instruction::LoadLocal(data_slot);

    let selector = ctx.allocate_local(format!("#self_delegate_selector_{id}"), None);
    out.extend([
        data.clone(),
        Instruction::GetSize,
        int(4),
        Instruction::BinaryOp(BinaryOperator::Ge),
        Instruction::JumpIf { target: failed },
        data.clone(),
        int(0),
        int(4),
        Instruction::Substr,
        Instruction::Convert {
            target: ConvertTarget::ByteArray,
        },
        Instruction::StoreLocal(selector),
    ]);

    for method in &methods {
        let next = ctx.next_label();
        out.extend([
            Instruction::LoadLocal(selector),
            Instruction::PushLiteral(LiteralValue::ByteArray(method.key.to_vec())),
            Instruction::BinaryOp(BinaryOperator::Eq),
            Instruction::JumpIf { target: next },
        ]);

        // Head/tail validation runs OUTSIDE the TRY frame so a malformed
        // payload takes the plain failure path instead of unwinding a frame.
        let slots = forwarded_dynamic::decode(&data, &method.words, failed, ctx, out);
        validate_words(&data, &method.words, failed, out);

        let caught = ctx.next_label();
        let branch_done = ctx.next_label();
        out.push(Instruction::Try {
            catch_target: caught,
        });
        materialize_args(&data, method, &slots, out);
        out.push(Instruction::CallFunction {
            name: method.neo_name.clone(),
            arg_count: method.arg_count,
        });
        match &method.returns {
            ReturnShape::Void => {
                out.push(Instruction::PushLiteral(LiteralValue::ByteArray(Vec::new())))
            }
            ReturnShape::Encoded => out.push(Instruction::Convert {
                target: ConvertTarget::ByteArray,
            }),
            ReturnShape::Single(ty) => {
                if emit_abi_encode_single_stack_value_for_type(ty, ctx, out).is_none() {
                    out.truncate(snapshot);
                    return None;
                }
            }
        }
        out.extend([
            Instruction::StoreLocal(result),
            Instruction::PushLiteral(LiteralValue::Boolean(true)),
            Instruction::StoreLocal(ok),
            Instruction::EndTry {
                target: branch_done,
            },
            Instruction::Label(caught),
            // The catch handler receives the raw revert payload, which is the
            // EVM `returndata` a failed low-level call surfaces.
            Instruction::Convert {
                target: ConvertTarget::ByteArray,
            },
            Instruction::StoreLocal(result),
            Instruction::PushLiteral(LiteralValue::Boolean(false)),
            Instruction::StoreLocal(ok),
            Instruction::EndTry {
                target: branch_done,
            },
            Instruction::Label(branch_done),
            Instruction::Jump { target: self_done },
            Instruction::Label(next),
        ]);
    }

    out.extend([
        Instruction::Label(failed),
        Instruction::PushLiteral(LiteralValue::ByteArray(Vec::new())),
        Instruction::StoreLocal(result),
        Instruction::PushLiteral(LiteralValue::Boolean(false)),
        Instruction::StoreLocal(ok),
        Instruction::Label(self_done),
        Instruction::Jump { target: end },
        Instruction::Label(not_self),
        Instruction::PushLiteral(LiteralValue::ByteArray(
            format!("{which} to a target other than this contract is not supported on Neo N3")
                .into_bytes(),
        )),
        Instruction::AbortMsg,
        Instruction::PushLiteral(LiteralValue::ByteArray(Vec::new())),
        Instruction::StoreLocal(result),
        Instruction::PushLiteral(LiteralValue::Boolean(false)),
        Instruction::StoreLocal(ok),
        Instruction::Label(end),
        Instruction::LoadLocal(result),
        Instruction::Dup,
        Instruction::StoreReturnData,
        Instruction::LoadLocal(ok),
        int(2),
        Instruction::Pack,
    ]);

    ctx.record_warning_with_suggestion(
        format!(
            "{which} is lowered to a same-frame internal dispatch when the target is this \
             contract: msg.sender and the storage context are preserved, but a reverting \
             sub-call does NOT roll back the storage writes it already made in this frame"
        ),
        "OpenZeppelin Multicall and Uniswap Multicall_v4 revert the whole batch on sub-call \
         failure, so the deviation is unobservable there. If you depend on per-call rollback, \
         compensate explicitly or replace the delegation with a cross-contract call.",
    );

    Some(true)
}
