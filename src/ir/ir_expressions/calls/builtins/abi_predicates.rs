use super::*;

pub(crate) fn manifest_type_name(ty: ManifestType) -> &'static str {
    match ty {
        ManifestType::Integer => "Integer",
        ManifestType::Boolean => "Boolean",
        ManifestType::String => "String",
        ManifestType::Hash160 => "Hash160",
        ManifestType::Hash256 => "Hash256",
        ManifestType::ByteArray => "ByteArray",
        ManifestType::Array => "Array",
        ManifestType::Map => "Map",
        ManifestType::Any => "Any",
    }
}

pub(crate) fn value_type_satisfies_manifest_type(
    actual: &ValueType,
    expected: ManifestType,
) -> Option<bool> {
    if expected == ManifestType::Any {
        return Some(true);
    }

    match actual {
        ValueType::Any => None,
        ValueType::Integer { .. } => Some(expected == ManifestType::Integer),
        ValueType::Boolean => Some(expected == ManifestType::Boolean),
        ValueType::String => Some(matches!(
            expected,
            ManifestType::String | ManifestType::ByteArray
        )),
        ValueType::Address => Some(matches!(
            expected,
            ManifestType::Hash160 | ManifestType::ByteArray
        )),
        ValueType::ByteArray { fixed_len } => match expected {
            ManifestType::Hash160 => Some(matches!(fixed_len, Some(20))),
            ManifestType::Hash256 => Some(matches!(fixed_len, Some(32))),
            ManifestType::ByteArray => Some(true),
            _ => Some(false),
        },
        ValueType::Array(_) => Some(expected == ManifestType::Array),
        ValueType::Mapping { .. } => Some(expected == ManifestType::Map),
        ValueType::Struct { .. } => Some(expected == ManifestType::Array),
    }
}

pub(crate) fn extract_string_literal(expr: &Expression) -> Option<String> {
    match expr {
        Expression::StringLiteral(parts) => {
            Some(String::from_utf8_lossy(&string_literal_bytes(parts)).to_string())
        }
        _ => None,
    }
}

pub(crate) fn extract_abi_encode_args(expr: &Expression) -> Option<&[Expression]> {
    let Expression::FunctionCall(_, func, args) = expr else {
        return None;
    };

    let Expression::MemberAccess(_, inner, member) = func.as_ref() else {
        return None;
    };
    let Expression::Variable(base) = inner.as_ref() else {
        return None;
    };

    if base.name == "abi"
        && (member.name == "encode" || member.name == "encodePacked" || member.name == "encodeCall")
    {
        Some(args.as_slice())
    } else {
        None
    }
}

/// Task #124 — true iff a `ValueType` is a STATIC EVM ABI type (all-static
/// structs fold to per-field 32-byte slots, no offset/length header). Mirrors
/// the `is_static_abi_type` predicate used by `abi_decode_expected_static_bytes`
/// but operates on the IR `ValueType` rather than a solang `PtType`.
pub(crate) fn is_static_abi_type_value(ty: &ValueType) -> bool {
    match ty {
        ValueType::Integer { .. } => true,
        ValueType::Boolean => true,
        ValueType::Address => true,
        ValueType::ByteArray { fixed_len: Some(_) } => true,
        // Unknown-width bytes arrays (`bytes memory`), strings, arrays, and
        // mappings are dynamic and must keep the head+tail layout.
        ValueType::ByteArray { fixed_len: None } => false,
        ValueType::String => false,
        ValueType::Array(_) => false,
        ValueType::Mapping { .. } => false,
        // A struct is static iff every field is, recursively — solc's tuple
        // rule, and the same rule `abi_value_type_is_dynamic` already applies.
        // Answering `false` here made a nested all-static struct fall out of
        // the static-slot path entirely, so its fields reached the runtime
        // `AbiEncode` handler and were serialised as a Neo `Array` instead of
        // ABI words.
        ValueType::Struct { fields, .. } => {
            !fields.is_empty()
                && fields
                    .iter()
                    .all(|field| is_static_abi_type_value(&field.ty))
        }
        ValueType::Any => false,
    }
}

/// Predicate matching dynamic ABI value types whose `abi.decode` lowering
/// is implemented by [`emit_abi_decode_dynamic_top_level`] /
/// [`emit_abi_decode_dynamic_tuple_member`].
///
/// Currently: `string`, `bytes` (= `ByteArray { fixed_len: None }`), and
/// `T[]` where `T` is a static ABI type (uint/int/address/bool/bytesN, or
/// an all-static struct occupying `abi_static_slot_count(T)` slots per
/// element) OR a supported dynamic type — i.e. nested-dynamic shapes
/// (`string[]`, `bytes[]`, `T[][]`) walked via
/// [`emit_abi_decode_nested_array_tail_runtime`]. The recursion mirrors the
/// ENCODE side's `abi_dynamic_value_type_is_supported` exactly, so every
/// canonically-encoded shape round-trips through `abi.decode`.
pub(crate) fn abi_dynamic_decode_value_type_is_supported(value_type: &ValueType) -> bool {
    match value_type {
        ValueType::ByteArray { fixed_len: None } | ValueType::String => true,
        ValueType::Array(element_type) => {
            abi_static_slot_count(element_type).is_some()
                || abi_dynamic_decode_value_type_is_supported(element_type)
        }
        // Dynamic struct: decodable when every field is static or a supported
        // dynamic shape (mirrors the encode-side predicate).
        ValueType::Struct { fields, .. } => {
            fields.iter().any(|f| abi_value_type_is_dynamic(&f.ty))
                && fields.iter().all(|f| {
                    abi_static_slot_count(&f.ty).is_some()
                        || abi_dynamic_decode_value_type_is_supported(&f.ty)
                })
        }
        _ => false,
    }
}

pub(crate) fn abi_static_slot_count(value_type: &ValueType) -> Option<usize> {
    match value_type {
        // A nested field occupies its own flattened run of words, so the count
        // is the SUM over fields, not the field count.
        ValueType::Struct { fields, .. } if !fields.is_empty() => fields
            .iter()
            .map(|field| abi_static_slot_count(&field.ty))
            .sum::<Option<usize>>(),
        other if is_static_abi_type_value(other) => Some(1),
        _ => None,
    }
}

pub(crate) fn abi_value_type_is_dynamic(value_type: &ValueType) -> bool {
    match value_type {
        ValueType::ByteArray { fixed_len: None } | ValueType::String | ValueType::Array(_) => true,
        // A struct is dynamic iff any field is (recursively) dynamic — solc's
        // tuple rule. An all-static struct stays static (a flat run of inline
        // head slots); a struct with a string/bytes/array/dynamic-struct field
        // needs the head+tail layout.
        ValueType::Struct { fields, .. } => fields.iter().any(|f| abi_value_type_is_dynamic(&f.ty)),
        _ => false,
    }
}

/// True when `expr` contains a Solidity tuple literal (`(a, b)`), at any depth
/// reachable through the argument's own structure.
///
/// solc rejects a tuple literal passed to `abi.encodeWithSelector` /
/// `abi.encodeWithSignature` with "This type cannot be encoded." — a tuple
/// literal has no ABI type of its own, so there is no canonical encoding for
/// it. We used to accept it silently and let it fall through to the runtime
/// `AbiEncode` handler, which produced Neo serialization instead of ABI words.
pub(crate) fn contains_tuple_literal(expr: &Expression) -> bool {
    match expr {
        Expression::List(_, _) => true,
        Expression::Parenthesis(_, inner) => contains_tuple_literal(inner),
        // A tuple literal can also sit inside a call's argument list, which is
        // how `((v, v), v)` reaches us.
        Expression::FunctionCall(_, _, args) => args.iter().any(contains_tuple_literal),
        Expression::NamedFunctionCall(_, _, args) => {
            args.iter().any(|arg| contains_tuple_literal(&arg.expr))
        }
        _ => false,
    }
}

pub(crate) fn abi_dynamic_value_type_is_supported(value_type: &ValueType) -> bool {
    match value_type {
        ValueType::ByteArray { fixed_len: None } | ValueType::String => true,
        // A `T[]` is encodable when its elements are either fixed-width
        // (head-only, e.g. `uint256[]`) or themselves a supported dynamic
        // shape (head+tail, e.g. `string[]`, `bytes[]`, `uint256[][]`). The
        // recursion mirrors `emit_abi_dynamic_tail_for_value_type`.
        ValueType::Array(element_type) => {
            abi_static_slot_count(element_type).is_some()
                || abi_dynamic_value_type_is_supported(element_type)
        }
        // Dynamic struct (has ≥1 dynamic field): encodable when EVERY field is
        // itself encodable (static or supported-dynamic). Encoded as a tuple.
        ValueType::Struct { fields, .. } => {
            fields.iter().any(|f| abi_value_type_is_dynamic(&f.ty))
                && fields.iter().all(|f| {
                    abi_static_slot_count(&f.ty).is_some()
                        || abi_dynamic_value_type_is_supported(&f.ty)
                })
        }
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// Context-aware ABI classification
//
// `ValueType::Array` collapses `T[N]` and `T[]`, so the declared bound of a
// struct field lives in `LoweringContext::struct_fixed_array_bounds`. These
// variants consult that table: a struct field declared `T[N]` with a static
// leaf is a STATIC ABI type (inline words, no offset and no length prefix),
// exactly as solc encodes it. The context-free predicates above keep their
// previous conservative behaviour for call sites that only have a type.
// ---------------------------------------------------------------------------

/// Number of 32-byte slots a struct field occupies when it is a static ABI
/// type. A fixed-size array field contributes `product(dims) * leaf_slots`;
/// every other field defers to [`abi_static_slot_count_ctx`]. Returns `None`
/// for dynamic (or unencodable) fields.
pub(crate) fn abi_struct_field_static_slots_ctx(
    ctx: &LoweringContext,
    struct_name: &str,
    field: &StructField,
) -> Option<usize> {
    if let Some(dims) = ctx.struct_field_fixed_dims(struct_name, &field.name) {
        let leaves = dims
            .iter()
            .try_fold(1usize, |acc, dim| acc.checked_mul(*dim))?;
        if leaves == 0 || leaves > MAX_FIXED_ARRAY_LEAVES {
            return None;
        }
        // The IR type has one `Array` layer per bracket pair; its leaf must
        // itself be static for the fixed array to be a static ABI type.
        let mut current = &field.ty;
        let mut layers = 0usize;
        while let ValueType::Array(inner) = current {
            current = inner.as_ref();
            layers += 1;
        }
        if layers != dims.len() {
            return None;
        }
        let leaf_slots = match current {
            ValueType::Struct { .. } => abi_static_slot_count_ctx(current, ctx)?,
            other if is_static_abi_type_value_ctx(other, ctx) => 1,
            _ => return None,
        };
        return leaves.checked_mul(leaf_slots);
    }
    abi_static_slot_count_ctx(&field.ty, ctx)
}

/// True when a struct field needs the dynamic head+tail layout. A field with
/// declared fixed-size bounds and a static leaf stays inline.
pub(crate) fn abi_struct_field_is_dynamic_ctx(
    ctx: &LoweringContext,
    struct_name: &str,
    field: &StructField,
) -> bool {
    abi_struct_field_static_slots_ctx(ctx, struct_name, field).is_none()
        && abi_value_type_is_dynamic_ctx(&field.ty, ctx)
}

pub(crate) fn is_static_abi_type_value_ctx(ty: &ValueType, ctx: &LoweringContext) -> bool {
    match ty {
        ValueType::Integer { .. } => true,
        ValueType::Boolean => true,
        ValueType::Address => true,
        ValueType::ByteArray { fixed_len: Some(_) } => true,
        ValueType::ByteArray { fixed_len: None } => false,
        ValueType::String => false,
        ValueType::Array(_) => false,
        ValueType::Mapping { .. } => false,
        ValueType::Struct { name, fields } => {
            !fields.is_empty()
                && fields
                    .iter()
                    .all(|field| abi_struct_field_static_slots_ctx(ctx, name, field).is_some())
        }
        ValueType::Any => false,
    }
}

pub(crate) fn abi_static_slot_count_ctx(ty: &ValueType, ctx: &LoweringContext) -> Option<usize> {
    match ty {
        ValueType::Struct { name, fields } if !fields.is_empty() => fields
            .iter()
            .map(|field| abi_struct_field_static_slots_ctx(ctx, name, field))
            .sum::<Option<usize>>(),
        other if is_static_abi_type_value_ctx(other, ctx) => Some(1),
        _ => None,
    }
}

pub(crate) fn abi_value_type_is_dynamic_ctx(ty: &ValueType, ctx: &LoweringContext) -> bool {
    match ty {
        ValueType::ByteArray { fixed_len: None } | ValueType::String | ValueType::Array(_) => true,
        ValueType::Struct { name, fields } => fields
            .iter()
            .any(|field| abi_struct_field_is_dynamic_ctx(ctx, name, field)),
        _ => false,
    }
}

pub(crate) fn abi_dynamic_value_type_is_supported_ctx(
    value_type: &ValueType,
    ctx: &LoweringContext,
) -> bool {
    match value_type {
        ValueType::ByteArray { fixed_len: None } | ValueType::String => true,
        ValueType::Array(element_type) => {
            abi_static_slot_count_ctx(element_type, ctx).is_some()
                || abi_dynamic_value_type_is_supported_ctx(element_type, ctx)
        }
        ValueType::Struct { name, fields } => {
            fields
                .iter()
                .any(|f| abi_struct_field_is_dynamic_ctx(ctx, name, f))
                && fields.iter().all(|f| {
                    abi_struct_field_static_slots_ctx(ctx, name, f).is_some()
                        || abi_dynamic_value_type_is_supported_ctx(&f.ty, ctx)
                })
        }
        _ => false,
    }
}

pub(crate) fn abi_dynamic_decode_value_type_is_supported_ctx(
    value_type: &ValueType,
    ctx: &LoweringContext,
) -> bool {
    match value_type {
        ValueType::ByteArray { fixed_len: None } | ValueType::String => true,
        ValueType::Array(element_type) => {
            abi_static_slot_count_ctx(element_type, ctx).is_some()
                || abi_dynamic_decode_value_type_is_supported_ctx(element_type, ctx)
        }
        ValueType::Struct { name, fields } => {
            fields
                .iter()
                .any(|f| abi_struct_field_is_dynamic_ctx(ctx, name, f))
                && fields.iter().all(|f| {
                    abi_struct_field_static_slots_ctx(ctx, name, f).is_some()
                        || abi_dynamic_decode_value_type_is_supported_ctx(&f.ty, ctx)
                })
        }
        _ => false,
    }
}
