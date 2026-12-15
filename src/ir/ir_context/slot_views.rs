use super::*;

/// All keyed views share one Neo mapping root. Each has its own IR state
/// index so a load receives the codec and default of the selected field.
pub(crate) fn register_slot_view(
    method: &FunctionMetadata,
    states: &mut Vec<StateVariable>,
) -> Option<usize> {
    let ValueType::Struct { fields, .. } =
        ValueType::from_parameter(method.return_parameters.first()?)
    else {
        return None;
    };
    let index = states.len();
    states.push(StateVariable {
        name: None,
        ty: ValueType::Mapping {
            key: Box::new(ValueType::ByteArray {
                fixed_len: Some(32),
            }),
            value: Box::new(fields.first()?.ty.clone()),
        },
        is_constant: false,
        is_immutable: false,
        is_transient: false,
        storage_key: compute_state_slot("solidity:storage-slot").to_vec(),
    });
    Some(index)
}

/// Bare string and bytes variables normally use LoadState directly. A
/// storage argument also needs their lvalue, including through an alias.
pub(crate) fn storage_argument(
    expr: &Expression,
    ctx: &LoweringContext,
) -> Option<StorageReference> {
    if let Expression::Variable(id) = expr {
        if let Some(alias) = ctx.storage_alias(&id.name) {
            return Some(alias.clone());
        }
        if ctx.resolve_local(&id.name).is_some() || ctx.param_index_map.contains_key(&id.name) {
            return None;
        }
        let index = *ctx.state_index_for(id)?;
        let ty = ctx.state_type(index)?;
        if matches!(
            ty,
            ValueType::String
                | ValueType::ByteArray { .. }
                | ValueType::Integer { .. }
                | ValueType::Boolean
                | ValueType::Address
        ) && ctx
            .state_metadata(index)
            .is_some_and(|s| !s.is_constant && !s.is_transient)
        {
            return Some(StorageReference::root(index, ty.clone()));
        }
    }
    resolve_storage_reference(expr, ctx)
}

pub(crate) fn slot_view(
    body: &LibraryStorageBody,
    args: &[&Expression],
    ctx: &LoweringContext,
) -> Option<StorageReference> {
    let ty = body.returns.first()?.1.clone();
    let (arg, rest) = args.split_first()?;
    let arg = *arg;
    match body.slot.as_ref()? {
        SlotSource::MappingElement(key_helper) => {
            let mut reference = storage_argument(arg, ctx)?;
            let key = match key_helper {
                MappingKey::Helper(helper) => Expression::FunctionCall(
                    helper.loc,
                    Box::new(Expression::Variable(helper.clone())),
                    rest.iter().copied().cloned().collect(),
                ),
                MappingKey::Argument => (*rest.first()?).clone(),
            };
            reference.select_index(&key)?;
            (reference.value_type == ty).then_some(reference)
        }
        SlotSource::Keyed(state_index) => Some(StorageReference {
            transparent: true,
            state_index: *state_index,
            key_expressions: vec![arg.clone()],
            key_types: vec![ValueType::ByteArray {
                fixed_len: Some(32),
            }],
            value_type: ty,
            field_path: vec![],
            trailing_key_expressions: vec![],
            trailing_key_types: vec![],
        }),
        SlotSource::ArrayElement { wrapped } => {
            let mut reference = storage_argument(arg, ctx)?;
            if body.value_param_types.first()?.as_ref()? != &reference.value_type {
                return None;
            }
            reference.select_index(rest.first()?)?;
            reference.value_type = ty;
            reference.transparent = *wrapped;
            Some(reference)
        }
        SlotSource::Existing => {
            let mut reference = storage_argument(arg, ctx)?;
            if body.value_param_types.first()?.as_ref()? != &reference.value_type {
                return None;
            }
            reference.value_type = ty;
            reference.transparent = true;
            Some(reference)
        }
    }
}

pub(super) fn resolve_slot_call(
    func: &Expression,
    args: &[Expression],
    ctx: &LoweringContext,
) -> Option<StorageReference> {
    let (name, receiver, owner) = match func {
        Expression::Variable(id) => (&id.name, None, None),
        Expression::MemberAccess(_, base, id) => {
            if let Some(owner) = resolve_static_library_base(base, ctx) {
                if !ctx.selector_registry.library_signatures.contains_key(&(
                    owner.clone(),
                    id.name.clone(),
                    args.len(),
                )) {
                    return None;
                }
                (&id.name, None, Some(owner))
            } else if ctx.has_using_directives() {
                (&id.name, Some(base.as_ref()), None)
            } else {
                return None;
            }
        }
        _ => return None,
    };
    let arity = args.len() + usize::from(receiver.is_some());
    let bucket = ctx.function_overloads.get(&(name.clone(), arity))?;
    if !bucket.iter().any(|(_, n)| {
        ctx.library_storage_body(n, arity)
            .is_some_and(|b| b.slot.is_some())
    }) {
        return None;
    }
    if let Some(base) = receiver {
        let ty = infer_type_from_expression(base, ctx)?;
        if !ctx.using_target_allows_receiver(&ty)
            || !ctx.using_function_list_allows_receiver(name, Some(&ty))
            || !ctx.receiver_matches_function_overload(name, arity, &ty)
        {
            return None;
        }
    }
    let neo_name = owner
        .as_deref()
        .and_then(|owner| ctx.qualified_library_method(owner, name, arity))
        .map(str::to_owned)
        .or_else(|| resolve_library_call(name, receiver, args, ctx))?;
    let actual: Vec<_> = receiver.into_iter().chain(args).collect();
    slot_view(ctx.library_storage_body(&neo_name, arity)?, &actual, ctx)
}

impl StorageReference {
    pub(super) fn unwrapped_slot(&self) -> Option<Self> {
        if !self.transparent {
            return None;
        }
        let ValueType::Struct { fields, .. } = &self.value_type else {
            return None;
        };
        let field = fields.first()?;
        let mut inner = self.clone();
        inner.select_field(field.key, field.ty.clone());
        Some(inner)
    }
}
