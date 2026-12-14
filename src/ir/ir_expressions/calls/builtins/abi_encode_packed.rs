//! ## ABI Encoding — Packed Mode
//!
//! Helpers extracted from `abi_encode.rs` to keep the orchestration module
//! under the 800-line limit. This module covers Solidity `abi.encodePacked()`
//! lowering, which concatenates each argument's minimal encoding (no padding
//! to 32-byte slots, no head/tail indirection).
//!
//! Functions are `pub(crate)` and re-exported from `builtins` so the main
//! `abi_encode` module can access them through a single namespace.

use super::*;

pub(crate) fn lower_abi_encode_packed_args_direct_from_slice(
    args: &[Expression],
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> Option<bool> {
    if args.is_empty() {
        instructions.push(Instruction::PushLiteral(
            LiteralValue::ByteArray(Vec::new()),
        ));
        return Some(true);
    }

    let pre_len = instructions.len();
    for arg in args {
        match lower_packed_abi_bytes_for_expr(arg, ctx, instructions) {
            Some(true) => {}
            Some(false) => {
                instructions.truncate(pre_len);
                return Some(false);
            }
            None => {
                // An argument whose type the direct path cannot infer aborts
                // the whole lowering, and the caller then re-lowers every
                // argument through the runtime handler. Leaving the arguments
                // already emitted here would stack a duplicate of each of them,
                // which the caller's `BytesConcat` does not consume — a stack
                // imbalance that faults the whole invocation.
                instructions.truncate(pre_len);
                return None;
            }
        }
    }

    instructions.push(Instruction::CallBuiltin {
        builtin: BuiltinCall::BytesConcat,
        arg_count: args.len(),
    });
    Some(true)
}

pub(crate) fn lower_packed_abi_bytes_for_expr(
    expr: &Expression,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> Option<bool> {
    let value_type = infer_type_from_expression(expr, ctx)?;
    // Packed mode has no offsets, so it can only concatenate types whose
    // encoding is a plain fixed-width run. Reject the rest up front instead of
    // falling through to the generic runtime handler, which used to emit
    // instruction bytes or zero-filled words for them.
    if let Some(what) = packed_mode_rejection(&value_type) {
        ctx.record_error_with_suggestion(
            format!("Type not supported in packed mode: `abi.encodePacked` cannot encode {what}"),
            "pass the fields individually, or use `abi.encode` which emits the head+tail layout",
        );
        return Some(false);
    }
    // An integer-backed `bytesN` literal/constant packs as exactly its N
    // big-endian bytes — not the little-endian integer backing (which would be
    // reversed and the wrong width). Canonicalize before the generic path.
    if try_lower_bytesn_literal_canonical(expr, &value_type, ctx, instructions) {
        return Some(true);
    }
    let pre_len = instructions.len();
    if !lower_expression(expr, ctx, instructions) {
        return Some(false);
    }

    let lowered = match value_type {
        ValueType::Integer { bits, signed } => {
            instructions.push(Instruction::AbiInteger {
                width: (bits / 8) as usize,
                sign_extend: signed || bits == 256,
            });
            Some(true)
        }
        ValueType::Boolean | ValueType::Address => {
            instructions.push(Instruction::AbiInteger {
                width: if value_type == ValueType::Boolean {
                    1
                } else {
                    20
                },
                sign_extend: false,
            });
            Some(true)
        }
        ValueType::ByteArray { fixed_len: Some(_) }
        | ValueType::ByteArray { fixed_len: None }
        | ValueType::String => Some(true),
        ValueType::Array(element_type) if is_static_abi_type_value(&element_type) => {
            emit_abi_packed_static_array(&element_type, ctx, instructions)?;
            Some(true)
        }
        _ => None,
    };

    if lowered.is_none() {
        instructions.truncate(pre_len);
    }
    lowered
}

/// What `abi.encodePacked` cannot encode, phrased for a diagnostic. `None`
/// means the type packs as a plain fixed-width concatenation.
///
/// solc 0.8.30 rejects every one of these with "Type not supported in packed
/// mode": a struct (even all-static), an array whose element needs an offset
/// (`bytes[]`, `string[]`, `T[][]`, `T[][N]`) and an array of structs. It
/// accepts scalars, `bytes` / `string`, and arrays of fixed-width elements
/// (`uint256[]`, `bytes32[]`, `uint256[2][]`).
///
/// `ValueType::Array` does not record a fixed length, so `uint256[2][]` — which
/// solc accepts — is indistinguishable from `uint256[][]`, which it rejects.
/// Rejecting both is the safe side: the packed emitter cannot produce correct
/// bytes for either.
fn packed_mode_rejection(ty: &ValueType) -> Option<String> {
    match ty {
        ValueType::Struct { name, .. } => Some(format!("struct `{name}`")),
        ValueType::Array(element) => packed_element_rejection(element),
        ValueType::Mapping { .. } => Some("a mapping".to_string()),
        _ => None,
    }
}

fn packed_element_rejection(element: &ValueType) -> Option<String> {
    match element {
        ValueType::Struct { name, .. } => Some(format!("an array of struct `{name}`")),
        ValueType::String | ValueType::ByteArray { fixed_len: None } => {
            Some("an array with a dynamic element".to_string())
        }
        ValueType::Array(_) => Some("a nested array".to_string()),
        ValueType::Mapping { .. } => Some("an array of mappings".to_string()),
        _ => None,
    }
}
