//! Limit library lowering to the transitive dependencies of the current host.
//! Work on expanded bodies so calls introduced by modifiers and base constructors
//! count too. Match by name conservatively, leaving overload selection to the IR.

use super::*;
use std::collections::HashMap;

pub(super) fn retain_referenced_helpers(contract: &mut ContractIR, host_len: usize) {
    if contract.functions.len() == host_len {
        return;
    }
    let helpers = contract.functions.split_off(host_len);
    let mut refs = References::default();
    for helper in &helpers {
        refs.unused
            .entry(&helper.name)
            .or_default()
            .extend(&helper.body);
    }
    for directive in &contract.using_directives {
        // Operator calls have no explicit function name in the expression.
        for (_, name) in &directive.operator_bindings {
            refs.mark(name);
        }
    }
    for state in &contract.state_variables {
        if let Some(init) = &state.initializer {
            refs.expression(init);
        }
    }
    for function in &contract.functions {
        if let Some(body) = &function.body {
            refs.statement(body);
        }
    }
    while let Some(body) = refs.pending.pop() {
        refs.statement(body);
    }

    // Keep declaration order stable for overload mangling and method offsets.
    let keep: Vec<_> = helpers
        .iter()
        .map(|f| !refs.unused.contains_key(f.name.as_str()))
        .collect();
    contract.functions.extend(
        helpers
            .into_iter()
            .zip(keep)
            .filter_map(|(f, keep)| keep.then_some(f)),
    );
}

#[derive(Default)]
struct References<'a> {
    unused: HashMap<&'a str, Vec<&'a Statement>>,
    pending: Vec<&'a Statement>,
}

impl References<'_> {
    fn mark(&mut self, name: &str) {
        // Remove before following edges, including mutually recursive calls.
        if let Some(bodies) = self.unused.remove(name) {
            self.pending.extend(bodies);
        }
    }

    fn statement(&mut self, stmt: &Statement) {
        use Statement as S;
        stacker::maybe_grow(32 * 1024, 1024 * 1024, || match stmt {
            S::Block { statements, .. } => {
                for s in statements {
                    self.statement(s);
                }
            }
            S::If(_, cond, yes, no) => {
                self.expression(cond);
                self.statement(yes);
                if let Some(no) = no {
                    self.statement(no);
                }
            }
            S::While(_, cond, body) | S::DoWhile(_, body, cond) => {
                self.expression(cond);
                self.statement(body);
            }
            S::For(_, init, cond, step, body) => {
                for s in [init, body].into_iter().flatten() {
                    self.statement(s);
                }
                for e in [cond, step].into_iter().flatten() {
                    self.expression(e);
                }
            }
            S::Expression(_, e)
            | S::Emit(_, e)
            | S::Return(_, Some(e))
            | S::VariableDefinition(_, _, Some(e)) => self.expression(e),
            S::Revert(_, _, args) => {
                for arg in args {
                    self.expression(arg);
                }
            }
            S::Args(_, args) | S::RevertNamedArgs(_, _, args) => {
                for arg in args {
                    self.expression(&arg.expr);
                }
            }
            S::Try(_, call, returns, catches) => {
                self.expression(call);
                if let Some((_, body)) = returns {
                    self.statement(body);
                }
                for clause in catches {
                    let (CatchClause::Simple(_, _, body) | CatchClause::Named(_, _, _, body)) =
                        clause;
                    self.statement(body);
                }
            }
            S::Assembly { .. }
            | S::Continue(_)
            | S::Break(_)
            | S::Error(_)
            | S::Return(_, None)
            | S::VariableDefinition(_, _, None) => {}
        });
    }

    fn expression(&mut self, expr: &Expression) {
        use Expression as E;
        stacker::maybe_grow(32 * 1024, 1024 * 1024, || match expr {
            E::Variable(id) => self.mark(&id.name),
            E::MemberAccess(_, base, member) => {
                self.mark(&member.name);
                self.expression(base);
            }
            E::FunctionCall(_, callee, args) => {
                self.expression(callee);
                for arg in args {
                    self.expression(arg);
                }
            }
            E::NamedFunctionCall(_, callee, args) => {
                self.expression(callee);
                for arg in args {
                    self.expression(&arg.expr);
                }
            }
            E::FunctionCallBlock(_, call, block) => {
                self.expression(call);
                self.statement(block);
            }
            E::ConditionalOperator(_, cond, yes, no) => {
                self.expression(cond);
                self.expression(yes);
                self.expression(no);
            }
            E::ArraySubscript(_, base, index) => {
                self.expression(base);
                if let Some(index) = index {
                    self.expression(index);
                }
            }
            E::ArraySlice(_, base, start, end) => {
                self.expression(base);
                for e in [start, end].into_iter().flatten() {
                    self.expression(e);
                }
            }
            E::ArrayLiteral(_, elems) => {
                for e in elems {
                    self.expression(e);
                }
            }
            E::List(_, fields) => {
                for (_, field) in fields {
                    if let Some(field) = field {
                        self.expression(&field.ty);
                    }
                }
            }
            _ => {
                // The parser exposes every unary, binary and assignment operand.
                let (left, right) = expr.components();
                for e in [left, right].into_iter().flatten() {
                    self.expression(e);
                }
            }
        });
    }
}
