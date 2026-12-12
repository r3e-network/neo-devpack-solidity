//! Recognize exact array element address calculations before lowering.
//! The element remains a Neo storage path, never an EVM memory pointer.
use super::*;
use solang_parser::pt::{YulExpression as Yul, YulStatement as Stmt};

fn variable(expr: &Yul, name: &str) -> bool {
    matches!(expr, Yul::Variable(id) if id.name == name)
}

fn slot(expr: &Yul, name: &str) -> bool {
    matches!(expr, Yul::SuffixAccess(_, base, suffix) if suffix.name == "slot" && variable(base, name))
}

fn number(expr: &Yul, n: u64) -> bool {
    match expr {
        Yul::NumberLiteral(_, digits, exp, None) if exp.is_empty() => digits.parse() == Ok(n),
        Yul::HexNumberLiteral(_, digits, None) => {
            u64::from_str_radix(digits.trim_start_matches("0x"), 16) == Ok(n)
        }
        _ => false,
    }
}

fn pair<'a>(expr: &'a Yul, name: &str) -> Option<(&'a Yul, &'a Yul)> {
    let Yul::FunctionCall(call) = expr else {
        return None;
    };
    let [a, b] = call.arguments.as_slice() else {
        return None;
    };
    (call.id.name == name).then_some((a, b))
}

fn member<'a>(expr: &'a Expression, name: &str) -> Option<(&'a Expression, &'a [Expression])> {
    let Expression::FunctionCall(_, callee, args) = expr else {
        return None;
    };
    let Expression::MemberAccess(_, base, id) = callee.as_ref() else {
        return None;
    };
    (id.name == name).then_some((base.as_ref(), args.as_slice()))
}

impl FunctionMetadata {
    /// Some(true) for a one-field wrapper around a primitive, Some(false)
    /// for an indexed struct pointer. Reject unknown offsets and strides.
    pub(crate) fn array_view_wrapper(&self) -> Option<bool> {
        let ([array, index], [result]) = (
            self.parameters.as_slice(),
            self.return_parameters.as_slice(),
        ) else {
            return None;
        };
        if array.storage.as_deref() != Some("storage")
            || result.storage.as_deref() != Some("storage")
            || index.neo_type != Some(NeoType::uint256())
        {
            return None;
        }
        let NeoType::Array(element, None) = array.neo_type.as_ref()? else {
            return None;
        };
        let NeoType::Struct { fields, .. } = result.neo_type.as_ref()? else {
            return None;
        };
        let array = array.name.as_deref()?;
        let index = index.name.as_deref()?;
        let Statement::Block { statements, .. } = self.body.as_ref()? else {
            return None;
        };
        match statements.as_slice() {
            [Statement::VariableDefinition(_, decl, None), Statement::Assembly { block, .. }, Statement::Return(_, Some(expr))] =>
            {
                let [field] = fields.as_slice() else {
                    return None;
                };
                if !matches!(
                    decl.ty,
                    Expression::Type(_, solang_parser::pt::Type::Bytes(32))
                ) || field.ty.as_ref() != element.as_ref()
                    || field.name != "value"
                {
                    return None;
                }
                let getter = match element.as_ref() {
                    NeoType::Address => "getAddressSlot",
                    NeoType::Integer {
                        signed: false,
                        bits: 256,
                    } => "getUint256Slot",
                    NeoType::ByteArray {
                        fixed_len: Some(32),
                    } => "getBytes32Slot",
                    NeoType::ByteArray { fixed_len: None } => "getBytesSlot",
                    NeoType::String => "getStringSlot",
                    _ => return None,
                };
                let [Stmt::Assign(_, targets, value)] = block.statements.as_slice() else {
                    return None;
                };
                let [target] = targets.as_slice() else {
                    return None;
                };
                let name = &decl.name.as_ref()?.name;
                if !variable(target, name) || !slot(value, array) {
                    return None;
                }
                let (offset, []) = member(expr, getter)? else {
                    return None;
                };
                let (derived, [Expression::Variable(pos)]) = member(offset, "offset")? else {
                    return None;
                };
                let (Expression::Variable(base), []) = member(derived, "deriveArray")? else {
                    return None;
                };
                (pos.name == index && base.name == *name).then_some(true)
            }
            [Statement::Assembly { block, .. }]
                if result.neo_type.as_ref()? == element.as_ref() =>
            {
                let [Stmt::FunctionCall(store), Stmt::Assign(_, targets, calculation)] =
                    block.statements.as_slice()
                else {
                    return None;
                };
                let [target] = targets.as_slice() else {
                    return None;
                };
                let [dest, source] = store.arguments.as_slice() else {
                    return None;
                };
                if store.id.name != "mstore"
                    || !number(dest, 0)
                    || !slot(source, array)
                    || !slot(target, result.name.as_deref()?)
                {
                    return None;
                }
                let (hash, offset) = pair(calculation, "add")?;
                let (start, size) = pair(hash, "keccak256")?;
                if !number(start, 0) || !number(size, 32) {
                    return None;
                }
                // Checkpoints pack two unsigned integers into one or two words.
                let [a, b] = fields.as_slice() else {
                    return None;
                };
                let width = |ty: &NeoType| match ty {
                    NeoType::Integer {
                        signed: false,
                        bits,
                    } => Some(*bits),
                    _ => None,
                };
                let bits = width(&a.ty)? + width(&b.ty)?;
                let matches = if bits <= 256 {
                    variable(offset, index)
                } else {
                    let (pos, stride) = pair(offset, "mul")?;
                    variable(pos, index) && number(stride, 2)
                };
                matches.then_some(false)
            }
            _ => None,
        }
    }
}
