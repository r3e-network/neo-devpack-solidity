use super::*;

#[derive(Debug, Clone)]
pub(crate) enum MappingKey {
    Argument,
    Helper(solang_parser::pt::Identifier),
}

#[derive(Debug, Clone)]
pub(crate) enum StorageStep {
    Field(String),
    Index,
}

#[derive(Debug, Clone)]
pub(crate) struct StorageProjection {
    pub root: String,
    pub steps: Vec<StorageStep>,
}

impl FunctionMetadata {
    /// A direct return of a path rooted at contract state can be resolved
    /// statically. Each argument must occur once, in order, so capturing the
    /// path at the call site neither skips nor repeats any side effects.
    pub(crate) fn storage_projection(
        &self,
        states: &[StateVariableMetadata],
    ) -> Option<StorageProjection> {
        let [result] = self.return_parameters.as_slice() else {
            return None;
        };
        if result.storage.as_deref() != Some("storage")
            || !matches!(
                self.visibility,
                VisibilityKind::Internal | VisibilityKind::Private
            )
        {
            return None;
        }
        let expr = extract_return_expression(&self.body)?;
        let mut path = &expr;
        let mut steps = vec![];
        let mut params = self.parameters.iter().rev();
        let root = loop {
            match path {
                Expression::Variable(id) => break &id.name,
                Expression::Parenthesis(_, inner) => path = inner,
                Expression::MemberAccess(_, inner, field) => {
                    steps.push(StorageStep::Field(field.name.clone()));
                    path = inner;
                }
                Expression::ArraySubscript(_, inner, Some(index)) => {
                    let Expression::Variable(id) = index.as_ref() else {
                        return None;
                    };
                    let param = params.next()?;
                    if param.name.as_ref() != Some(&id.name)
                        || param.storage.as_deref() == Some("storage")
                    {
                        return None;
                    }
                    steps.push(StorageStep::Index);
                    path = inner;
                }
                _ => return None,
            }
        };
        if params.next().is_some()
            || self
                .parameters
                .iter()
                .chain(&self.return_parameters)
                .any(|p| p.name.as_ref() == Some(root))
        {
            return None;
        }
        steps.reverse();
        let state = states.iter().find(|s| s.name.as_ref() == Some(root))?;
        let mut ty = state.neo_type.as_ref()?;
        for step in &steps {
            ty = match (step, ty) {
                (
                    StorageStep::Index,
                    NeoType::Array(elem, _) | NeoType::Mapping { value: elem, .. },
                ) => elem,
                (StorageStep::Field(name), NeoType::Struct { fields, .. }) => {
                    &fields.iter().find(|field| &field.name == name)?.ty
                }
                _ => return None,
            };
        }
        (result.neo_type.as_ref() == Some(ty) && !matches!(ty, NeoType::Any)).then(|| {
            StorageProjection {
                root: root.clone(),
                steps,
            }
        })
    }

    /// Recognize a mapping element returned directly or through a named
    /// result. Accept a single key helper only when it consumes all of the
    /// remaining arguments exactly once and in declaration order.
    pub(crate) fn mapping_element_key(&self) -> Option<MappingKey> {
        let [ret] = self.return_parameters.as_slice() else {
            return None;
        };
        let (map, params) = self.parameters.split_first()?;
        let NeoType::Mapping { value, .. } = map.neo_type.as_ref()? else {
            return None;
        };
        if map.storage.as_deref() != Some("storage")
            || ret.storage.as_deref() != Some("storage")
            || ret.neo_type.as_ref()? != value.as_ref()
            || params
                .iter()
                .any(|p| p.storage.as_deref() == Some("storage"))
        {
            return None;
        }
        let Statement::Block { statements, .. } = self.body.as_ref()? else {
            return None;
        };
        let (last, prefix) = statements.split_last()?;
        let path = match last {
            Statement::Return(_, Some(expr)) => expr,
            Statement::Expression(_, Expression::Assign(_, lhs, rhs)) if matches!(lhs.as_ref(), Expression::Variable(id) if ret.name.as_ref() == Some(&id.name)) => {
                rhs
            }
            _ => return None,
        };
        let Expression::ArraySubscript(_, base, Some(key)) = path else {
            return None;
        };
        if !matches!(base.as_ref(), Expression::Variable(id) if map.name.as_ref() == Some(&id.name))
        {
            return None;
        }
        let index = match prefix {
            [] => key.as_ref(),
            [Statement::VariableDefinition(_, decl, Some(init))] if matches!(key.as_ref(), Expression::Variable(id) if decl.name.as_ref()?.name == id.name) => {
                init
            }
            _ => return None,
        };
        match index {
            Expression::Variable(id)
                if params.len() == 1 && params[0].name.as_ref() == Some(&id.name) =>
            {
                Some(MappingKey::Argument)
            }
            Expression::FunctionCall(_, callee, args) if args.len() == params.len() => {
                let Expression::Variable(name) = callee.as_ref() else {
                    return None;
                };
                args.iter().zip(params).all(|(arg, p)| {
                    matches!(arg, Expression::Variable(id) if p.name.as_ref() == Some(&id.name))
                }).then(|| MappingKey::Helper(name.clone()))
            }
            _ => None,
        }
    }
}
