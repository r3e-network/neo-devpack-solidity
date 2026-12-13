//! Keep typed byte buffers separate from the flat Yul scratch space.
use super::arrays::{args, offset, variable};
use super::*;
use solang_parser::pt::{YulBlock, YulExpression as Expr, YulStatement as Stmt};

fn int(n: usize) -> Instruction {
    Instruction::PushLiteral(LiteralValue::Integer(n.into()))
}

/// A zero-length calldata slice has a direct NeoVM representation. Require
/// both writes to the same binding before replacing the whole block.
pub(super) fn empty_calldata(
    block: &YulBlock,
    ctx: &LoweringContext,
    out: &mut Vec<Instruction>,
) -> Option<()> {
    fn zero_write(stmt: &Stmt) -> Option<(&str, &str)> {
        let Stmt::Assign(_, targets, value) = stmt else {
            return None;
        };
        let [Expr::SuffixAccess(_, base, suffix)] = targets.as_slice() else {
            return None;
        };
        if !super::arrays::number(value, 0) {
            return None;
        }
        Some((variable(base)?, &suffix.name))
    }
    let [first, second] = block.statements.as_slice() else {
        return None;
    };
    let (name, a) = zero_write(first)?;
    let (other, b) = zero_write(second)?;
    if name != other || !matches!((a, b), ("offset", "length") | ("length", "offset")) {
        return None;
    }
    if !matches!(
        ctx.variable_type(name)?,
        ValueType::String | ValueType::ByteArray { fixed_len: None }
    ) {
        return None;
    }
    let store = if let Some(&index) = ctx.param_index_map.get(name) {
        Instruction::StoreParameter(index)
    } else {
        Instruction::StoreLocal(ctx.resolve_local(name)?)
    };
    out.push(Instruction::PushLiteral(
        LiteralValue::ByteArray(Vec::new()),
    ));
    out.push(store);
    Some(())
}

/// Model a length update and a write at the start of a memory bytes object.
pub(super) fn replace_prefix(
    buffer: usize,
    result: usize,
    bytes: usize,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) {
    use Instruction::{BinaryOp, GetSize, JumpIf, Label, LoadLocal, MemCpy, NewBuffer, StoreLocal};
    let dst = ctx.allocate_local("#prefix_out".into(), None);
    let copy = ctx.allocate_local("#prefix_copy".into(), None);
    // A short response overwrites only its own bytes. Retain the input
    // suffix and zero-fill any extension before adjusting the length.
    out.extend([LoadLocal(bytes), NewBuffer, StoreLocal(dst)]);
    for source in [buffer, result] {
        let ready = ctx.next_label();
        out.extend([
            LoadLocal(bytes),
            StoreLocal(copy),
            LoadLocal(source),
            GetSize,
            LoadLocal(bytes),
            BinaryOp(BinaryOperator::Lt),
            JumpIf { target: ready },
            LoadLocal(source),
            GetSize,
            StoreLocal(copy),
            Label(ready),
            LoadLocal(dst),
            int(0),
            LoadLocal(source),
            int(0),
            LoadLocal(copy),
            MemCpy,
        ]);
    }
    out.extend([LoadLocal(dst), StoreLocal(buffer)]);
}

/// ShortStrings writes the length followed by the packed bytes32 word.
/// The low length byte of the word is outside the visible string.
pub(super) fn packed_string(
    block: &YulBlock,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> Option<()> {
    let [Stmt::FunctionCall(first), Stmt::FunctionCall(second)] = block.statements.as_slice()
    else {
        return None;
    };
    let [dest, len] = first.arguments.as_slice() else {
        return None;
    };
    let [address, word] = second.arguments.as_slice() else {
        return None;
    };
    let name = variable(dest)?;
    if first.id.name != "mstore"
        || second.id.name != "mstore"
        || variable(offset(address, 32)?)? != name
    {
        return None;
    }
    let buffer = ctx.resolve_local(name)?;
    let bytes = ctx.resolve_local(variable(len)?)?;
    let source = variable(word)?;
    if ctx.storage_alias(name).is_some()
        || !matches!(
            ctx.local_type(buffer)?,
            ValueType::String | ValueType::ByteArray { fixed_len: None }
        )
        || !matches!(
            ctx.local_type(bytes)?,
            ValueType::Integer { signed: false, .. }
        )
    {
        return None;
    }
    let (ty, load) = if let Some(&index) = ctx.param_index_map.get(source) {
        (
            ctx.parameter_type(source)?,
            Instruction::LoadParameter(index),
        )
    } else {
        let index = ctx.resolve_local(source)?;
        (ctx.local_type(index)?, Instruction::LoadLocal(index))
    };
    if !matches!(
        ty,
        ValueType::ByteArray {
            fixed_len: Some(32)
        }
    ) {
        return None;
    }
    let result = ctx.allocate_local("#packed_word".into(), None);
    out.extend([load, Instruction::StoreLocal(result)]);
    replace_prefix(buffer, result, bytes, ctx, out);
    Some(())
}

pub(super) fn memory_bytes(name: &str, state: &YulLoweringState, ctx: &LoweringContext) -> bool {
    if state.yul_locals.contains_key(name) || ctx.storage_alias(name).is_some() {
        return false;
    }
    let ty = ctx
        .parameter_type(name)
        .or_else(|| ctx.local_type(ctx.resolve_local(name)?));
    matches!(
        ty,
        Some(ValueType::String | ValueType::ByteArray { fixed_len: None })
    )
}

pub(super) enum Position<'a> {
    Constant(usize),
    Index(&'a Expr),
}

impl Position<'_> {
    pub(super) fn emit(
        self,
        state: &mut YulLoweringState,
        ctx: &mut LoweringContext,
        out: &mut Vec<Instruction>,
    ) -> bool {
        match self {
            Self::Constant(n) => {
                out.push(int(n));
                true
            }
            Self::Index(expr) => lower_yul_expression(expr, state, ctx, out),
        }
    }
}

/// Resolve a Solidity payload address, keeping the length word out of
/// NeoVM offsets. Accept both operand orders and folded constant offsets.
pub(super) fn payload<'a>(
    expr: &'a Expr,
    state: &YulLoweringState,
    ctx: &LoweringContext,
) -> Option<(&'a Expr, Position<'a>)> {
    fn literal(e: &Expr) -> Option<usize> {
        match e {
            Expr::NumberLiteral(_, value, exp, _) if exp.is_empty() => value.parse().ok(),
            Expr::HexNumberLiteral(_, value, _) => {
                usize::from_str_radix(value.trim_start_matches("0x"), 16).ok()
            }
            _ => None,
        }
    }
    let [a, b] = args(expr, "add")? else {
        return None;
    };
    let typed = |e| variable(e).is_some_and(|name| memory_bytes(name, state, ctx));
    for (base, index) in [(a, b), (b, a)] {
        if typed(base) {
            if let Some(pos) = literal(index).and_then(|n| n.checked_sub(32)) {
                return Some((base, Position::Constant(pos)));
            }
        }
        if let Some([x, y]) = args(base, "add") {
            for (ptr, head) in [(x, y), (y, x)] {
                if typed(ptr) && literal(head) == Some(32) {
                    return Some((ptr, Position::Index(index)));
                }
            }
        }
    }
    None
}

/// `revert(add(32, ptr), mload(ptr))` bubbles a whole `bytes memory` value.
/// NeoVM keeps such a value as one ByteString instead of an EVM memory
/// pointer, so the pair carries neither an offset to add nor a length word to
/// load: the payload itself is already the requested slice.
pub(super) fn whole_payload<'a>(
    offset: &'a Expr,
    length: &'a Expr,
    state: &YulLoweringState,
    ctx: &LoweringContext,
) -> Option<&'a Expr> {
    let (base, Position::Constant(0)) = payload(offset, state, ctx)? else {
        return None;
    };
    let name = variable(base)?;
    let [loaded] = args(length, "mload")? else {
        return None;
    };
    (variable(loaded) == Some(name)).then_some(base)
}

/// NeoVM literals are immutable. Convert once and retain the mutable
/// reference in the Solidity variable. Existing Buffers keep their identity.
pub(super) fn writable(
    base: &Expr,
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> bool {
    let Some(name) = variable(base) else {
        return false;
    };
    let store = if let Some(&slot) = ctx.param_index_map.get(name) {
        Instruction::StoreParameter(slot)
    } else if let Some(slot) = ctx.resolve_local(name) {
        Instruction::StoreLocal(slot)
    } else {
        return false;
    };
    if !lower_yul_expression(base, state, ctx, out) {
        return false;
    }
    out.extend([
        Instruction::Convert {
            target: ConvertTarget::Buffer,
        },
        Instruction::Dup,
        store,
    ]);
    true
}

/// Copy up to a word from the byte payload without converting it through
/// a signed NeoVM integer. Leave the unused low bytes zero in the buffer.
pub(super) fn read_word(
    target: &str,
    expr: &Expr,
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> Option<bool> {
    if state.yul_locals.contains_key(target) {
        return None;
    }
    let ValueType::ByteArray {
        fixed_len: Some(width),
    } = ctx.variable_type(target)?
    else {
        return None;
    };
    // Arithmetic on a packed bytes32 yields a Neo Integer. If it escapes
    // as a Solidity value, keep all 32 big-endian bytes across storage
    // writes and subsequent calls (including leading zeroes).
    if width == 32
        && matches!(expr, Expr::FunctionCall(call) if matches!(call.id.name.as_str(),
        "and" | "or" | "xor" | "not" | "shl" | "shr" | "sar" | "signextend"
        | "add" | "sub" | "mul" | "div" | "mod"))
    {
        return Some(encode_word(expr, state, ctx, out));
    }
    let ok = if let Some([index]) = args(expr, "blockhash") {
        if !lower_yul_expression(index, state, ctx, out) {
            return Some(false);
        }
        emit_block_hash(ctx, out);
        true
    } else if let Some([addr]) = args(expr, "calldataload") {
        read_calldata(addr, state, ctx, out, false)?
    } else {
        let [addr] = args(expr, "mload")? else {
            return None;
        };
        // A bytesN destination takes the leading bytes of the big-endian
        // word. Going through a numeric value loses zeroes and reverses it.
        if matches!(addr, Expr::NumberLiteral(..) | Expr::HexNumberLiteral(..))
            || variable(addr).is_some_and(|n| state.yul_locals.contains_key(n))
        {
            out.push(Instruction::LoadLocal(state.ensure_memory(ctx)));
            if !lower_yul_expression(addr, state, ctx, out) {
                return Some(false);
            }
            out.extend([
                int(width as usize),
                Instruction::Substr,
                Instruction::Convert {
                    target: ConvertTarget::ByteArray,
                },
            ]);
            return Some(true);
        }
        read_payload(addr, state, ctx, out, false)?
    };
    if ok && width < 32 {
        out.extend([
            int(0),
            int(width as usize),
            Instruction::Substr,
            Instruction::Convert {
                target: ConvertTarget::ByteArray,
            },
        ]);
    }
    Some(ok)
}

/// A numeric mload reads a big-endian word. Only reverse the fresh copy,
/// never the source buffer shared with its Solidity caller.
pub(super) fn read_payload(
    addr: &Expr,
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
    numeric: bool,
) -> Option<bool> {
    if numeric && variable(addr).is_some_and(|name| memory_bytes(name, state, ctx)) {
        if !lower_yul_expression(addr, state, ctx, out) {
            return Some(false);
        }
        out.push(Instruction::GetSize);
        return Some(true);
    }
    let (base, index) = payload(addr, state, ctx)?;
    read_at(base, index, state, ctx, out, numeric)
}

pub(super) fn read_calldata(
    addr: &Expr,
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
    numeric: bool,
) -> Option<bool> {
    let address = pointers::parse(addr, state, ctx)?;
    if !address.emit(state, ctx, out) {
        return Some(false);
    }
    let pos = ctx.allocate_local("#word_pos".into(), None);
    out.push(Instruction::StoreLocal(pos));
    let src = ctx.allocate_local("#word_src".into(), None);
    out.extend([address.source, Instruction::StoreLocal(src)]);
    read_word_at(src, pos, ctx, out, numeric);
    Some(true)
}

fn read_at(
    base: &Expr,
    index: Position<'_>,
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
    numeric: bool,
) -> Option<bool> {
    let id = ctx.next_label();
    let src = ctx.allocate_local(format!("__word_src_{id}"), None);
    let pos = ctx.allocate_local(format!("__word_pos_{id}"), None);
    if !lower_yul_expression(base, state, ctx, out) {
        return Some(false);
    }
    out.push(Instruction::StoreLocal(src));
    if !index.emit(state, ctx, out) {
        return Some(false);
    }
    out.push(Instruction::StoreLocal(pos));
    read_word_at(src, pos, ctx, out, numeric);
    Some(true)
}

fn read_word_at(
    src: usize,
    pos: usize,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
    numeric: bool,
) {
    padded_slice(src, pos, int(32), ctx, out);
    if numeric {
        out.extend([
            Instruction::Dup,
            Instruction::ReverseItems,
            Instruction::Convert {
                target: ConvertTarget::Integer,
            },
        ]);
    } else {
        out.push(Instruction::Convert {
            target: ConvertTarget::ByteArray,
        });
    }
}

/// Copy the visible prefix and zero-fill any bytes past the end.
fn padded_slice(
    src: usize,
    pos: usize,
    width: Instruction,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) {
    let copy = ctx.next_label();
    let done = ctx.next_label();
    out.extend([
        width.clone(),
        Instruction::NewBuffer,
        Instruction::LoadLocal(pos),
        Instruction::LoadLocal(src),
        Instruction::GetSize,
    ]);
    emit_u256_unsigned_compare(out, BinaryOperator::Lt);
    out.extend([
        Instruction::JumpIf { target: done },
        Instruction::Dup,
        int(0),
        Instruction::LoadLocal(src),
        Instruction::LoadLocal(pos),
        Instruction::LoadLocal(src),
        Instruction::GetSize,
        Instruction::LoadLocal(pos),
        Instruction::BinaryOp(BinaryOperator::Sub),
        Instruction::Dup,
        width.clone(),
        Instruction::BinaryOp(BinaryOperator::Gt),
        Instruction::JumpIf { target: copy },
        Instruction::Drop(ValueType::Any),
        width,
        Instruction::Label(copy),
        Instruction::MemCpy,
        Instruction::Label(done),
    ]);
}

/// Push a NeoVM buffer and its byte offset. Keep literal scratch-space
/// addresses separate from Solidity references on both sides of a copy.
pub(super) fn location(
    addr: &Expr,
    write: bool,
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> bool {
    if let Some((base, index)) = payload(addr, state, ctx) {
        let ok = if write {
            writable(base, state, ctx, out)
        } else {
            lower_yul_expression(base, state, ctx, out)
        };
        ok && index.emit(state, ctx, out)
    } else {
        out.push(Instruction::LoadLocal(state.ensure_memory(ctx)));
        lower_yul_expression(addr, state, ctx, out)
    }
}

pub(super) fn copy_calldata(
    args: &[Expr],
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> bool {
    let [dest, source, count] = args else {
        return false;
    };
    if super::arrays::number(count, 0) {
        // Even with an empty range, evaluate non-trivial arguments.
        for value in [source, dest] {
            if pointers::parse(value, state, ctx).is_none() && payload(value, state, ctx).is_none()
            {
                if !lower_yul_expression(value, state, ctx, out) {
                    return false;
                }
                out.push(Instruction::Drop(ValueType::Any));
            }
        }
        return true;
    }
    // Starting at the end of calldata reads zeros of exactly count
    // bytes. Base58 uses this to clear a prefix in a reused buffer.
    if super::arrays::args(source, "calldatasize").is_some_and(<[_]>::is_empty) {
        if !location(dest, true, state, ctx, out) || !lower_yul_expression(count, state, ctx, out) {
            return false;
        }
        let id = ctx.next_label();
        let len = ctx.allocate_local(format!("__zero_len_{id}"), None);
        out.extend([
            Instruction::Dup,
            Instruction::StoreLocal(len),
            Instruction::NewBuffer,
            int(0),
            Instruction::LoadLocal(len),
            Instruction::MemCpy,
        ]);
        return true;
    }
    let Some(address) = pointers::parse(source, state, ctx) else {
        return false;
    };
    let id = ctx.next_label();
    let src = ctx.allocate_local(format!("__calldata_src_{id}"), None);
    let pos = ctx.allocate_local(format!("__calldata_pos_{id}"), None);
    let len = ctx.allocate_local(format!("__calldata_len_{id}"), None);
    if !location(dest, true, state, ctx, out) {
        return false;
    }
    out.extend([address.source.clone(), Instruction::StoreLocal(src)]);
    if !address.emit(state, ctx, out) {
        return false;
    }
    out.push(Instruction::StoreLocal(pos));
    if !lower_yul_expression(count, state, ctx, out) {
        return false;
    }
    out.push(Instruction::StoreLocal(len));
    padded_slice(src, pos, Instruction::LoadLocal(len), ctx, out);
    out.extend([int(0), Instruction::LoadLocal(len), Instruction::MemCpy]);
    true
}

/// Recognize a single cursor assignment. Save the object itself so that
/// rebinding the Solidity variable later cannot redirect a pending write.
pub(super) fn bind_cursor(
    block: &YulBlock,
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> Option<bool> {
    let [Stmt::Assign(_, targets, expr)] = block.statements.as_slice() else {
        return None;
    };
    let [target] = targets.as_slice() else {
        return None;
    };
    let slot = ctx.resolve_local(variable(target)?)?;
    if !matches!(ctx.local_type(slot), Some(ValueType::Integer { .. })) {
        return None;
    }
    let (base, index) = payload(expr, state, ctx)?;
    let buffer = if let Some(&saved) = ctx.yul_buffer_pointers.get(&slot) {
        saved
    } else {
        ctx.allocate_local(format!("__yul_buffer_{slot}"), None)
    };
    let mut code = Vec::new();
    if !writable(base, state, ctx, &mut code) {
        return Some(false);
    }
    code.push(Instruction::StoreLocal(buffer));
    if !index.emit(state, ctx, &mut code) {
        return Some(false);
    }
    code.push(Instruction::StoreLocal(slot));
    ctx.yul_buffer_pointers.insert(slot, buffer);
    out.extend(code);
    Some(true)
}

/// In a pointer loop the whole word is available in a single buffer.
/// Read the selected byte directly instead of building a 256-bit integer.
fn word_byte(
    word: &Expr,
    offset: usize,
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> Option<bool> {
    if !state.linear {
        return None;
    }
    let [addr] = args(word, "mload")? else {
        return None;
    };
    if payload(addr, state, ctx).is_some()
        || variable(addr).is_some_and(|name| !state.yul_locals.contains_key(name))
    {
        return None;
    }
    out.push(Instruction::LoadLocal(state.ensure_memory(ctx)));
    if !lower_yul_expression(addr, state, ctx, out) {
        return Some(false);
    }
    if offset != 0 {
        out.extend([int(offset), Instruction::BinaryOp(BinaryOperator::Add)]);
    }
    out.push(Instruction::ArrayGet);
    Some(true)
}

fn low_byte(
    value: &Expr,
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> bool {
    if let Some(ok) = word_byte(value, 31, state, ctx, out) {
        return ok;
    }
    if let Some(ValueType::ByteArray {
        fixed_len: Some(width),
    }) = solidity_operand_type(value, state, ctx)
    {
        // bytesN is left aligned. Only bytes32 has a non-padding low byte.
        if width < 32 {
            out.push(int(0));
            return true;
        }
        if !lower_yul_expression(value, state, ctx, out) {
            return false;
        }
        out.extend([int(31), Instruction::ArrayGet]);
        return true;
    }
    if !lower_yul_expression(value, state, ctx, out) {
        return false;
    }
    out.extend([int(255), Instruction::BinaryOp(BinaryOperator::BitAnd)]);
    true
}

pub(super) fn store_byte(
    addr: &Expr,
    value: &Expr,
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> bool {
    // Evaluate arguments from right to left, then update only the
    // requested byte. Writing a padded word would overwrite its neighbors.
    if !low_byte(value, state, ctx, out) {
        return false;
    }
    let byte = ctx.allocate_local("__yul_byte".into(), None);
    out.push(Instruction::StoreLocal(byte));
    if let Some((slot, buffer)) = variable(addr)
        .filter(|name| !state.yul_locals.contains_key(*name))
        .and_then(|name| ctx.resolve_local(name))
        .and_then(|slot| Some((slot, *ctx.yul_buffer_pointers.get(&slot)?)))
    {
        out.extend([Instruction::LoadLocal(buffer), Instruction::LoadLocal(slot)]);
    } else if !location(addr, true, state, ctx, out) {
        return false;
    }
    out.extend([Instruction::LoadLocal(byte), Instruction::ArraySet]);
    true
}

/// BYTE uses a big-endian word and returns zero past the end. Solidity
/// bytesN values are already left aligned ByteStrings, integers are not.
pub(super) fn byte(
    args: &[Expr],
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> bool {
    let [index, word] = args else { return false };
    if arrays::number(index, 0) {
        if let Some(ok) = word_byte(word, 0, state, ctx, out) {
            return ok;
        }
    }
    let width = solidity_operand_type(word, state, ctx).and_then(|ty| match ty {
        ValueType::ByteArray { fixed_len } => fixed_len,
        _ => None,
    });
    if !lower_yul_expression(word, state, ctx, out) || !lower_yul_expression(index, state, ctx, out)
    {
        return false;
    }
    let zero = ctx.next_label();
    let end = ctx.next_label();
    out.extend([
        Instruction::Dup,
        int(0),
        Instruction::BinaryOp(BinaryOperator::Ge),
        Instruction::JumpIf { target: zero },
        Instruction::Dup,
        int(width.unwrap_or(32) as usize),
        Instruction::BinaryOp(BinaryOperator::Lt),
        Instruction::JumpIf { target: zero },
    ]);
    if width.is_some() {
        out.push(Instruction::ArrayGet);
    } else {
        out.extend([
            int(31),
            Instruction::Swap,
            Instruction::BinaryOp(BinaryOperator::Sub),
            int(8),
            Instruction::BinaryOp(BinaryOperator::Mul),
            Instruction::BinaryOp(BinaryOperator::Shr),
            int(255),
            Instruction::BinaryOp(BinaryOperator::BitAnd),
        ]);
    }
    out.extend([
        Instruction::Jump { target: end },
        Instruction::Label(zero),
        Instruction::Drop(ValueType::Any),
        Instruction::Drop(ValueType::Any),
        int(0),
        Instruction::Label(end),
    ]);
    true
}
