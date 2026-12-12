use super::*;

pub(crate) fn find_struct_field<'a>(
    value_type: &'a ValueType,
    field_name: &str,
) -> Option<&'a StructField> {
    match value_type {
        ValueType::Struct { fields, .. } => fields.iter().find(|field| field.name == field_name),
        _ => None,
    }
}

/// Load a memory struct reference once, including when its base is an
/// indexed expression with side effects. Storage references are handled
/// before the memory assignment paths.
pub(super) fn memory_field_target(
    lhs: &Expression,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> Option<(usize, ValueType)> {
    let Expression::MemberAccess(_, inner, member) = lhs else {
        return None;
    };
    let ValueType::Struct { fields, .. } = infer_type_from_expression(inner, ctx)? else {
        return None;
    };
    let (index, field) = fields
        .into_iter()
        .enumerate()
        .find(|(_, f)| f.name == member.name)?;
    match inner.as_ref() {
        Expression::Variable(base) => {
            let load = ctx
                .resolve_local(&base.name)
                .map(Instruction::LoadLocal)
                .or_else(|| {
                    ctx.param_index_map
                        .get(&base.name)
                        .copied()
                        .map(Instruction::LoadParameter)
                })?;
            out.push(load);
        }
        Expression::ArraySubscript(_, _, Some(_)) | Expression::MemberAccess(..) => {
            let snapshot = out.len();
            if !lower_expression(inner, ctx, out) {
                out.truncate(snapshot);
                return None;
            }
        }
        _ => return None,
    }
    Some((index, field.ty))
}
