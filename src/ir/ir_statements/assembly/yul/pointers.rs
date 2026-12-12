//! Calldata addresses are meaningful only relative to the bytes they came
//! from. Keep the root argument/local alongside each offset. An offset may
//! be copied or displaced, but cannot escape as an absolute EVM address.
use super::*;
use solang_parser::pt::YulExpression as Expr;
use Instruction::{LoadLocal, LoadParameter, StoreLocal};

pub(super) struct Binding {
    pub slot: usize,
    pub source: Instruction,
    pub pos: usize,
    pub count: usize,
    pub bytes: bool,
}

pub(super) fn binding<'a>(
    name: &str,
    state: &'a YulLoweringState,
    ctx: &LoweringContext,
) -> Option<&'a Binding> {
    if state.yul_locals.contains_key(name) {
        return None;
    }
    let slot = ctx.resolve_local(name)?;
    state
        .calldata_bindings
        .iter()
        .rev()
        .find(|b| b.slot == slot)
}

// Delay materializing byte slices until after the user's in-block checks.
// In particular, an invalid range must reach the Solidity custom revert
// instead of causing an earlier Neo SUBSTR exception.
pub(super) fn finish(start: usize, state: &mut YulLoweringState, out: &mut Vec<Instruction>) {
    for view in state.calldata_bindings.drain(start..) {
        if view.bytes {
            out.extend([
                view.source,
                LoadLocal(view.pos),
                LoadLocal(view.count),
                Instruction::Substr,
                Instruction::Convert {
                    target: ConvertTarget::ByteArray,
                },
                StoreLocal(view.slot),
            ]);
        }
    }
}

pub(super) struct Address<'a> {
    pub source: Instruction,
    pos: Option<usize>,
    offsets: Vec<&'a Expr>,
}

impl Address<'_> {
    /// Emit a byte offset, evaluating displacements right to left as in Yul.
    pub fn emit(
        &self,
        state: &mut YulLoweringState,
        ctx: &mut LoweringContext,
        out: &mut Vec<Instruction>,
    ) -> bool {
        let mut pushed = false;
        for &expr in &self.offsets {
            if !lower_yul_expression(expr, state, ctx, out) {
                return false;
            }
            if pushed {
                add(out);
            }
            pushed = true;
        }
        if let Some(pos) = self.pos {
            out.push(LoadLocal(pos));
            if pushed {
                add(out);
            }
        } else if !pushed {
            out.push(Instruction::PushLiteral(LiteralValue::int(0)));
        }
        true
    }
}

fn add(out: &mut Vec<Instruction>) {
    out.push(Instruction::CallFunction {
        name: "#yul_add".into(),
        arg_count: 2,
    });
}

pub(super) fn parse<'a>(
    expr: &'a Expr,
    state: &YulLoweringState,
    ctx: &LoweringContext,
) -> Option<Address<'a>> {
    let (source, pos) = match expr {
        Expr::SuffixAccess(_, base, id) if id.name == "offset" => {
            let name = arrays::variable(base)?;
            if let Some(view) = binding(name, state, ctx) {
                (view.source.clone(), Some(view.pos))
            } else if buffers::memory_bytes(name, state, ctx) {
                let load = if let Some(&param) = ctx.param_index_map.get(name) {
                    LoadParameter(param)
                } else {
                    LoadLocal(ctx.resolve_local(name)?)
                };
                (load, None)
            } else {
                return None;
            }
        }
        Expr::Variable(id) => {
            let slot = *state.yul_locals.get(&id.name)?;
            (state.calldata_pointers.get(&slot)?.clone(), Some(slot))
        }
        _ => {
            let [a, b] = arrays::args(expr, "add")? else {
                return None;
            };
            if let Some(mut ptr) = parse(b, state, ctx) {
                ptr.offsets.push(a);
                return Some(ptr);
            }
            let mut ptr = parse(a, state, ctx)?;
            ptr.offsets.insert(0, b);
            return Some(ptr);
        }
    };
    Some(Address {
        source,
        pos,
        offsets: Vec::new(),
    })
}

/// Only compare pointers relative to the same input. Two independent
/// Neo arguments have no shared calldata address space.
pub(super) fn pair(
    args: &[Expr],
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> Option<bool> {
    let [a, b] = args else { return None };
    let a = parse(a, state, ctx)?;
    let b = parse(b, state, ctx)?;
    if a.source != b.source || !b.emit(state, ctx, out) || !a.emit(state, ctx, out) {
        return Some(false);
    }
    out.push(Instruction::Swap);
    Some(true)
}
