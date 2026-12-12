//! A shared byte-addressed view for Yul loops that walk Solidity memory.
//! A cursor can move through the length word, payload and padding, so a
//! typed array index alone cannot represent it.
use super::*;
use arrays::{args, number, store, variable};
use solang_parser::pt::{YulBlock, YulExpression as Expr, YulStatement as Stmt};
use Instruction::{BinaryOp, Convert, Dup, GetSize, LoadLocal, MemCpy, StoreLocal};

fn int(n: u32) -> Instruction {
    Instruction::PushLiteral(LiteralValue::Integer(n.into()))
}

struct Object<'a> {
    name: &'a str,
    pointer: usize,
    load: Instruction,
    save: Instruction,
}

fn binding(name: &str, ctx: &LoweringContext) -> Option<(Instruction, Instruction)> {
    if let Some(&i) = ctx.param_index_map.get(name) {
        Some((
            Instruction::LoadParameter(i),
            Instruction::StoreParameter(i),
        ))
    } else {
        let i = ctx.resolve_local(name)?;
        Some((LoadLocal(i), StoreLocal(i)))
    }
}

// Only lift explicit pointer bindings. A loop that merely reads mload(data)
// or directly indexes a typed payload can keep using the cheaper typed path.
fn cursor(expr: &Expr) -> Option<&str> {
    if let Some([base, _]) = args(expr, "add") {
        return variable(base);
    }
    variable(expr)
}

fn allocation<'a>(block: &'a YulBlock, ctx: &LoweringContext) -> Option<(&'a str, &'a Expr)> {
    let Stmt::Assign(_, lhs, rhs) = block.statements.first()? else {
        return None;
    };
    let [dest] = lhs.as_slice() else { return None };
    let name = variable(dest)?;
    let [addr] = args(rhs, "mload")? else {
        return None;
    };
    if !number(addr, 64) {
        return None;
    }
    let (_, size) = block
        .statements
        .iter()
        .rev()
        .filter_map(store)
        .find(|(pos, _)| variable(pos) == Some(name))?;
    // Reserve the result before running the loop. Only use lengths
    // available at block entry, never evaluate a Yul call twice.
    if matches!(size, Expr::NumberLiteral(..) | Expr::HexNumberLiteral(..))
        || variable(size)
            .is_some_and(|s| matches!(ctx.variable_type(s), Some(ValueType::Integer { .. })))
    {
        Some((name, size))
    } else {
        None
    }
}

/// Copy the top integer to a length word or the free memory pointer.
fn store_size(
    mem: usize,
    offset: Instruction,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) {
    out.push(Convert {
        target: ConvertTarget::ByteArray,
    });
    coerce_to_fixed_bytes(32, true, ctx, out);
    let word = ctx.allocate_local("__linear_size".into(), None);
    out.extend([
        StoreLocal(word),
        LoadLocal(mem),
        offset,
        LoadLocal(word),
        int(0),
        int(32),
        MemCpy,
    ]);
}

impl Object<'_> {
    fn write_back(
        &self,
        fresh: bool,
        mem: usize,
        ctx: &mut LoweringContext,
        out: &mut Vec<Instruction>,
    ) {
        let pos = LoadLocal(self.pointer);
        let start = ctx.allocate_local("__linear_start".into(), None);
        out.extend([
            pos.clone(),
            int(32),
            BinaryOp(BinaryOperator::Add),
            StoreLocal(start),
            LoadLocal(mem),
            pos,
            int(32),
            Instruction::Substr,
        ]);
        reverse_word(out);
        let len = ctx.allocate_local("__linear_len".into(), None);
        out.push(StoreLocal(len));
        let replace = ctx.next_label();
        let end = ctx.next_label();
        if !fresh {
            // Preserve existing mutable buffers so aliases see in-place writes.
            out.extend([
                self.load.clone(),
                GetSize,
                LoadLocal(len),
                BinaryOp(BinaryOperator::Eq),
                Instruction::JumpIf { target: replace },
                self.load.clone(),
                Convert {
                    target: ConvertTarget::Buffer,
                },
                Dup,
                self.save.clone(),
                int(0),
                LoadLocal(mem),
                LoadLocal(start),
                LoadLocal(len),
                MemCpy,
                Instruction::Jump { target: end },
                Instruction::Label(replace),
            ]);
        }
        out.extend([
            LoadLocal(mem),
            LoadLocal(start),
            LoadLocal(len),
            Instruction::Substr,
            Convert {
                target: ConvertTarget::Buffer,
            },
            self.save.clone(),
            Instruction::Label(end),
        ]);
    }
}

pub(super) fn lower(
    block: &YulBlock,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> Option<bool> {
    let mut state = YulLoweringState::new();
    let alloc = allocation(block, ctx).filter(|(name, _)| buffers::memory_bytes(name, &state, ctx));
    if alloc.is_none() && !block.statements.iter().any(|s| matches!(s, Stmt::For(_))) {
        return None;
    }
    let mut names = Vec::new();
    // A packed batch can bind its first pointer inside the loop body.
    // Include those bindings before allocating the shared memory image.
    let nested = block
        .statements
        .iter()
        .filter_map(|stmt| match stmt {
            Stmt::For(loop_) => Some(loop_.execution_block.statements.iter()),
            _ => None,
        })
        .flatten();
    for stmt in block.statements.iter().chain(nested) {
        if let Stmt::VariableDeclaration(_, _, Some(init)) = stmt {
            if let Some(name) = cursor(init).filter(|n| buffers::memory_bytes(n, &state, ctx)) {
                if !names.contains(&name) {
                    names.push(name);
                }
            }
        }
    }
    if let Some((name, _)) = alloc {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    if names.is_empty() {
        return None;
    }
    let mut code = Vec::new();
    state.linear = true;
    let mem = state.ensure_memory(ctx);
    let mut objects = Vec::new();
    code.push(int(128));
    for name in names {
        let (load, save) = binding(name, ctx)?;
        let pointer = ctx.allocate_local(format!("__linear_{name}"), None);
        state.yul_locals.insert(name.to_owned(), pointer);
        if alloc.is_none_or(|(dest, _)| name != dest) {
            // Advance past the length and the payload rounded up to 32 bytes.
            code.extend([
                Dup,
                StoreLocal(pointer),
                load.clone(),
                GetSize,
                int(63),
                BinaryOp(BinaryOperator::Add),
                int(32),
                BinaryOp(BinaryOperator::Div),
                int(32),
                BinaryOp(BinaryOperator::Mul),
                BinaryOp(BinaryOperator::Add),
            ]);
        }
        objects.push(Object {
            name,
            pointer,
            load,
            save,
        });
    }
    let free = ctx.allocate_local("__linear_free".into(), None);
    code.extend([Dup, StoreLocal(free)]);
    if let Some((_, size)) = alloc {
        if !lower_yul_expression(size, &mut state, ctx, &mut code) {
            return Some(false);
        }
        code.push(BinaryOp(BinaryOperator::Add));
    }
    // Include the length word and room for unaligned final reads/stores.
    code.extend([
        int(128),
        BinaryOp(BinaryOperator::Add),
        Instruction::NewBuffer,
        StoreLocal(mem),
        LoadLocal(free),
    ]);
    store_size(mem, int(64), ctx, &mut code);
    for obj in &objects {
        if alloc.is_some_and(|(dest, _)| obj.name == dest) {
            continue;
        }
        code.extend([obj.load.clone(), GetSize]);
        store_size(mem, LoadLocal(obj.pointer), ctx, &mut code);
        code.extend([
            LoadLocal(mem),
            LoadLocal(obj.pointer),
            int(32),
            BinaryOp(BinaryOperator::Add),
            obj.load.clone(),
            int(0),
            obj.load.clone(),
            GetSize,
            MemCpy,
        ]);
    }
    if !lower_yul_block_stmts(&block.statements, &mut state, ctx, &mut code) {
        return Some(false);
    }
    for obj in objects {
        obj.write_back(
            alloc.is_some_and(|(dest, _)| obj.name == dest),
            mem,
            ctx,
            &mut code,
        );
    }
    out.extend(code);
    Some(true)
}
