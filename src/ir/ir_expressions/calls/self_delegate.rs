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

/// Parameter types this lowering can decode from a selector-prefixed ABI
/// frame: everything the Yul forwarding path accepts, plus a
/// single-dimensional `T[]` whose elements are scalars, `bytes` or `string`.
///
/// `T[]` matters because the batch entry points themselves take one:
/// OpenZeppelin `Multicall.multicall(bytes[])` and every Uniswap
/// `Multicall_v4` overload are array-parameter methods, so a contract that
/// exposes nothing else would otherwise fall back to the trap entirely.
///
/// Nested arrays, fixed-size arrays and tuples containing arrays need an
/// offset-of-offset layout this decoder does not emit. Such a method stays
/// out of the dispatch table, so its selector fails closed instead of
/// dispatching to a mis-decoded call.
fn self_param_type(input: &str) -> Option<ValueType> {
    let Some(element) = input.strip_suffix("[]") else {
        return forwarded_type(input);
    };
    let element = element.trim();
    // `[N]`-suffixed and tuple elements are not decoded here.
    if element.ends_with(']') || element.starts_with('(') || element.contains(',') {
        return None;
    }
    let ty = forwarded_type(element)?;
    match ty {
        ValueType::Integer { .. }
        | ValueType::Boolean
        | ValueType::Address
        | ValueType::String
        | ValueType::ByteArray { .. } => Some(ValueType::Array(Box::new(ty))),
        // Struct / array / mapping / Any elements need the layouts above.
        _ => None,
    }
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
        .map(|input| self_param_type(input))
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

/// NeoVM caps the evaluation stack at 2048 items and a decoded array is built
/// from stack items, so refuse a length that could not be packed back.
const MAX_DECODED_ARRAY_ITEMS: usize = 1024;

/// Read the big-endian ABI word at `pos` as an offset or length, rejecting
/// values that do not fit a NeoVM item. Mirrors
/// `yul::forwarded_dynamic::read_index`.
fn emit_read_index(
    data: &Instruction,
    pos: Instruction,
    failed: usize,
    out: &mut Vec<Instruction>,
) {
    out.extend([
        data.clone(),
        pos.clone(),
        int(28),
        Instruction::Substr,
        Instruction::Convert {
            target: ConvertTarget::ByteArray,
        },
        Instruction::PushLiteral(LiteralValue::ByteArray(vec![0; 28])),
        Instruction::BinaryOp(BinaryOperator::Eq),
        Instruction::JumpIf { target: failed },
        data.clone(),
        pos,
        int(28),
        Instruction::BinaryOp(BinaryOperator::Add),
        int(4),
        Instruction::Substr,
        Instruction::Convert {
            target: ConvertTarget::Buffer,
        },
        Instruction::Dup,
        Instruction::ReverseItems,
        Instruction::Convert {
            target: ConvertTarget::Integer,
        },
    ]);
}

/// Validate the ABI head and every dynamic tail of a selector-prefixed frame,
/// leaving each dynamic argument in a local and returning the slot per word.
///
/// This replaces `yul::forwarded_dynamic::decode` for the self-delegating
/// path. That decoder models a dynamic argument as one contiguous
/// `length || bytes` segment and requires the frame to end exactly there. An
/// array argument is a `length || element heads || element tails` region
/// instead, so the frame walk has to handle it here.
fn decode_frame(
    data: &Instruction,
    types: &[ValueType],
    failed: usize,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> Vec<Option<usize>> {
    let head = 4 + types.len() * 32;
    let mut slots = vec![None; types.len()];
    let dynamic = types.iter().any(abi_value_type_is_dynamic);
    out.extend([
        data.clone(),
        Instruction::GetSize,
        int(head),
        Instruction::BinaryOp(if dynamic {
            BinaryOperator::Ge
        } else {
            BinaryOperator::Eq
        }),
        Instruction::JumpIf { target: failed },
    ]);
    if !dynamic {
        return slots;
    }
    let id = ctx.next_label();
    let cursor = ctx.allocate_local(format!("#tail_{id}"), None);
    out.extend([int(head), Instruction::StoreLocal(cursor)]);
    for (i, ty) in types.iter().enumerate() {
        if !abi_value_type_is_dynamic(ty) {
            continue;
        }
        let arg = ctx.allocate_local(format!("#dynamic_{id}_{i}"), None);
        slots[i] = Some(arg);
        // The head word is an offset relative to the end of the selector, so it
        // must address the next unconsumed tail position exactly.
        emit_read_index(data, int(4 + i * 32), failed, out);
        out.extend([
            Instruction::LoadLocal(cursor),
            int(4),
            Instruction::BinaryOp(BinaryOperator::Sub),
            Instruction::BinaryOp(BinaryOperator::Eq),
            Instruction::JumpIf { target: failed },
        ]);
        match ty {
            ValueType::Array(element) => {
                emit_decode_array(data, element, arg, cursor, failed, ctx, out)
            }
            _ => emit_decode_bytes(data, arg, cursor, failed, ctx, out),
        }
    }
    out.extend([
        data.clone(),
        Instruction::GetSize,
        Instruction::LoadLocal(cursor),
        Instruction::BinaryOp(BinaryOperator::Eq),
        Instruction::JumpIf { target: failed },
    ]);
    slots
}

/// Decode one `length || bytes || zero padding` tail segment starting at
/// `cursor`, advancing `cursor` past it and storing the payload in `arg`.
///
/// The payload lands in a local before the padding check runs, so a rejected
/// segment leaves the evaluation stack untouched.
fn emit_decode_bytes(
    data: &Instruction,
    arg: usize,
    cursor: usize,
    failed: usize,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) {
    let id = ctx.next_label();
    let size = ctx.allocate_local(format!("#length_{id}"), None);
    let padded = ctx.allocate_local(format!("#padded_{id}"), None);
    out.extend([
        Instruction::LoadLocal(cursor),
        int(32),
        Instruction::BinaryOp(BinaryOperator::Add),
        data.clone(),
        Instruction::GetSize,
        Instruction::BinaryOp(BinaryOperator::Le),
        Instruction::JumpIf { target: failed },
    ]);
    emit_read_index(data, Instruction::LoadLocal(cursor), failed, out);
    out.extend([
        Instruction::StoreLocal(size),
        Instruction::LoadLocal(size),
        int(0),
        Instruction::BinaryOp(BinaryOperator::Ge),
        Instruction::JumpIf { target: failed },
        Instruction::LoadLocal(size),
        data.clone(),
        Instruction::GetSize,
        Instruction::BinaryOp(BinaryOperator::Le),
        Instruction::JumpIf { target: failed },
        // Advance past the length word, then round the payload up to a word.
        Instruction::LoadLocal(cursor),
        int(32),
        Instruction::BinaryOp(BinaryOperator::Add),
        Instruction::StoreLocal(cursor),
        Instruction::LoadLocal(size),
        int(31),
        Instruction::BinaryOp(BinaryOperator::Add),
        int(32),
        Instruction::BinaryOp(BinaryOperator::Div),
        int(32),
        Instruction::BinaryOp(BinaryOperator::Mul),
        Instruction::StoreLocal(padded),
        Instruction::LoadLocal(cursor),
        Instruction::LoadLocal(padded),
        Instruction::BinaryOp(BinaryOperator::Add),
        data.clone(),
        Instruction::GetSize,
        Instruction::BinaryOp(BinaryOperator::Le),
        Instruction::JumpIf { target: failed },
        data.clone(),
        Instruction::LoadLocal(cursor),
        Instruction::LoadLocal(size),
        Instruction::Substr,
        Instruction::Convert {
            target: ConvertTarget::ByteArray,
        },
    ]);
    out.push(Instruction::StoreLocal(arg));
    out.extend([
        // The padding bytes must be zero.
        data.clone(),
        Instruction::LoadLocal(cursor),
        Instruction::LoadLocal(size),
        Instruction::BinaryOp(BinaryOperator::Add),
        Instruction::LoadLocal(padded),
        Instruction::LoadLocal(size),
        Instruction::BinaryOp(BinaryOperator::Sub),
        Instruction::Substr,
        Instruction::Convert {
            target: ConvertTarget::Integer,
        },
        Instruction::LogicalNot,
        Instruction::JumpIf { target: failed },
        Instruction::LoadLocal(cursor),
        Instruction::LoadLocal(padded),
        Instruction::BinaryOp(BinaryOperator::Add),
        Instruction::StoreLocal(cursor),
    ]);
}

/// Check one `length || bytes || zero padding` segment at `cursor` and advance
/// `cursor` past it **without** pushing the payload. Array decoding validates
/// the whole region first so the materialising pass can run branch-free.
fn emit_validate_bytes_tail(
    data: &Instruction,
    cursor: usize,
    failed: usize,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) {
    let id = ctx.next_label();
    let size = ctx.allocate_local(format!("#vlength_{id}"), None);
    let padded = ctx.allocate_local(format!("#vpadded_{id}"), None);
    out.extend([
        Instruction::LoadLocal(cursor),
        int(32),
        Instruction::BinaryOp(BinaryOperator::Add),
        data.clone(),
        Instruction::GetSize,
        Instruction::BinaryOp(BinaryOperator::Le),
        Instruction::JumpIf { target: failed },
    ]);
    emit_read_index(data, Instruction::LoadLocal(cursor), failed, out);
    out.extend([
        Instruction::StoreLocal(size),
        Instruction::LoadLocal(size),
        int(0),
        Instruction::BinaryOp(BinaryOperator::Ge),
        Instruction::JumpIf { target: failed },
        Instruction::LoadLocal(size),
        data.clone(),
        Instruction::GetSize,
        Instruction::BinaryOp(BinaryOperator::Le),
        Instruction::JumpIf { target: failed },
        Instruction::LoadLocal(cursor),
        int(32),
        Instruction::BinaryOp(BinaryOperator::Add),
        Instruction::StoreLocal(cursor),
        Instruction::LoadLocal(size),
        int(31),
        Instruction::BinaryOp(BinaryOperator::Add),
        int(32),
        Instruction::BinaryOp(BinaryOperator::Div),
        int(32),
        Instruction::BinaryOp(BinaryOperator::Mul),
        Instruction::StoreLocal(padded),
        Instruction::LoadLocal(cursor),
        Instruction::LoadLocal(padded),
        Instruction::BinaryOp(BinaryOperator::Add),
        data.clone(),
        Instruction::GetSize,
        Instruction::BinaryOp(BinaryOperator::Le),
        Instruction::JumpIf { target: failed },
        // The padding bytes must be zero.
        data.clone(),
        Instruction::LoadLocal(cursor),
        Instruction::LoadLocal(size),
        Instruction::BinaryOp(BinaryOperator::Add),
        Instruction::LoadLocal(padded),
        Instruction::LoadLocal(size),
        Instruction::BinaryOp(BinaryOperator::Sub),
        Instruction::Substr,
        Instruction::Convert {
            target: ConvertTarget::Integer,
        },
        Instruction::LogicalNot,
        Instruction::JumpIf { target: failed },
        Instruction::LoadLocal(cursor),
        Instruction::LoadLocal(padded),
        Instruction::BinaryOp(BinaryOperator::Add),
        Instruction::StoreLocal(cursor),
    ]);
}

/// Push the payload of the segment at `cursor` and advance `cursor` past it.
///
/// Emits **no** failure branch: `emit_validate_bytes_tail` already proved the
/// segment well formed, and abandoning a pushed element would unbalance the
/// caller's stack.
fn emit_materialize_bytes_tail(
    data: &Instruction,
    cursor: usize,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) {
    let id = ctx.next_label();
    let size = ctx.allocate_local(format!("#mlength_{id}"), None);
    emit_static_word(
        data,
        Instruction::LoadLocal(cursor),
        &ValueType::Integer {
            signed: false,
            bits: 256,
        },
        out,
    );
    out.extend([
        Instruction::StoreLocal(size),
        Instruction::LoadLocal(cursor),
        int(32),
        Instruction::BinaryOp(BinaryOperator::Add),
        Instruction::StoreLocal(cursor),
        data.clone(),
        Instruction::LoadLocal(cursor),
        Instruction::LoadLocal(size),
        Instruction::Substr,
        Instruction::Convert {
            target: ConvertTarget::ByteArray,
        },
        Instruction::LoadLocal(cursor),
        Instruction::LoadLocal(size),
        int(31),
        Instruction::BinaryOp(BinaryOperator::Add),
        int(32),
        Instruction::BinaryOp(BinaryOperator::Div),
        int(32),
        Instruction::BinaryOp(BinaryOperator::Mul),
        Instruction::BinaryOp(BinaryOperator::Add),
        Instruction::StoreLocal(cursor),
    ]);
}

/// Decode a `T[]` tail region at `cursor` into a NeoVM array in `arg`.
///
/// Static elements occupy one head word each. Dynamic elements (`bytes` /
/// `string`) get one offset word each relative to the region start, followed
/// by their own `length || bytes` segments.
fn emit_decode_array(
    data: &Instruction,
    element: &ValueType,
    arg: usize,
    cursor: usize,
    failed: usize,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) {
    let id = ctx.next_label();
    let count = ctx.allocate_local(format!("#count_{id}"), None);
    let index = ctx.allocate_local(format!("#index_{id}"), None);
    let base = ctx.allocate_local(format!("#base_{id}"), None);
    let pos = ctx.allocate_local(format!("#pos_{id}"), None);

    out.extend([
        Instruction::LoadLocal(cursor),
        int(32),
        Instruction::BinaryOp(BinaryOperator::Add),
        data.clone(),
        Instruction::GetSize,
        Instruction::BinaryOp(BinaryOperator::Le),
        Instruction::JumpIf { target: failed },
    ]);
    emit_read_index(data, Instruction::LoadLocal(cursor), failed, out);
    out.extend([
        Instruction::StoreLocal(count),
        Instruction::LoadLocal(count),
        int(0),
        Instruction::BinaryOp(BinaryOperator::Ge),
        Instruction::JumpIf { target: failed },
        Instruction::LoadLocal(count),
        int(MAX_DECODED_ARRAY_ITEMS),
        Instruction::BinaryOp(BinaryOperator::Le),
        Instruction::JumpIf { target: failed },
        Instruction::LoadLocal(cursor),
        int(32),
        Instruction::BinaryOp(BinaryOperator::Add),
        Instruction::StoreLocal(base),
        int(0),
        Instruction::StoreLocal(index),
    ]);

    let element_is_dynamic = abi_value_type_is_dynamic(element);
    // Element offsets are relative to the region start, so the running
    // position is tracked separately from `base`.
    let run = ctx.allocate_local(format!("#run_{id}"), None);
    if element_is_dynamic {
        out.extend([
            Instruction::LoadLocal(base),
            Instruction::LoadLocal(count),
            int(32),
            Instruction::BinaryOp(BinaryOperator::Mul),
            Instruction::BinaryOp(BinaryOperator::Add),
            Instruction::StoreLocal(run),
            Instruction::LoadLocal(run),
            data.clone(),
            Instruction::GetSize,
            Instruction::BinaryOp(BinaryOperator::Le),
            Instruction::JumpIf { target: failed },
        ]);
        let head_check = ctx.next_label();
        let done = ctx.next_label();
        out.extend([
            Instruction::Label(head_check),
            Instruction::LoadLocal(index),
            Instruction::LoadLocal(count),
            Instruction::BinaryOp(BinaryOperator::Lt),
            // `JumpIf` branches when the condition is FALSE — the loop ends.
            Instruction::JumpIf { target: done },
            Instruction::LoadLocal(base),
            Instruction::LoadLocal(index),
            int(32),
            Instruction::BinaryOp(BinaryOperator::Mul),
            Instruction::BinaryOp(BinaryOperator::Add),
            Instruction::StoreLocal(pos),
        ]);
        emit_read_index(data, Instruction::LoadLocal(pos), failed, out);
        out.extend([
            // An array is a length word followed by a tuple of its elements,
            // so an element offset is measured from the element head area —
            // `base`, one word past the length word. Measured against solc
            // 0.8.30: `bytes[]` of two payloads encodes
            // `length || 64 || 128 || ...`, with the first payload at
            // `base + 64`.
            Instruction::LoadLocal(run),
            Instruction::LoadLocal(base),
            Instruction::BinaryOp(BinaryOperator::Sub),
            Instruction::BinaryOp(BinaryOperator::Eq),
            Instruction::JumpIf { target: failed },
        ]);
        emit_validate_bytes_tail(data, run, failed, ctx, out);
        out.extend([
            Instruction::LoadLocal(index),
            int(1),
            Instruction::BinaryOp(BinaryOperator::Add),
            Instruction::StoreLocal(index),
            Instruction::Jump {
                target: head_check,
            },
            Instruction::Label(done),
            Instruction::LoadLocal(run),
            Instruction::StoreLocal(cursor),
        ]);
    } else {
        // Static elements are one head word each, so the region is fully
        // bounded by the length word; nothing is read before materialising.
        out.extend([
            Instruction::LoadLocal(base),
            Instruction::LoadLocal(count),
            int(32),
            Instruction::BinaryOp(BinaryOperator::Mul),
            Instruction::BinaryOp(BinaryOperator::Add),
            data.clone(),
            Instruction::GetSize,
            Instruction::BinaryOp(BinaryOperator::Le),
            Instruction::JumpIf { target: failed },
            Instruction::LoadLocal(base),
            Instruction::LoadLocal(count),
            int(32),
            Instruction::BinaryOp(BinaryOperator::Mul),
            Instruction::BinaryOp(BinaryOperator::Add),
            Instruction::StoreLocal(cursor),
        ]);
    }

    // Second pass: materialise the elements. Every bound was checked above, so
    // this loop emits no failure branch — a value already on the stack must
    // never be abandoned by a jump, because the caller expects a balanced
    // `(bool, bytes)` pair after the call site.
    out.extend([int(0), Instruction::StoreLocal(index)]);
    if element_is_dynamic {
        out.extend([
            Instruction::LoadLocal(base),
            Instruction::LoadLocal(count),
            int(32),
            Instruction::BinaryOp(BinaryOperator::Mul),
            Instruction::BinaryOp(BinaryOperator::Add),
            Instruction::StoreLocal(run),
        ]);
    }
    // Allocate the result up front and fill it in place, the way
    // `abi_decode_dynamic` builds a decoded array. Pushing one element per
    // iteration and `PACK`ing at the end grows the evaluation stack on every
    // lap, and the manifest permission dataflow joins abstract states by stack
    // depth, so it never converges on such a loop.
    let array = ctx.allocate_local(
        format!("#array_{id}"),
        Some(ValueType::Array(Box::new(element.clone()))),
    );
    out.extend([
        Instruction::LoadLocal(count),
        Instruction::NewArray {
            element_type: element.clone(),
        },
        Instruction::StoreLocal(array),
    ]);
    let walk = ctx.next_label();
    let walked = ctx.next_label();
    out.extend([
        Instruction::Label(walk),
        Instruction::LoadLocal(index),
        Instruction::LoadLocal(count),
        Instruction::BinaryOp(BinaryOperator::Lt),
        Instruction::JumpIf { target: walked },
        // `SETITEM` pops the item, then the key, then the collection.
        Instruction::LoadLocal(array),
        Instruction::LoadLocal(index),
    ]);
    if element_is_dynamic {
        emit_materialize_bytes_tail(data, run, ctx, out);
    } else {
        out.extend([
            Instruction::LoadLocal(base),
            Instruction::LoadLocal(index),
            int(32),
            Instruction::BinaryOp(BinaryOperator::Mul),
            Instruction::BinaryOp(BinaryOperator::Add),
            Instruction::StoreLocal(pos),
        ]);
        emit_static_word(data, Instruction::LoadLocal(pos), element, out);
    }
    out.extend([
        Instruction::ArraySet,
        Instruction::LoadLocal(index),
        int(1),
        Instruction::BinaryOp(BinaryOperator::Add),
        Instruction::StoreLocal(index),
        Instruction::Jump { target: walk },
        Instruction::Label(walked),
        Instruction::LoadLocal(array),
        Instruction::StoreLocal(arg),
    ]);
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
            emit_static_word(data, int(4 + i * 32), &method.words[i], out);
        }
        if pack {
            out.extend([int(len), Instruction::Pack]);
        }
    }
}

/// Decode one static ABI word into the Neo item an internal method expects.
/// `pos` addresses the word's first byte inside the frame.
fn emit_static_word(
    data: &Instruction,
    pos: Instruction,
    ty: &ValueType,
    out: &mut Vec<Instruction>,
) {
    out.push(data.clone());
    match *ty {
        ValueType::ByteArray { fixed_len: Some(n) } => {
            push_pos(&pos, 0, out);
            out.extend([
                int(n as usize),
                Instruction::Substr,
                Instruction::Convert {
                    target: ConvertTarget::ByteArray,
                },
            ]);
        }
        ValueType::Boolean => {
            // The canonical encoding keeps the value in the last byte.
            push_pos(&pos, 31, out);
            out.extend([
                Instruction::ArrayGet,
                Instruction::Convert {
                    target: ConvertTarget::Boolean,
                },
            ]);
        }
        ValueType::Address => {
            // The word is left-padded with 12 zero bytes and the 20 significant
            // bytes keep the order Neo uses internally (the same order
            // `GetExecutingScriptHash` returns), so this slice is NOT reversed.
            push_pos(&pos, 12, out);
            out.extend([
                int(20),
                Instruction::Substr,
                Instruction::Convert {
                    target: ConvertTarget::ByteArray,
                },
            ]);
        }
        _ => {
            let padding = if *ty == ValueType::Address { 12 } else { 0 };
            push_pos(&pos, padding, out);
            out.extend([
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

/// Push `pos + delta`, folding the addition into a literal when possible.
fn push_pos(pos: &Instruction, delta: usize, out: &mut Vec<Instruction>) {
    out.push(pos.clone());
    if delta != 0 {
        out.extend([int(delta), Instruction::BinaryOp(BinaryOperator::Add)]);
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
        let slots = decode_frame(&data, &method.words, failed, ctx, out);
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
