//! Lift reachable Yul functions to private NeoVM methods. A lexical scope
//! owns its work queue so recursion never recursively expands a call site.
use super::*;
use crate::ir::{BasicBlock, Function, FunctionKind};
use solang_parser::pt::{
    YulExpression as Expr, YulFunctionCall, YulFunctionDefinition, YulStatement as Stmt,
    YulTypedIdentifier,
};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, VecDeque},
    rc::Rc,
};

struct Binding {
    symbol: String,
    def: Box<YulFunctionDefinition>,
    referenced: Cell<bool>,
}

#[derive(Default)]
pub(super) struct Scope {
    bindings: HashMap<String, Binding>,
    pending: RefCell<VecDeque<String>>,
}

pub(super) fn scope(
    stmts: &[Stmt],
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
    tail: impl FnOnce(&mut YulLoweringState, &mut LoweringContext, &mut Vec<Instruction>) -> bool,
) -> bool {
    let mut scope = Scope::default();
    for stmt in stmts {
        if let Stmt::FunctionDefinition(def) = stmt {
            let id = ctx.next_label();
            let symbol = format!("#yul:{}:{}:{}", ctx.yul_namespace, id, def.id.name);
            let binding = Binding {
                symbol,
                def: def.clone(),
                referenced: Cell::new(false),
            };
            if scope
                .bindings
                .insert(def.id.name.clone(), binding)
                .is_some()
            {
                return false;
            }
        }
    }
    let locals = stmts
        .iter()
        .any(|s| matches!(s, Stmt::VariableDeclaration(..)))
        .then(|| state.yul_locals.clone());
    let scope = Rc::new(scope);
    if !scope.bindings.is_empty() {
        state.function_scopes.push(scope.clone());
    }
    let view_start = state.calldata_bindings.len();
    let mut rest = stmts;
    let mut ok = true;
    while let Some((stmt, next)) = rest.split_first() {
        if let Some((success, consumed)) = views::lower(rest, state, ctx, out) {
            ok = success;
            rest = &rest[consumed..];
        } else {
            ok = lower_yul_statement(stmt, state, ctx, out);
            rest = next;
        }
        if !ok {
            break;
        }
    }
    pointers::finish(view_start, state, out);
    ok = ok && tail(state, ctx, out);
    while ok {
        let next = scope.pending.borrow_mut().pop_front();
        let Some(name) = next else { break };
        ok = emit(&scope.bindings[&name], state, ctx);
    }
    if !scope.bindings.is_empty() {
        state.function_scopes.pop();
    }
    if let Some(locals) = locals {
        state.yul_locals = locals;
    }
    ok
}

/// Builtins use different stack layouts. Evaluate sibling calls before
/// lowering the builtin itself so a helper can observe the proper memory
/// and storage state. Literals and simple variables retain their shape for
/// pointer recognizers and constant folding.
pub(super) fn ordered<'a>(
    call: &'a YulFunctionCall,
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> Option<std::borrow::Cow<'a, YulFunctionCall>> {
    use std::borrow::Cow;
    if state.function_scopes.is_empty() {
        return Some(Cow::Borrowed(call));
    }
    let mut calls = call
        .arguments
        .iter()
        .enumerate()
        .filter(|(_, a)| matches!(a, Expr::FunctionCall(_)));
    calls.next();
    let mut result = Cow::Borrowed(call);
    for (i, arg) in calls.rev() {
        if !lower_yul_expression(arg, state, ctx, out) {
            return None;
        }
        let name = format!("#yul_arg_{}", ctx.next_label());
        let slot = ctx.allocate_local(name.clone(), None);
        out.push(Instruction::StoreLocal(slot));
        result.to_mut().arguments[i] = Expr::Variable(solang_parser::pt::Identifier {
            loc: call.loc,
            name,
        });
    }
    Some(result)
}

pub(super) fn call(
    call: &YulFunctionCall,
    expected: usize,
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> Option<bool> {
    let name = &call.id.name;
    let (scope, binding) = state
        .function_scopes
        .iter()
        .rev()
        .find_map(|s| Some((s, s.bindings.get(name)?)))?;
    if binding.def.params.len() != call.arguments.len() || binding.def.returns.len() != expected {
        return Some(false);
    }
    if !binding.referenced.replace(true) {
        scope.pending.borrow_mut().push_back(name.clone());
    }
    let symbol = binding.symbol.clone();
    // Yul evaluates arguments right to left. Reverse the parameter bindings
    // in the callee too, avoiding extra spill slots for nested calls.
    out.push(Instruction::LoadLocal(state.memory_handle(ctx)));
    for arg in call.arguments.iter().rev() {
        if !lower_yul_expression(arg, state, ctx, out) {
            return Some(false);
        }
    }
    out.push(Instruction::CallFunction {
        name: symbol,
        arg_count: 1 + call.arguments.len(),
    });
    if expected > 1 {
        let result = ctx.allocate_local("__yul_tuple".into(), None);
        out.push(Instruction::StoreLocal(result));
        for i in 0..expected {
            out.extend([
                Instruction::LoadLocal(result),
                int(i),
                Instruction::ArrayGet,
            ]);
        }
    }
    Some(true)
}

fn int(n: usize) -> Instruction {
    Instruction::PushLiteral(LiteralValue::int(n))
}

fn bind(id: &YulTypedIdentifier, state: &mut YulLoweringState, ctx: &mut LoweringContext) -> usize {
    let name = &id.id.name;
    let slot = ctx.allocate_local(format!("__yul_var_{name}"), None);
    state.yul_locals.insert(name.clone(), slot);
    slot
}

pub(super) fn declare(
    ids: &[YulTypedIdentifier],
    init: Option<&Expr>,
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> bool {
    if let ([id], Some(expr)) = (ids, init) {
        if let Some(address) = pointers::parse(expr, state, ctx) {
            if !address.emit(state, ctx, out) {
                return false;
            }
            let slot = bind(id, state, ctx);
            state.calldata_pointers.insert(slot, address.source);
            out.push(Instruction::StoreLocal(slot));
            return true;
        }
    }
    match init {
        None => out.extend(ids.iter().map(|_| int(0))),
        Some(expr) if ids.len() == 1 => {
            if !lower_yul_expression(expr, state, ctx, out) {
                return false;
            }
        }
        Some(Expr::FunctionCall(f)) => {
            if call(f, ids.len(), state, ctx, out) != Some(true) {
                return false;
            }
        }
        _ => return false,
    }
    for id in ids.iter().rev() {
        out.push(Instruction::StoreLocal(bind(id, state, ctx)));
        slots::bind(&id.id.name, init, state, ctx);
    }
    true
}

pub(super) fn assign(
    targets: &[Expr],
    value: &Expr,
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> bool {
    if let [Expr::Variable(id)] = targets {
        if let Some(&slot) = state.yul_locals.get(&id.name) {
            if let Some(root) = state.calldata_pointers.get(&slot) {
                let Some(next) = pointers::parse(value, state, ctx) else {
                    return false;
                };
                // A loop may advance a cursor but may not make its root
                // depend on which branch or iteration ran last.
                if next.source != *root || !next.emit(state, ctx, out) {
                    return false;
                }
                out.push(Instruction::StoreLocal(slot));
                return true;
            }
        }
        let lowered = if !state.yul_locals.contains_key(&id.name)
            && ctx.variable_type(&id.name) == Some(ValueType::Address)
        {
            opcodes::numeric_operand(value, state, ctx, out)
        } else {
            buffers::read_word(&id.name, value, state, ctx, out)
                .unwrap_or_else(|| lower_yul_expression(value, state, ctx, out))
        };
        if !lowered {
            return false;
        }
    } else {
        let Expr::FunctionCall(f) = value else {
            return false;
        };
        if call(f, targets.len(), state, ctx, out) != Some(true) {
            return false;
        }
    }
    for target in targets.iter().rev() {
        let Expr::Variable(id) = target else {
            return false;
        };
        let name = &id.name;
        if state
            .yul_locals
            .get(name)
            .is_some_and(|slot| state.calldata_pointers.contains_key(slot))
            || pointers::binding(name, state, ctx).is_some()
        {
            return false;
        }
        slots::bind(name, Some(value), state, ctx);
        if !state.yul_locals.contains_key(name)
            && ctx.variable_type(name) == Some(ValueType::Address)
        {
            // A Solidity address crossing a Neo call boundary must be exactly
            // 20 little-endian bytes. Keep the low 160 bits (including for
            // negative words), then set bit 160 to force a full-width buffer.
            let sentinel = BigInt::one() << 160usize;
            out.extend([
                Instruction::PushLiteral(LiteralValue::Integer(&sentinel - 1u8)),
                Instruction::BinaryOp(BinaryOperator::BitAnd),
                Instruction::PushLiteral(LiteralValue::Integer(sentinel)),
                Instruction::BinaryOp(BinaryOperator::BitOr),
                Instruction::Convert {
                    target: ConvertTarget::ByteArray,
                },
                Instruction::PushLiteral(LiteralValue::int(0)),
                Instruction::PushLiteral(LiteralValue::int(20)),
                Instruction::Substr,
                Instruction::Convert {
                    target: ConvertTarget::ByteArray,
                },
            ]);
        }
        if !state.yul_locals.contains_key(name)
            && ctx.variable_type(name) == Some(ValueType::Boolean)
        {
            out.push(Instruction::Convert {
                target: ConvertTarget::Boolean,
            });
        }
        out.push(if let Some(&slot) = state.yul_locals.get(name) {
            Instruction::StoreLocal(slot)
        } else if let Some(&arg) = ctx.param_index_map.get(name) {
            Instruction::StoreParameter(arg)
        } else if let Some(slot) = ctx.resolve_local(name) {
            Instruction::StoreLocal(slot)
        } else {
            return false;
        });
    }
    true
}

fn emit(binding: &Binding, outer: &mut YulLoweringState, parent: &mut LoweringContext) -> bool {
    let def = &binding.def;
    // A function can see constants and lexical functions, never caller
    // variables, scratch locals or break/continue destinations.
    let mut ctx = LoweringContext::new(
        &parent.function_name,
        &parent.current_contract_name,
        parent.current_function_selector,
        parent.is_safe,
        false,
        HashMap::new(),
        &[],
        parent.state_variables,
        parent.state_index_map,
        parent.state_types,
        parent.defined_struct_types,
        parent.value_types,
        parent.struct_fixed_array_bounds,
        parent.struct_enum_fields,
        parent.event_index_map,
        parent.event_signature_map,
        parent.event_params_map,
        parent.error_signature_map,
        parent.enum_variant_map,
        parent.contract_types,
        parent.selector_registry,
        parent.function_names,
        parent.function_overloads,
        parent.function_first_param_types,
        parent.function_return_types,
        parent.function_return_type_strings,
        parent.using_target_types,
        parent.using_function_list_targets,
        parent.using_function_list_scope_targets,
        parent.function_param_names,
        parent.void_functions,
        parent.multi_return_functions,
        parent.externally_callable_functions,
        parent.super_method_map,
        parent.library_storage_bodies,
        parent.storage_pointer_returning_fns,
        parent.using_operator_bindings,
    );
    ctx.dialect = parent.dialect;
    // The EVM return opcode uses the enclosing Solidity signature.
    ctx.return_types.clone_from(&parent.return_types);
    ctx.yul_namespace.clone_from(&parent.yul_namespace);
    ctx.label_counter = parent.label_counter;
    let end = ctx.next_label();
    let mut state = YulLoweringState::new();
    state.linear = outer.linear;
    state.function_scopes.clone_from(&outer.function_scopes);
    state.leave_target = Some(end);
    let mut code = vec![
        Instruction::LoadParameter(0),
        Instruction::StoreLocal(state.memory_handle(&mut ctx)),
    ];
    for (i, id) in def.params.iter().rev().enumerate() {
        code.extend([
            Instruction::LoadParameter(i + 1),
            Instruction::StoreLocal(bind(id, &mut state, &mut ctx)),
        ]);
    }
    let mut results = Vec::new();
    for id in &def.returns {
        let slot = bind(id, &mut state, &mut ctx);
        results.push(slot);
        code.extend([int(0), Instruction::StoreLocal(slot)]);
    }
    if !lower_yul_block_stmts(&def.body.statements, &mut state, &mut ctx, &mut code) {
        return false;
    }
    code.push(Instruction::Label(end));
    if results.is_empty() {
        code.push(Instruction::ReturnVoid);
    } else {
        code.extend(results.iter().rev().copied().map(Instruction::LoadLocal));
        if results.len() > 1 {
            code.extend([int(results.len()), Instruction::Pack]);
        }
        code.push(Instruction::Return);
    }
    outer.uses_memory |= state.uses_memory;
    outer.wide_scratch |= state.wide_scratch;
    outer.copies_return_data |= state.copies_return_data;
    parent.label_counter = ctx.label_counter;
    parent.warnings.append(&mut ctx.warnings);
    parent.errors.append(&mut ctx.errors);
    parent.yul_helpers.append(&mut ctx.yul_helpers);
    parent.yul_helpers.push(Function {
        name: binding.symbol.clone(),
        kind: FunctionKind::Regular,
        parameters: vec![ValueType::Any; def.params.len() + 1],
        returns: vec![ValueType::Any; usize::from(!results.is_empty())],
        basic_blocks: vec![BasicBlock { instructions: code }],
        local_count: ctx.local_count,
    });
    true
}
