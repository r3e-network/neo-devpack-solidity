//! Yul `leave` finishes the helper, but `return` and `stop` terminate
//! the enclosing Solidity invocation. Only routines that can reach such
//! an exit participate in this private convention. An empty array means
//! normal void completion, [result, 0] is an ordinary value (possibly a
//! tuple), and [payload] signals exit, including for a zero payload.
use super::*;
use std::collections::{HashMap, HashSet};

pub(super) fn propagate(
    ctx: &mut LoweringContext,
    first: usize,
    out: &mut Vec<Instruction>,
    start: usize,
) -> bool {
    let helpers = &ctx.yul_helpers[first..];
    if helpers.is_empty() {
        return true;
    }
    let mut callers: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut pending = Vec::new();
    for f in helpers {
        // The last instruction is always the normal epilogue emitted in
        // functions::emit. Any earlier RET comes from a Yul halt opcode.
        let Some((_, body)) = f.basic_blocks[0].instructions.split_last() else {
            return false;
        };
        for op in body {
            match op {
                Instruction::Return => pending.push(f.name.as_str()),
                Instruction::CallFunction { name, .. } => {
                    callers.entry(name).or_default().push(&f.name)
                }
                _ => {}
            }
        }
    }
    let mut affected = HashSet::new();
    while let Some(name) = pending.pop() {
        if affected.insert(name) {
            if let Some(sites) = callers.get(name) {
                pending.extend(sites);
            }
        }
    }
    if affected.is_empty() {
        return true;
    }
    let exits: HashMap<_, _> = helpers
        .iter()
        .filter(|f| affected.contains(f.name.as_str()))
        .map(|f| (f.name.clone(), !f.returns.is_empty()))
        .collect();
    let mut helpers = ctx.yul_helpers.split_off(first);
    for f in &mut helpers {
        if exits.contains_key(&f.name) {
            f.returns = vec![ValueType::Any];
            if !rewrite(
                &mut f.basic_blocks[0].instructions,
                0,
                false,
                &exits,
                &mut f.local_count,
                ctx,
            ) {
                return false;
            }
        }
    }
    ctx.yul_helpers.append(&mut helpers);
    let mut count = ctx.local_count;
    let ok = rewrite(out, start, true, &exits, &mut count, ctx);
    ctx.local_count = count;
    ok
}

fn rewrite(
    out: &mut Vec<Instruction>,
    start: usize,
    root: bool,
    exits: &HashMap<String, bool>,
    local_count: &mut u16,
    ctx: &mut LoweringContext,
) -> bool {
    use Instruction::{
        ArrayGet, BinaryOp, CallFunction, Depth, Drop, Dup, GetSize, Jump, JumpIf, Label,
        LoadLocal, Pack, Return, ReturnVoid, StoreLocal, Swap,
    };
    let int = |n: i32| Instruction::PushLiteral(LiteralValue::int(n));
    let body = out.split_off(start);
    // CALL_L shares the caller's evaluation stack. A helper can terminate
    // mid-expression. Preserve older operands belonging to enclosing frames
    // and discard only temporaries of the current frame on the way out.
    let depth = usize::from(*local_count);
    let payload = depth + 1;
    let unwind = body
        .iter()
        .any(|op| matches!(op, CallFunction {name, ..} if exits.get(name) == Some(&true)));
    if unwind {
        let Some(count) = local_count.checked_add(2) else {
            return false;
        };
        *local_count = count;
        out.extend([Depth, StoreLocal(depth)]);
    }
    let len = body.len();
    for (i, op) in body.into_iter().enumerate() {
        match &op {
            CallFunction { name, .. } if exits.contains_key(name) => {
                let value = exits[name];
                let resume = ctx.next_label();
                out.extend([
                    op,
                    Dup,
                    GetSize,
                    int(1),
                    BinaryOp(BinaryOperator::Eq),
                    JumpIf { target: resume },
                ]);
                if value {
                    let check = ctx.next_label();
                    let done = ctx.next_label();
                    out.extend([
                        StoreLocal(payload),
                        Label(check),
                        Depth,
                        LoadLocal(depth),
                        BinaryOp(BinaryOperator::Gt),
                        JumpIf { target: done },
                        Drop(ValueType::Any),
                        Jump { target: check },
                        Label(done),
                        LoadLocal(payload),
                    ]);
                }
                if root {
                    out.extend([int(0), ArrayGet]);
                }
                out.extend([Return, Label(resume)]);
                if value {
                    out.extend([int(0), ArrayGet]);
                } else {
                    out.push(Drop(ValueType::Any));
                }
            }
            Return if !root && i + 1 == len => out.extend([int(0), Swap, int(2), Pack, Return]),
            Return if !root => out.extend([int(1), Pack, Return]),
            ReturnVoid if !root => out.extend([int(0), Pack, Return]),
            _ => out.push(op),
        }
    }
    true
}
