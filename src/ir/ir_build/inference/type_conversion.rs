use super::*;

pub(crate) fn value_type_from_ptype(ty: &PtType) -> Option<ValueType> {
    match ty {
        PtType::Bool => Some(ValueType::Boolean),
        PtType::Address | PtType::AddressPayable | PtType::Payable => Some(ValueType::Address),
        PtType::Uint(bits) => Some(ValueType::Integer {
            signed: false,
            bits: *bits,
        }),
        PtType::Int(bits) => Some(ValueType::Integer {
            signed: true,
            bits: *bits,
        }),
        PtType::String => Some(ValueType::String),
        PtType::Bytes(len) => Some(ValueType::ByteArray {
            fixed_len: Some(*len as u16),
        }),
        PtType::DynamicBytes => Some(ValueType::ByteArray { fixed_len: None }),
        // Solidity `fixed`/`ufixed` rational literals resolve to integers at compile time.
        PtType::Rational => Some(ValueType::Integer {
            signed: false,
            bits: 256,
        }),
        // Mapping type: extract key/value from inner type expressions when possible.
        PtType::Mapping { key, value, .. } => {
            let key_ty = if let Expression::Type(_, inner) = key.as_ref() {
                value_type_from_ptype(inner)?
            } else {
                ValueType::Any
            };
            let val_ty = if let Expression::Type(_, inner) = value.as_ref() {
                value_type_from_ptype(inner)?
            } else {
                ValueType::Any
            };
            Some(ValueType::Mapping {
                key: Box::new(key_ty),
                value: Box::new(val_ty),
            })
        }
        // Function types are not representable on NeoVM.
        PtType::Function { .. } => None,
    }
}

pub(crate) fn infer_array_element_type(
    expr: &Expression,
    ctx: &LoweringContext,
) -> Option<ValueType> {
    match infer_type_from_expression(expr, ctx) {
        Some(ValueType::Array(inner)) => Some(*inner.clone()),
        _ => None,
    }
}
