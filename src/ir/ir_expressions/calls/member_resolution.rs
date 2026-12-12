use super::*;

/// A cast or another call can also be the receiver of a merged library
/// method. Its result uses the same convention as a direct library call.
pub(crate) fn is_chained_extension(
    inner: &Expression,
    method: &str,
    args: &[Expression],
    ctx: &LoweringContext,
) -> bool {
    let Expression::FunctionCall(_, cast, _) = inner else {
        return false;
    };
    if let Expression::Variable(id) | Expression::MemberAccess(_, _, id) = cast.as_ref() {
        if ctx.is_contract_type_name(&id.name) && has_interface_member(ctx, &id.name, method, args)
        {
            return false;
        }
    }
    ctx.has_using_directives()
        && ctx.function_names.contains(method)
        && infer_type_from_expression(inner, ctx)
            .is_none_or(|ty| ctx.receiver_matches_function_overload(method, args.len() + 1, &ty))
        && ctx.neo_function_name(method, args.len() + 1).is_some()
}

// An extension and a callback can have the same name and arity. A
// Solidity struct cannot bind to a scalar parameter (e.g. PoolKey
// in place of a callback sender). Keep unknown types conservative.
fn has_interface_member(
    ctx: &LoweringContext,
    owner: &str,
    method: &str,
    args: &[Expression],
) -> bool {
    ctx.type_method_selectors(owner, method)
        .is_some_and(|selectors| {
            selectors.iter().any(|key| {
                ctx.selector_registry
                    .external_methods
                    .get(&(owner.to_owned(), *key))
                    .and_then(Option::as_ref)
                    .is_none_or(|decl| {
                        decl.inputs.len() == args.len()
                            && decl.inputs.iter().zip(args).all(|(input, arg)| {
                                match infer_type_from_expression(arg, ctx) {
                                    Some(ValueType::Struct { .. }) => input.starts_with('('),
                                    Some(
                                        ValueType::Address
                                        | ValueType::Integer { .. }
                                        | ValueType::Boolean,
                                    ) => !input.starts_with('('),
                                    _ => true,
                                }
                            })
                    })
            })
        })
}

/// An interface extension uses the merged library body and returns Neo
/// values directly. Keep dispatch and assignment decoding in agreement.
pub(crate) fn is_interface_extension(
    inner: &Expression,
    method: &str,
    args: &[Expression],
    ctx: &LoweringContext,
) -> bool {
    ctx.address_owner(inner).is_some_and(|owner| {
        !has_interface_member(ctx, owner, method, args)
            && ctx.using_target_types.iter().any(|t| {
                t.as_deref().is_none_or(|ty| {
                    using_target_matches_signature(ty, &owner.to_ascii_lowercase())
                        || ty == "address"
                })
            })
            && ctx.receiver_matches_function_overload(method, args.len() + 1, &ValueType::Address)
            && ctx.neo_function_name(method, args.len() + 1).is_some()
            && ctx.using_libraries.iter().any(|lib| {
                let library = lib.rsplit('.').next().unwrap_or(lib);
                let key = (library.to_owned(), method.to_owned(), args.len() + 1);
                ctx.selector_registry
                    .library_signatures
                    .get(&key)
                    .and_then(Option::as_ref)
                    .and_then(|sig| sig.split_once('('))
                    .and_then(|(_, params)| params.split([',', ')']).next())
                    .is_some_and(|first| using_target_matches_signature(first, owner))
            })
    })
}

/// Resolve both Lib.f(x, y) and x.f(y) against the same argument list.
/// The arity-only lookup returns the first declaration, which can select
/// the wrong body when a library overloads on the receiver type.
pub(crate) fn resolve_library_call(
    name: &str,
    receiver: Option<&Expression>,
    args: &[Expression],
    ctx: &LoweringContext,
) -> Option<String> {
    let count = args.len() + usize::from(receiver.is_some());
    let bucket = ctx.function_overloads.get(&(name.to_owned(), count))?;
    if bucket.len() == 1 {
        return Some(bucket[0].1.clone());
    }
    let (types, literals): (Vec<_>, Vec<_>) = receiver
        .into_iter()
        .chain(args)
        .map(|arg| {
            (
                infer_type_from_expression(arg, ctx),
                matches!(arg, Expression::NumberLiteral(..)),
            )
        })
        .unzip();
    ctx.resolve_overload(name, count, &types, &literals)
}

pub(crate) fn format_builtin_member_list(members: &[&str]) -> String {
    const MAX_SHOWN: usize = 12;
    if members.len() <= MAX_SHOWN {
        return members.join(", ");
    }

    format!(
        "{} … (+{} more)",
        members[..MAX_SHOWN].join(", "),
        members.len() - MAX_SHOWN
    )
}

pub(crate) fn resolve_static_library_base(
    inner: &Expression,
    ctx: &LoweringContext,
) -> Option<String> {
    match inner {
        Expression::Variable(lib_id)
            if !ctx.param_index_map.contains_key(&lib_id.name)
                && ctx.resolve_local(&lib_id.name).is_none()
                && ctx.storage_alias(&lib_id.name).is_none()
                && !ctx.state_index_map.contains_key(&lib_id.name) =>
        {
            Some(lib_id.name.clone())
        }
        Expression::MemberAccess(_, namespace_expr, imported_symbol)
            if matches!(
                namespace_expr.as_ref(),
                Expression::Variable(namespace_id)
                    if !ctx.param_index_map.contains_key(&namespace_id.name)
                        && ctx.resolve_local(&namespace_id.name).is_none()
                        && !ctx.state_index_map.contains_key(&namespace_id.name)
                        && !ctx.is_contract_type_name(&namespace_id.name)
            ) && ctx.is_contract_type_name(&imported_symbol.name) =>
        {
            Some(imported_symbol.name.clone())
        }
        _ => None,
    }
}

pub(crate) fn resolve_contract_type_name(
    inner: &Expression,
    ctx: &LoweringContext,
) -> Option<String> {
    match inner {
        Expression::Variable(type_id) if ctx.is_contract_type_name(&type_id.name) => {
            Some(type_id.name.clone())
        }
        Expression::MemberAccess(_, namespace_expr, type_id)
            if matches!(
                namespace_expr.as_ref(),
                Expression::Variable(namespace_id)
                    if !ctx.param_index_map.contains_key(&namespace_id.name)
                        && ctx.resolve_local(&namespace_id.name).is_none()
                        && !ctx.state_index_map.contains_key(&namespace_id.name)
                        && !ctx.is_contract_type_name(&namespace_id.name)
            ) && ctx.is_contract_type_name(&type_id.name) =>
        {
            Some(type_id.name.clone())
        }
        _ => None,
    }
}

pub(crate) fn native_contract_from_constant(base: &str, constant: &str) -> Option<NativeContract> {
    if !matches!(base, "NativeCalls" | "NativeContracts") {
        return None;
    }

    match constant {
        "NEO_CONTRACT" => Some(NativeContract::Neo),
        "GAS_CONTRACT" => Some(NativeContract::Gas),
        "CONTRACT_MANAGEMENT" => Some(NativeContract::ContractManagement),
        "POLICY_CONTRACT" => Some(NativeContract::Policy),
        "ORACLE_CONTRACT" => Some(NativeContract::Oracle),
        "ROLE_MANAGEMENT" => Some(NativeContract::RoleManagement),
        "NOTARY_CONTRACT" => Some(NativeContract::Notary),
        "TREASURY_CONTRACT" => Some(NativeContract::Treasury),
        "LEDGER_CONTRACT" => Some(NativeContract::Ledger),
        "CRYPTO_LIB" => Some(NativeContract::CryptoLib),
        "STD_LIB" => Some(NativeContract::StdLib),
        _ => None,
    }
}

/// Prefer the actual receiver's ABI to an unrelated local function with
/// the same name. Leave ambiguous overloads to the ordinary resolver.
pub(crate) fn external_return_type(
    inner: &Expression,
    name: &str,
    argc: usize,
    ctx: &LoweringContext,
) -> Option<ValueType> {
    let owner = match inner {
        Expression::FunctionCall(_, target, _) => resolve_contract_type_name(target, ctx)?,
        _ => ctx.contract_instance(inner)?.to_owned(),
    };
    let selectors = ctx.type_method_selectors(&owner, name)?;
    let mut matches = selectors
        .iter()
        .filter_map(|selector| {
            ctx.selector_registry
                .external_methods
                .get(&(owner.clone(), *selector))?
                .as_ref()
        })
        .filter(|decl| decl.inputs.len() == argc);
    let method = matches.next()?;
    if matches.next().is_some() {
        return None;
    }
    method.output.as_ref().map(ValueType::from_neotype)
}
