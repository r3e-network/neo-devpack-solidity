//! Recognize constant-slot accessors used by ERC-7201 storage libraries.
//! Represent each namespace as one private root in the normal storage IR.
use super::*;
use solang_parser::pt::{YulExpression, YulStatement};

fn constant<'a>(id: &Identifier, states: &'a [StateVariableIR]) -> Option<&'a str> {
    let state = states
        .iter()
        .find(|s| s.is_constant && s.name.as_ref() == Some(&id.name))?;
    let Expression::HexNumberLiteral(_, raw, None) = state.initializer.as_ref()? else {
        return None;
    };
    Some(raw)
}

/// Resolve one pure getter after inheritance and modifier expansion.
/// Restrict this to a single return and a unique zero-argument target.
fn slot_initializer<'a>(expr: &'a Expression, contract: &'a ContractIR) -> Option<&'a str> {
    let value = if let Expression::FunctionCall(_, func, args) = expr {
        let Expression::Variable(name) = func.as_ref() else {
            return None;
        };
        if !args.is_empty() {
            return None;
        }
        let mut candidates = contract
            .functions
            .iter()
            .filter(|f| f.name == name.name && f.parameters.is_empty());
        let f = candidates.next()?;
        if candidates.next().is_some()
            || f.mutability != MutabilityKind::Pure
            || !matches!(f.returns.as_slice(),[ret] if ret.ty=="bytes32")
        {
            return None;
        }
        let Statement::Block { statements, .. } = f.body.as_ref()? else {
            return None;
        };
        let [Statement::Return(_, Some(value))] = statements.as_slice() else {
            return None;
        };
        value
    } else {
        expr
    };
    match value {
        Expression::Variable(id) => constant(id, &contract.state_variables),
        Expression::HexNumberLiteral(_, raw, None) => Some(raw),
        _ => None,
    }
}

fn namespace(function: &FunctionIR, contract: &ContractIR) -> Option<String> {
    if !matches!(
        function.visibility,
        VisibilityKind::Private | VisibilityKind::Internal
    ) || !function.parameters.is_empty()
    {
        return None;
    }
    let [result] = function.returns.as_slice() else {
        return None;
    };
    if result.storage.as_deref() != Some("storage") {
        return None;
    }
    let Statement::Block { statements, .. } = function.body.as_ref()? else {
        return None;
    };
    let (Statement::Assembly { block, .. }, prefix) = statements.split_last()? else {
        return None;
    };
    let [YulStatement::Assign(_, targets, value)] = block.statements.as_slice() else {
        return None;
    };
    let [YulExpression::SuffixAccess(_, base, suffix)] = targets.as_slice() else {
        return None;
    };
    let YulExpression::Variable(pointer) = base.as_ref() else {
        return None;
    };
    if suffix.name != "slot" || Some(&pointer.name) != result.name.as_ref() {
        return None;
    }
    let hex = match (prefix, value) {
        ([], YulExpression::Variable(id)) => constant(id, &contract.state_variables)?,
        ([], YulExpression::HexNumberLiteral(_, raw, None)) => raw,
        ([Statement::VariableDefinition(_, decl, Some(init))], YulExpression::Variable(id))
            if decl.name.as_ref().is_some_and(|n| n.name == id.name)
                && matches!(
                    decl.ty,
                    Expression::Type(_, solang_parser::pt::Type::Bytes(32))
                ) =>
        {
            slot_initializer(init, contract)?
        }
        _ => return None,
    };
    let digits = hex
        .strip_prefix("0x")?
        .replace('_', "")
        .to_ascii_lowercase();
    if digits.is_empty() || digits.len() > 64 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    // ':' cannot occur in a user-declared Solidity identifier.
    Some(format!("erc7201:{digits:0>64}"))
}

pub(super) fn bind_accessors(contract: &mut ContractIR) {
    let roots: Vec<_> = contract
        .functions
        .iter()
        .map(|f| namespace(f, contract))
        .collect();
    for (function, root) in contract.functions.iter_mut().zip(roots) {
        let Some(root) = root else {
            continue;
        };
        // Flattening qualifies inherited declarations (Base.Data)
        // while a derived accessor can still return unqualified Data.
        // Only use a short name when there is a unique matching struct.
        let ty = &function.returns[0].ty;
        let Some(canonical) = contract.structs.iter().find(|s| &s.name == ty).or_else(|| {
            let mut candidates = contract
                .structs
                .iter()
                .filter(|s| s.name.rsplit('.').next() == Some(ty.as_str()));
            let first = candidates.next()?;
            candidates.next().is_none().then_some(first)
        }) else {
            continue;
        };
        let ty = &canonical.name;
        if let Some(existing) = contract
            .state_variables
            .iter()
            .find(|s| s.name.as_ref() == Some(&root))
        {
            if &existing.ty != ty {
                continue;
            }
        } else {
            contract.state_variables.push(StateVariableIR {
                name: Some(root.clone()),
                ty: ty.clone(),
                is_constant: false,
                is_immutable: false,
                is_transient: false,
                visibility: Some("private".into()),
                has_initializer: false,
                initializer: None,
            });
        }
        // Reuse the same alias analysis as "return stateStruct". The
        // materialized return, if needed, reads the struct's fields.
        let loc = solang_parser::pt::Loc::Implicit;
        function.body = Some(Statement::Return(
            loc,
            Some(Expression::Variable(Identifier { loc, name: root })),
        ));
        function.mutability = MutabilityKind::View;
    }
}
