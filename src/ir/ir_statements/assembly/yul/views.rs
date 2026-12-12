//! Translate Solidity calldata offsets relative to their source bytes.
//! A NeoVM map stores the original bytes, base and optional array count.
//! Solidity structs and arrays normally use VM arrays, so ISTYPE can
//! distinguish a borrowed view even across calls and tuple assignments.
use super::*;
use solang_parser::pt::{YulExpression as Expr, YulStatement as Stmt};
use Instruction::{
    ArrayGet, ArraySet, BinaryOp, Dup, GetSize, Jump, JumpIf, Label, LoadLocal, StoreLocal,
};

const SOURCE: usize = 0;
const BASE: usize = 1;
const COUNT: usize = 2;

fn int(n: usize) -> Instruction {
    Instruction::PushLiteral(LiteralValue::int(n))
}

fn assignment(stmt: &Stmt) -> Option<(&Expr, &Expr)> {
    let Stmt::Assign(_, lhs, rhs) = stmt else {
        return None;
    };
    let [target] = lhs.as_slice() else {
        return None;
    };
    Some((target, rhs))
}

fn suffix<'a>(e: &'a Expr, name: &str) -> Option<&'a str> {
    let Expr::SuffixAccess(_, base, id) = e else {
        return None;
    };
    if id.name != name {
        return None;
    }
    arrays::variable(base)
}

// Match exactly one source.offset and additive byte displacements. Never
// treat a raw EVM absolute offset as an offset into a particular Neo value.
fn origin<'a>(expr: &'a Expr, offsets: &mut Vec<&'a Expr>) -> Option<&'a str> {
    if let Some(name) = suffix(expr, "offset") {
        return Some(name);
    }
    let [a, b] = arrays::args(expr, "add")? else {
        return None;
    };
    // Evaluate displacements in Yul's right-to-left order.
    if let Some(src) = origin(b, offsets) {
        offsets.push(a);
        return Some(src);
    }
    let mark = offsets.len();
    offsets.push(b);
    let src = origin(a, offsets);
    if src.is_none() {
        offsets.truncate(mark);
    }
    src
}

/// Match a struct pointer or a pair of array .offset/.length bindings
/// at any position in the block. Surrounding Yul locals remain visible.
pub(super) fn lower(
    stmts: &[Stmt],
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> Option<(bool, usize)> {
    let (a, x) = assignment(stmts.first()?)?;
    let (name, pointer, length, length_first) = if let Some(name) = arrays::variable(a) {
        (name, x, None, false)
    } else {
        let (b, y) = assignment(stmts.get(1)?)?;
        let reversed = suffix(a, "length").is_some();
        let (dst, ptr, len, n) = if reversed { (b, y, a, x) } else { (a, x, b, y) };
        let name = suffix(dst, "offset")?;
        if suffix(len, "length")? != name {
            return None;
        }
        (name, ptr, Some(n), reversed)
    };
    let consumed = if length.is_some() { 2 } else { 1 };
    if state.yul_locals.contains_key(name) {
        return None;
    }
    let mut offsets = Vec::new();
    let src = origin(pointer, &mut offsets)?;
    if !buffers::memory_bytes(src, state, ctx) || ctx.storage_alias(name).is_some() {
        return None;
    }
    let load = if let Some(&p) = ctx.param_index_map.get(src) {
        Instruction::LoadParameter(p)
    } else {
        LoadLocal(ctx.resolve_local(src)?)
    };
    let slot = ctx.resolve_local(name)?;
    let ty = ctx.local_type(slot)?.clone();
    let bytes = matches!(
        ty,
        ValueType::ByteArray { fixed_len: None } | ValueType::String
    );
    if length.is_none() && !matches!(ty, ValueType::Struct { .. }) {
        return None;
    }
    if length.is_some() && !bytes && !matches!(ty, ValueType::Array(_)) {
        return None;
    }
    if !bytes
        && abi_static_slot_count(&ty).is_none()
        && !abi_dynamic_decode_value_type_is_supported(&ty)
    {
        return None;
    }
    let count = if let Some(n) = length {
        let slot = ctx.allocate_local("#calldata_count".into(), None);
        if length_first {
            if !lower_yul_expression(n, state, ctx, out) {
                return Some((false, consumed));
            }
            out.push(StoreLocal(slot));
        }
        Some(slot)
    } else {
        None
    };
    let pos = ctx.allocate_local("#calldata_base".into(), None);
    out.push(int(0));
    for n in offsets {
        if !lower_yul_expression(n, state, ctx, out) {
            return Some((false, consumed));
        }
        out.push(BinaryOp(BinaryOperator::Add));
    }
    out.push(StoreLocal(pos));
    if !length_first {
        if let (Some(n), Some(slot)) = (length, count) {
            if !lower_yul_expression(n, state, ctx, out) {
                return Some((false, consumed));
            }
            out.push(StoreLocal(slot));
        }
    }
    if bytes {
        let Some(count) = count else {
            return Some((false, consumed));
        };
        out.extend([
            load,
            LoadLocal(pos),
            LoadLocal(count),
            Instruction::Substr,
            Instruction::Convert {
                target: ConvertTarget::ByteArray,
            },
            StoreLocal(slot),
        ]);
        return Some((true, consumed));
    }
    descriptor(load, pos, out);
    if let Some(slot) = count {
        out.extend([Dup, int(COUNT), LoadLocal(slot), ArraySet]);
    }
    out.push(StoreLocal(slot));
    let Some(plan) = ctx.forwarding.as_mut() else {
        return Some((false, consumed));
    };
    if let ValueType::Array(elem) = &ty {
        if matches!(elem.as_ref(), ValueType::Struct { .. }) && !plan.calldata_views.contains(elem)
        {
            plan.calldata_views.push((**elem).clone());
        }
    }
    if !plan.calldata_views.contains(&ty) {
        plan.calldata_views.push(ty);
    }
    Some((true, consumed))
}

fn descriptor(src: Instruction, pos: usize, out: &mut Vec<Instruction>) {
    out.extend([
        Instruction::NewMap,
        Dup,
        int(SOURCE),
        src,
        ArraySet,
        Dup,
        int(BASE),
        LoadLocal(pos),
        ArraySet,
    ]);
}

fn active(ty: &ValueType, ctx: &LoweringContext) -> bool {
    ctx.forwarding
        .as_ref()
        .is_some_and(|p| p.ready && p.calldata_views.contains(ty))
}

fn view_array(expr: &Expression, ctx: &LoweringContext) -> Option<Box<ValueType>> {
    let plan = ctx.forwarding.as_ref()?;
    if !plan.ready || plan.calldata_views.is_empty() {
        return None;
    }
    let ty = infer_type_from_expression(expr, ctx)?;
    if !active(&ty, ctx) {
        return None;
    }
    let ValueType::Array(elem) = ty else {
        return None;
    };
    Some(elem)
}

fn map() -> Instruction {
    Instruction::IsType {
        target: ConvertTarget::Map,
    }
}

pub(crate) fn calldata_size(
    expr: &Expression,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) {
    if view_array(expr, ctx).is_none() {
        out.push(GetSize);
        return;
    }
    let normal = ctx.next_label();
    let end = ctx.next_label();
    out.extend([
        Dup,
        map(),
        JumpIf { target: normal },
        int(COUNT),
        ArrayGet,
        Jump { target: end },
        Label(normal),
        GetSize,
        Label(end),
    ]);
}

fn unpack(view: usize, ctx: &mut LoweringContext, out: &mut Vec<Instruction>) -> (usize, usize) {
    let src = ctx.allocate_local("#calldata_buffer".into(), None);
    let base = ctx.allocate_local("#calldata_start".into(), None);
    out.extend([
        LoadLocal(view),
        int(SOURCE),
        ArrayGet,
        StoreLocal(src),
        LoadLocal(view),
        int(BASE),
        ArrayGet,
        StoreLocal(base),
    ]);
    (src, base)
}

// The offset of a dynamic member is relative to the start of its owning
// tuple or to the first head word after the array length.
fn decode(
    ty: &ValueType,
    src: usize,
    base: usize,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) {
    let pos = ctx.allocate_local("#calldata_member".into(), None);
    out.extend([
        LoadLocal(base),
        BinaryOp(BinaryOperator::Add),
        StoreLocal(pos),
    ]);
    if abi_static_slot_count(ty).is_some() {
        emit_abi_decode_static_slot_at_runtime_offset(src, pos, ty, ctx, out);
    } else {
        emit_abi_decode_u256_at_runtime(src, pos, ctx, out);
        out.extend([
            LoadLocal(base),
            BinaryOp(BinaryOperator::Add),
            StoreLocal(pos),
        ]);
        emit_abi_decode_dynamic_tail_runtime(src, pos, ty, 0, ctx, out);
    }
}

fn element(
    ty: &ValueType,
    src: usize,
    base: usize,
    idx: usize,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) {
    let stride = 32 * abi_static_slot_count(ty).unwrap_or(1);
    out.extend([LoadLocal(idx), int(stride), BinaryOp(BinaryOperator::Mul)]);
    decode(ty, src, base, ctx, out);
}

pub(crate) fn calldata_index(
    expr: &Expression,
    arr: usize,
    idx: usize,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) {
    let Some(ty) = view_array(expr, ctx) else {
        out.extend([LoadLocal(arr), LoadLocal(idx), ArrayGet]);
        return;
    };
    let normal = ctx.next_label();
    let end = ctx.next_label();
    out.extend([LoadLocal(arr), map(), JumpIf { target: normal }]);
    let (src, base) = unpack(arr, ctx, out);
    if let ValueType::Struct { fields, .. } = ty.as_ref() {
        // Indexing a calldata struct checks its head. A dynamic field may
        // still be unavailable, so decode the field only when requested.
        let pos = ctx.allocate_local("#calldata_record".into(), None);
        let head = fields
            .iter()
            .map(|f| abi_static_slot_count(&f.ty).unwrap_or(1))
            .sum::<usize>()
            * 32;
        let stride = abi_static_slot_count(&ty).unwrap_or(1) * 32;
        out.extend([
            LoadLocal(base),
            LoadLocal(idx),
            int(stride),
            BinaryOp(BinaryOperator::Mul),
            BinaryOp(BinaryOperator::Add),
            StoreLocal(pos),
        ]);
        if abi_value_type_is_dynamic(&ty) {
            emit_abi_decode_u256_at_runtime(src, pos, ctx, out);
            out.extend([
                LoadLocal(base),
                BinaryOp(BinaryOperator::Add),
                StoreLocal(pos),
            ]);
        }
        let valid = ctx.next_label();
        out.extend([
            LoadLocal(pos),
            int(head),
            BinaryOp(BinaryOperator::Add),
            LoadLocal(src),
            GetSize,
            BinaryOp(BinaryOperator::Gt),
            JumpIf { target: valid },
        ]);
        emit_panic(0x41, out);
        out.push(Label(valid));
        descriptor(LoadLocal(src), pos, out);
    } else {
        element(&ty, src, base, idx, ctx, out);
    }
    out.extend([
        Jump { target: end },
        Label(normal),
        LoadLocal(arr),
        LoadLocal(idx),
        ArrayGet,
        Label(end),
    ]);
}

pub(crate) fn calldata_field(
    ty: &ValueType,
    index: usize,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) {
    let ValueType::Struct { fields, .. } = ty else {
        return;
    };
    if !active(ty, ctx) {
        out.extend([int(index), ArrayGet]);
        return;
    }
    let normal = ctx.next_label();
    let end = ctx.next_label();
    let view = ctx.allocate_local("#calldata_struct".into(), None);
    out.extend([Dup, map(), JumpIf { target: normal }, StoreLocal(view)]);
    let (src, base) = unpack(view, ctx, out);
    let head = fields[..index]
        .iter()
        .map(|f| abi_static_slot_count(&f.ty).unwrap_or(1))
        .sum::<usize>();
    out.push(int(32 * head));
    decode(&fields[index].ty, src, base, ctx, out);
    out.extend([
        Jump { target: end },
        Label(normal),
        int(index),
        ArrayGet,
        Label(end),
    ]);
}

/// Copy an aggregate into its ordinary NeoVM array representation for
/// Solidity memory copies, ABI encoding and external returns. Borrowed
/// internal arguments and returns can keep their descriptors.
pub(crate) fn materialize_calldata(
    ty: &ValueType,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) {
    if !active(ty, ctx) {
        return;
    }
    let end = ctx.next_label();
    let view = ctx.allocate_local("#calldata_view".into(), None);
    out.extend([Dup, map(), JumpIf { target: end }, StoreLocal(view)]);
    let (src, base) = unpack(view, ctx, out);
    if let ValueType::Array(elem) = ty {
        let arr = ctx.allocate_local("#calldata_copy".into(), None);
        let idx = ctx.allocate_local("#calldata_index".into(), None);
        let start = ctx.next_label();
        let done = ctx.next_label();
        out.extend([
            LoadLocal(view),
            int(COUNT),
            ArrayGet,
            Instruction::NewArray {
                element_type: (**elem).clone(),
            },
            StoreLocal(arr),
            int(0),
            StoreLocal(idx),
            Label(start),
            LoadLocal(idx),
            LoadLocal(arr),
            GetSize,
            BinaryOp(BinaryOperator::Lt),
            JumpIf { target: done },
            LoadLocal(arr),
            LoadLocal(idx),
        ]);
        element(elem, src, base, idx, ctx, out);
        out.extend([
            ArraySet,
            LoadLocal(idx),
            int(1),
            BinaryOp(BinaryOperator::Add),
            StoreLocal(idx),
            Jump { target: start },
            Label(done),
            LoadLocal(arr),
        ]);
    } else if abi_static_slot_count(ty).is_some() {
        emit_abi_decode_static_slot_at_runtime_offset(src, base, ty, ctx, out);
    } else {
        emit_abi_decode_dynamic_tail_runtime(src, base, ty, 0, ctx, out);
    }
    out.push(Label(end));
}
