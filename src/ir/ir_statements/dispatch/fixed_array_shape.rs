use super::*;

/// Task #185 — parse a Solidity return type string like `uint[3][2]` into
/// its nested fixed-size dimensions in OUTER-FIRST order (matches Solidity
/// source convention: `uint[3][2]` is an array of 2 arrays of 3 uints, so
/// this returns `vec![2, 3]`).
///
/// Returns `None` when:
/// - the type isn't a nested fixed-size array (contains `[]` dynamic, or is
///   a scalar/struct),
/// - any dimension is non-numeric or zero,
/// - the leaf element type is not a static 32-byte ABI primitive (uintN/
///   intN/address/bool/bytesN); nested dynamics (string/bytes/T[]) or
///   structs would require recursive tail encoding and fall back to the
///   generic `AbiEncode(1)` path.
///
/// Mutates nothing. Whitespace-tolerant. Ignores trailing " memory" /
/// " calldata" / " storage" markers that `format!("{}", pt::Type)` may emit
/// on parameters.
pub(crate) fn parse_nested_fixed_array_shape(ty_str: &str) -> Option<Vec<usize>> {
    // Strip any storage-location suffix and surrounding whitespace.
    let cleaned: String = ty_str
        .chars()
        .filter(|c| !c.is_ascii_whitespace())
        .collect();
    let base = cleaned
        .strip_suffix("memory")
        .or_else(|| cleaned.strip_suffix("calldata"))
        .or_else(|| cleaned.strip_suffix("storage"))
        .unwrap_or(&cleaned);

    // Walk from the rightmost `[N]` inward, collecting dimensions. Solidity
    // source order `uint[3][2]` parses as `(uint[3])[2]`: the RIGHTMOST
    // bracket pair is the OUTERMOST dimension (here `[2]` → outer dim 2),
    // with each inner `[N]` one step closer to the leaf scalar type. Because
    // we walk right-to-left (outer first) and push in that order, the final
    // vector is ALREADY in outer-first order — no reversal needed.
    let (dims_outer_first, leaf) = parse_fixed_array_dim_string_with_leaf(base)?;

    if dims_outer_first.is_empty() {
        return None;
    }

    // Leaf type must be a static 32-byte ABI primitive. Anything else
    // (string / bytes / T[] / structs / mappings) needs dynamic-tail
    // encoding and falls outside this flat path.
    if !is_static_32_byte_leaf_type(&leaf) {
        return None;
    }

    Some(dims_outer_first)
}

/// Parse only the fixed-size bracket chain of a Solidity type string
/// (`uint256[2][3]` → outer-first `[3, 2]`), returning the remaining leaf
/// type text alongside the dimensions. Unlike [`parse_nested_fixed_array_shape`]
/// this does not constrain the leaf type: the caller resolves the leaf from
/// the IR `ValueType`, which also covers struct fields and fixed-bytes leaves.
pub(crate) fn parse_fixed_array_dim_string_with_leaf(
    ty_str: &str,
) -> Option<(Vec<usize>, String)> {
    let cleaned: String = ty_str
        .chars()
        .filter(|c| !c.is_ascii_whitespace())
        .collect();
    let base = cleaned
        .strip_suffix("memory")
        .or_else(|| cleaned.strip_suffix("calldata"))
        .or_else(|| cleaned.strip_suffix("storage"))
        .unwrap_or(&cleaned);

    let mut remaining = base;
    let mut dims_outer_first: Vec<usize> = Vec::new();
    while let Some(close_idx) = remaining.rfind(']') {
        if close_idx + 1 != remaining.len() {
            return None;
        }
        let open_idx = remaining.rfind('[')?;
        if open_idx >= close_idx {
            return None;
        }
        let dim_text = &remaining[open_idx + 1..close_idx];
        if dim_text.is_empty() {
            // Dynamic array `T[]` — cannot flat-encode at compile time.
            return None;
        }
        let dim: usize = dim_text.parse().ok()?;
        if dim == 0 {
            return None;
        }
        dims_outer_first.push(dim);
        remaining = &remaining[..open_idx];
    }
    if dims_outer_first.is_empty() {
        return None;
    }
    Some((dims_outer_first, remaining.to_string()))
}

/// Element type remaining after peeling the declared fixed dimensions `dims`
/// (outermost first) from `value_type`. Returns `None` if the type does not
/// have enough array layers. Extra inner array layers mean the fixed array's
/// element is itself a dynamic array (`uint256[][2]`), which is a dynamic ABI
/// type, not a static leaf.
pub(crate) fn fixed_array_element_type(
    value_type: &ValueType,
    dims: &[usize],
) -> Option<ValueType> {
    let mut current = value_type;
    for _ in dims {
        let ValueType::Array(inner) = current else {
            return None;
        };
        current = inner.as_ref();
    }
    Some(current.clone())
}

/// Static ABI leaf of a fixed-size array with declared bounds `dims`. Unlike
/// the old all-layers leaf helper this peels exactly `dims.len()`
/// layers, so fixed arrays whose element is a dynamic array/bytes/string are
/// correctly rejected as static.
pub(crate) fn fixed_array_static_leaf_type_ctx(
    value_type: &ValueType,
    dims: &[usize],
    ctx: &LoweringContext,
) -> Option<ValueType> {
    let leaf = fixed_array_element_type(value_type, dims)?;
    is_static_abi_type_value_ctx(&leaf, ctx).then_some(leaf)
}

pub(crate) fn array_leaf_static_value_type(value_type: &ValueType) -> Option<ValueType> {
    let mut current = value_type;
    while let ValueType::Array(inner) = current {
        current = inner.as_ref();
    }
    if is_static_abi_type_value(current) {
        Some(current.clone())
    } else {
        None
    }
}

/// Task #185 — predicate for scalar Solidity types whose EVM canonical
/// encoding is a single 32-byte BE-padded slot. Matches the signature used
/// by `abi_is_dynamic` / `abi_pad32_be` in the runtime's StdLib handler so
/// the flat-array return path only fires for cases where the runtime's
/// static fast-path produces correct output.
pub(crate) fn is_static_32_byte_leaf_type(ty: &str) -> bool {
    let compact = ty.trim();
    match compact {
        "uint" | "int" | "address" | "bool" => true,
        _ => {
            if let Some(width) = compact
                .strip_prefix("uint")
                .or_else(|| compact.strip_prefix("int"))
            {
                if let Ok(bits) = width.parse::<u32>() {
                    return bits > 0 && bits <= 256 && bits.is_multiple_of(8);
                }
            }
            if let Some(width) = compact.strip_prefix("bytes") {
                if let Ok(len) = width.parse::<u32>() {
                    return (1..=32).contains(&len);
                }
            }
            false
        }
    }
}

/// Read the declared dimensions of a fixed-size array from a variable
/// declaration's type, outermost dimension first — the AST counterpart of
/// [`parse_nested_fixed_array_shape`], for locals whose declared type is only
/// available as a `solang_parser` expression (`uint256[2][3] memory a`).
///
/// Solidity source order nests right-to-left, so `uint256[2][3]` is an array
/// of 3 arrays of 2: walking from the outermost `ArraySubscript` inwards
/// yields `vec![3, 2]`. Any dimension without a literal bound (`T[]`) or a
/// non-literal bound makes this `None`, because the value's size is then not
/// known at compile time.
pub(crate) fn declared_fixed_array_dims(ty: &Expression) -> Option<Vec<usize>> {
    let mut dims_outer_first: Vec<usize> = Vec::new();
    let mut current = ty;
    while let Expression::ArraySubscript(_, inner, Some(length)) = current {
        let Expression::NumberLiteral(_, literal, _, _) = length.as_ref() else {
            return None;
        };
        let dim: usize = literal.parse().ok()?;
        if dim == 0 {
            return None;
        }
        dims_outer_first.push(dim);
        current = inner.as_ref();
    }

    if dims_outer_first.is_empty() {
        return None;
    }
    Some(dims_outer_first)
}

/// Cap on the number of 32-byte words a flat fixed-array encoding may unroll.
/// A pathological type such as `uint256[1000000000][1000000000]` must not
/// make the compiler emit billions of instructions; real contracts stay far
/// below this.
pub(crate) const MAX_FIXED_ARRAY_LEAVES: usize = 65_536;

/// Emit the EVM-canonical encoding of a fixed-size array whose value is on the
/// top of the stack: one 32-byte word per leaf, row-major, with **no** offset
/// word and **no** length prefix.
///
/// solc encodes a fixed-size array as a STATIC type, so `abi.encode(uint256[2])`
/// is the 64-byte concatenation of its elements while `abi.encode(uint256[])`
/// is `offset || length || elements`. `ValueType::Array` collapses both shapes,
/// so callers resolve the bounds (`parse_nested_fixed_array_shape` /
/// [`declared_fixed_array_dims`]) and pass them here.
///
/// Returns the number of words left on the stack, or `None` when the shape is
/// unencodable (empty, above the leaf cap, or a leaf that is not a static ABI
/// type) — in which case the caller must roll its own emission back.
pub(crate) fn emit_abi_fixed_array_flat_slots(
    dims: &[usize],
    leaf_type: &ValueType,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> Option<usize> {
    let total_leaves: usize = dims
        .iter()
        .try_fold(1usize, |acc, dim| acc.checked_mul(*dim))
        .filter(|total| *total > 0 && *total <= MAX_FIXED_ARRAY_LEAVES)?;
    if dims.is_empty() || !is_static_abi_type_value_ctx(leaf_type, ctx) {
        return None;
    }
    let leaf_slots = abi_static_slot_count_ctx(leaf_type, ctx)?;
    if leaf_slots == 0 {
        return None;
    }

    // Stash the array so every leaf traversal can start from the same base.
    let tmp_id = ctx.next_label();
    let array_local = ctx.allocate_local(format!("__flat_fixed_arr_{tmp_id}"), None);
    instructions.push(Instruction::StoreLocal(array_local));

    let mut coordinate = vec![0usize; dims.len()];
    loop {
        instructions.push(Instruction::LoadLocal(array_local));
        for &index in &coordinate {
            instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                BigInt::from(index as u64),
            )));
            instructions.push(Instruction::ArrayGet);
        }
        // A leaf can be a scalar (one slot) or an all-static struct (several
        // inline words); `emit_static_slots_for_stack_value` handles both and
        // reports the words it left on the stack.
        let emitted = emit_static_slots_for_stack_value(leaf_type, ctx, instructions)?;
        if emitted != leaf_slots {
            return None;
        }

        // Advance to the next leaf, incrementing the innermost dimension
        // first and carrying into the outer ones until all are exhausted.
        let mut cursor = dims.len();
        let mut done = true;
        while cursor > 0 {
            cursor -= 1;
            coordinate[cursor] += 1;
            if coordinate[cursor] < dims[cursor] {
                done = false;
                break;
            }
            coordinate[cursor] = 0;
        }
        if done {
            break;
        }
    }

    Some(total_leaves * leaf_slots)
}
