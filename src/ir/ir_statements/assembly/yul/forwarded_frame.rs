//! Recursive decoding of a selector-prefixed ABI frame for the Yul
//! forwarding path.
//!
//! `forwarded::dispatch` used to walk the frame as a flat run of head words
//! and expand exactly one level of inline static tuple fields. That cannot
//! express the layouts solc actually emits for a nested tuple, a tuple with a
//! dynamic member, or any array, so `forwarded::supported` rejected those
//! selectors and the call failed closed at runtime.
//!
//! This module walks the frame recursively instead. The encoding rule it
//! implements, measured against solc 0.8.30:
//!
//! * A **region** is a run of members whose head starts at some position
//!   `base`. Every offset word inside a region is relative to that region's
//!   own start — the argument area (position 4) at the top level, the
//!   struct's own head for a dynamic struct, and the element head area
//!   (one word past the length word) for a dynamic array. An array is a
//!   length word followed by a tuple of its elements, which is why its
//!   element offsets do NOT count the length word.
//! * A **static** member occupies its own flattened run of words inline, at
//!   any nesting depth. A struct is static iff every field is.
//! * A **dynamic** member occupies one offset word in the head, and its tail
//!   follows the head in declaration order.
//!
//! Offsets must address the next unconsumed tail position exactly, and the
//! frame must end exactly where the last tail ends. That is stricter than
//! solc's decoder, which accepts any in-bounds layout, but it is what keeps
//! the walk linear and overlap-free; a non-canonical frame fails closed.
//!
//! Decoding is two-phase. Validation reads nothing onto the evaluation stack
//! that outlives a branch, so a rejected frame leaves the caller's stack
//! balanced. Materialisation then runs branch-free over the regions the
//! validation pass already proved well formed.

use super::*;
use Instruction::{
    BinaryOp, Convert, Dup, GetSize, Jump, JumpIf, Label, LoadLocal, Pack, PushLiteral, StoreLocal,
    Substr,
};

/// NeoVM caps the evaluation stack at 2048 items and a decoded array is built
/// from stack items, so refuse a length that could not be packed back.
const MAX_DECODED_ARRAY_ITEMS: usize = 1024;

fn int(n: usize) -> Instruction {
    PushLiteral(LiteralValue::int(n))
}

// ---------------------------------------------------------------------------
// Type resolution
// ---------------------------------------------------------------------------

/// Resolve a declared Solidity parameter to the IR type this decoder walks.
///
/// Deliberately wider than `saved_payload::forwarded_type`, which feeds the
/// ENCODE side and must stay narrow: admitting arrays there would change which
/// `abi.encodeCall` payloads take the tuple encoder. Only the forwarding
/// decoder consumes this resolver.
pub(super) fn frame_type(input: &str) -> Option<ValueType> {
    let input = input.trim();
    // A `T[]` is a dynamic array of whatever `T` resolves to, including
    // another array or a tuple. A fixed-size `T[N]` does not end in `[]`, so
    // it falls through to the scalar branches and is rejected there.
    if let Some(element) = input.strip_suffix("[]") {
        return Some(ValueType::Array(Box::new(frame_type(element.trim())?)));
    }
    match input {
        "address" => Some(ValueType::Address),
        "bytes" => Some(ValueType::ByteArray { fixed_len: None }),
        "string" => Some(ValueType::String),
        "bool" => Some(ValueType::Boolean),
        // A tuple maps to a struct of its components, recursively. solc's
        // tuple rule makes a tuple dynamic iff any component is, which
        // `abi_value_type_is_dynamic` already evaluates on the result.
        _ if input.starts_with('(') && input.ends_with(')') => {
            let tuple = &input[1..input.len() - 1];
            if tuple.trim().is_empty() {
                return None;
            }
            let fields = split_tuple_components(tuple)
                .into_iter()
                .enumerate()
                .map(|(i, component)| {
                    Some(crate::ir::StructField {
                        name: i.to_string(),
                        ty: frame_type(component)?,
                        key: [0; 32],
                    })
                })
                .collect::<Option<Vec<_>>>()?;
            Some(ValueType::Struct {
                name: input.into(),
                fields,
            })
        }
        _ if input.starts_with("bytes") => {
            let n = input.strip_prefix("bytes")?.parse::<u16>().ok()?;
            (1..=32)
                .contains(&n)
                .then_some(ValueType::ByteArray { fixed_len: Some(n) })
        }
        _ => {
            let signed = input.starts_with("int");
            let bits = input
                .strip_prefix(if signed { "int" } else { "uint" })?
                .parse::<u16>()
                .ok()?;
            (bits > 0 && bits <= 256 && bits % 8 == 0)
                .then_some(ValueType::Integer { signed, bits })
        }
    }
}

/// Split a tuple body on top-level commas only, so a nested tuple or an
/// array-of-tuple component stays intact.
fn split_tuple_components(tuple: &str) -> Vec<&str> {
    let mut components = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (index, byte) in tuple.bytes().enumerate() {
        match byte {
            b'(' | b'[' => depth += 1,
            b')' | b']' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => {
                components.push(&tuple[start..index]);
                start = index + 1;
            }
            _ => {}
        }
    }
    components.push(&tuple[start..]);
    components.into_iter().map(str::trim).collect()
}

/// Whether this decoder can decode `ty` from a frame.
pub(super) fn decodable(ty: &ValueType) -> bool {
    match ty {
        ValueType::Integer { .. }
        | ValueType::Boolean
        | ValueType::Address
        | ValueType::ByteArray { .. }
        | ValueType::String => true,
        ValueType::Array(element) => decodable(element),
        ValueType::Struct { fields, .. } => {
            !fields.is_empty() && fields.iter().all(|field| decodable(&field.ty))
        }
        // `forwarded_type` never produces these, but a mapping or an `Any`
        // has no ABI shape to walk.
        _ => false,
    }
}

/// Words a value occupies in its enclosing region's head: one offset word
/// when dynamic, its own flattened run of inline words when static.
fn head_words(ty: &ValueType) -> usize {
    abi_static_slot_count(ty).unwrap_or(1)
}

// ---------------------------------------------------------------------------
// Shared reads
// ---------------------------------------------------------------------------

/// Push `base + bytes`, folding a zero offset away.
fn emit_at(base: &Instruction, bytes: usize, out: &mut Vec<Instruction>) {
    out.push(base.clone());
    if bytes != 0 {
        out.extend([int(bytes), Instruction::BinaryOp(BinaryOperator::Add)]);
    }
}

/// Read the big-endian ABI word at `pos` as an offset or length, rejecting
/// values that do not fit a NeoVM item. Mirrors
/// `yul::forwarded_dynamic::read_index`.
///
/// The only branch inside fires before any value is produced, so the stack is
/// balanced whichever way it goes.
fn read_index(data: &Instruction, pos: &Instruction, failed: usize, out: &mut Vec<Instruction>) {
    out.extend([
        data.clone(),
        pos.clone(),
        int(28),
        Substr,
        Convert {
            target: ConvertTarget::ByteArray,
        },
        PushLiteral(LiteralValue::ByteArray(vec![0; 28])),
        BinaryOp(BinaryOperator::Eq),
        JumpIf { target: failed },
        data.clone(),
        pos.clone(),
        int(28),
        BinaryOp(BinaryOperator::Add),
        int(4),
        Substr,
        Convert {
            target: ConvertTarget::Buffer,
        },
        Dup,
        Instruction::ReverseItems,
        Convert {
            target: ConvertTarget::Integer,
        },
    ]);
}

/// Materialise `base + bytes` into a fresh local so later reads can address
/// it with a single instruction.
fn store_pos(
    base: &Instruction,
    bytes: usize,
    name: String,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> usize {
    let local = ctx.allocate_local(name, None);
    emit_at(base, bytes, out);
    out.push(StoreLocal(local));
    local
}

// ---------------------------------------------------------------------------
// Phase 1 — validation
// ---------------------------------------------------------------------------

/// Reject one malformed static ABI word, mirroring the checks the flat
/// forwarding decoder already applied to top-level words.
fn validate_word(
    data: &Instruction,
    base: &Instruction,
    words: usize,
    ty: &ValueType,
    failed: usize,
    out: &mut Vec<Instruction>,
) {
    let start = words * 32;
    let (pos, pad) = match *ty {
        ValueType::Address => (start, 12),
        ValueType::Integer { signed: true, bits } if bits < 256 => {
            // A signed ABI word has a prefix of all zeroes or all ones
            // matching the first significant byte's sign bit.
            let pad = 32 - bits as usize / 8;
            out.push(data.clone());
            emit_at(base, start, out);
            out.extend([
                int(pad),
                Substr,
                Convert {
                    target: ConvertTarget::ByteArray,
                },
                Convert {
                    target: ConvertTarget::Integer,
                },
                int(0),
            ]);
            out.push(data.clone());
            emit_at(base, start + pad, out);
            out.extend([
                Instruction::ArrayGet,
                int(7),
                BinaryOp(BinaryOperator::Shr),
                BinaryOp(BinaryOperator::Sub),
                BinaryOp(BinaryOperator::Eq),
                JumpIf { target: failed },
            ]);
            return;
        }
        ValueType::Boolean => {
            out.push(data.clone());
            emit_at(base, start + 31, out);
            out.extend([
                Instruction::ArrayGet,
                int(2),
                BinaryOp(BinaryOperator::Lt),
                JumpIf { target: failed },
            ]);
            (start, 31)
        }
        ValueType::ByteArray { fixed_len: Some(n) } => (start + n as usize, 32 - n as usize),
        ValueType::Integer {
            signed: false,
            bits,
        } => (start, 32 - bits as usize / 8),
        _ => return,
    };
    if pad > 0 {
        out.push(data.clone());
        emit_at(base, pos, out);
        out.extend([
            int(pad),
            Substr,
            Convert {
                target: ConvertTarget::Integer,
            },
            Instruction::LogicalNot,
            JumpIf { target: failed },
        ]);
    }
}

/// Validate a static value whose words start at `base + words * 32`. A
/// static struct expands to its fields in place, recursively.
fn validate_static(
    data: &Instruction,
    ty: &ValueType,
    base: &Instruction,
    words: usize,
    failed: usize,
    out: &mut Vec<Instruction>,
) {
    match ty {
        ValueType::Struct { fields, .. } => {
            let mut inner = words;
            for field in fields {
                validate_static(data, &field.ty, base, inner, failed, out);
                inner += head_words(&field.ty);
            }
        }
        scalar => validate_word(data, base, words, scalar, failed, out),
    }
}

/// Check one `length || bytes || zero padding` segment at `cursor` and
/// advance `cursor` past it, pushing nothing.
fn validate_bytes_tail(
    data: &Instruction,
    cursor: usize,
    failed: usize,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) {
    let id = ctx.next_label();
    let size = ctx.allocate_local(format!("#vlength_{id}"), None);
    let padded = ctx.allocate_local(format!("#vpadded_{id}"), None);
    out.extend([
        LoadLocal(cursor),
        int(32),
        BinaryOp(BinaryOperator::Add),
        data.clone(),
        GetSize,
        BinaryOp(BinaryOperator::Le),
        JumpIf { target: failed },
    ]);
    read_index(data, &LoadLocal(cursor), failed, out);
    out.extend([
        StoreLocal(size),
        LoadLocal(size),
        int(0),
        BinaryOp(BinaryOperator::Ge),
        JumpIf { target: failed },
        LoadLocal(size),
        data.clone(),
        GetSize,
        BinaryOp(BinaryOperator::Le),
        JumpIf { target: failed },
        LoadLocal(cursor),
        int(32),
        BinaryOp(BinaryOperator::Add),
        StoreLocal(cursor),
        LoadLocal(size),
        int(31),
        BinaryOp(BinaryOperator::Add),
        int(32),
        BinaryOp(BinaryOperator::Div),
        int(32),
        BinaryOp(BinaryOperator::Mul),
        StoreLocal(padded),
        LoadLocal(cursor),
        LoadLocal(padded),
        BinaryOp(BinaryOperator::Add),
        data.clone(),
        GetSize,
        BinaryOp(BinaryOperator::Le),
        JumpIf { target: failed },
        // The padding bytes must be zero.
        data.clone(),
        LoadLocal(cursor),
        LoadLocal(size),
        BinaryOp(BinaryOperator::Add),
        LoadLocal(padded),
        LoadLocal(size),
        BinaryOp(BinaryOperator::Sub),
        Substr,
        Convert {
            target: ConvertTarget::Integer,
        },
        Instruction::LogicalNot,
        JumpIf { target: failed },
        LoadLocal(cursor),
        LoadLocal(padded),
        BinaryOp(BinaryOperator::Add),
        StoreLocal(cursor),
    ]);
}

/// Validate the tail of a dynamic value whose region starts at `cursor`.
///
/// The caller has already proved `cursor` is the canonical position for this
/// region, so offsets inside it are relative to `cursor` itself.
fn validate_dynamic_tail(
    data: &Instruction,
    ty: &ValueType,
    cursor: usize,
    failed: usize,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) {
    let id = ctx.next_label();
    let region = ctx.allocate_local(format!("#region_{id}"), None);
    out.extend([LoadLocal(cursor), StoreLocal(region)]);
    let base = LoadLocal(region);
    match ty {
        ValueType::ByteArray { fixed_len: None } | ValueType::String => {
            validate_bytes_tail(data, cursor, failed, ctx, out)
        }
        ValueType::Struct { fields, .. } => {
            let members: Vec<ValueType> = fields.iter().map(|field| field.ty.clone()).collect();
            validate_region(data, &members, &base, cursor, failed, ctx, out)
        }
        ValueType::Array(element) => validate_array(data, element, &base, cursor, failed, ctx, out),
        // `decodable` admits no other dynamic shape.
        _ => {}
    }
}

/// Validate a region whose head starts at `base`. Every offset inside it is
/// relative to `base`, and its tails follow the head in declaration order.
/// `cursor` is set past the head and advanced past every tail this region
/// owns, so the caller can keep walking from the region end.
fn validate_region(
    data: &Instruction,
    types: &[ValueType],
    base: &Instruction,
    cursor: usize,
    failed: usize,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) {
    let head: usize = types.iter().map(head_words).sum();
    emit_at(base, head * 32, out);
    out.push(StoreLocal(cursor));

    let mut words = 0usize;
    for ty in types {
        if abi_value_type_is_dynamic(ty) {
            let id = ctx.next_label();
            let pos = store_pos(base, words * 32, format!("#offset_pos_{id}"), ctx, out);
            read_index(data, &LoadLocal(pos), failed, out);
            let value = ctx.allocate_local(format!("#offset_{id}"), None);
            out.extend([
                StoreLocal(value),
                LoadLocal(value),
                LoadLocal(cursor),
                base.clone(),
                BinaryOp(BinaryOperator::Sub),
                BinaryOp(BinaryOperator::Eq),
                JumpIf { target: failed },
            ]);
            validate_dynamic_tail(data, ty, cursor, failed, ctx, out);
        } else {
            validate_static(data, ty, base, words, failed, out);
        }
        words += head_words(ty);
    }
}

/// Validate a dynamic array region starting at `base`, which holds the
/// length word.
///
/// An array is encoded as a length word followed by a tuple of its elements,
/// so an element's offset is measured from the element head area — one word
/// past `base` — not from the length word. Measured against solc 0.8.30:
/// `bytes[]` of two payloads encodes `length || 64 || 128 || ...`, where the
/// first payload sits at `base + 32 + 64`. A struct region differs: its
/// member offsets are relative to the struct's own head.
fn validate_array(
    data: &Instruction,
    element: &ValueType,
    base: &Instruction,
    cursor: usize,
    failed: usize,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) {
    let id = ctx.next_label();
    let count = ctx.allocate_local(format!("#count_{id}"), None);
    let index = ctx.allocate_local(format!("#index_{id}"), None);
    let pos = ctx.allocate_local(format!("#element_pos_{id}"), None);

    out.extend([
        base.clone(),
        int(32),
        BinaryOp(BinaryOperator::Add),
        data.clone(),
        GetSize,
        BinaryOp(BinaryOperator::Le),
        JumpIf { target: failed },
    ]);
    read_index(data, base, failed, out);
    out.extend([
        StoreLocal(count),
        LoadLocal(count),
        int(0),
        BinaryOp(BinaryOperator::Ge),
        JumpIf { target: failed },
        LoadLocal(count),
        int(MAX_DECODED_ARRAY_ITEMS),
        BinaryOp(BinaryOperator::Le),
        JumpIf { target: failed },
    ]);

    let element_head = head_words(element);
    // The element head area follows the length word; `cursor` leaves it and
    // then walks whatever tails the elements own.
    out.extend([
        base.clone(),
        int(32),
        BinaryOp(BinaryOperator::Add),
        LoadLocal(count),
        int(element_head * 32),
        BinaryOp(BinaryOperator::Mul),
        BinaryOp(BinaryOperator::Add),
        StoreLocal(cursor),
        LoadLocal(cursor),
        data.clone(),
        GetSize,
        BinaryOp(BinaryOperator::Le),
        JumpIf { target: failed },
        int(0),
        StoreLocal(index),
    ]);

    let walk = ctx.next_label();
    let walked = ctx.next_label();
    out.extend([
        Label(walk),
        LoadLocal(index),
        LoadLocal(count),
        BinaryOp(BinaryOperator::Lt),
        // `JumpIf` branches when the condition is FALSE — the loop ends.
        JumpIf { target: walked },
        base.clone(),
        int(32),
        BinaryOp(BinaryOperator::Add),
        LoadLocal(index),
        int(element_head * 32),
        BinaryOp(BinaryOperator::Mul),
        BinaryOp(BinaryOperator::Add),
        StoreLocal(pos),
    ]);

    if abi_value_type_is_dynamic(element) {
        let value = ctx.allocate_local(format!("#element_offset_{id}"), None);
        read_index(data, &LoadLocal(pos), failed, out);
        out.extend([
            StoreLocal(value),
            LoadLocal(value),
            LoadLocal(cursor),
            base.clone(),
            int(32),
            // `base + 32` is the element head area, then subtract it from the
            // cursor. Dropping this `Add` would both compare against the
            // wrong anchor and leave `cursor` stranded on the stack.
            BinaryOp(BinaryOperator::Add),
            BinaryOp(BinaryOperator::Sub),
            BinaryOp(BinaryOperator::Eq),
            JumpIf { target: failed },
        ]);
        validate_dynamic_tail(data, element, cursor, failed, ctx, out);
    } else {
        // A static element is a flat run of words inline, so its padding and
        // sign checks address `pos` directly.
        validate_static(data, element, &LoadLocal(pos), 0, failed, out);
    }

    out.extend([
        LoadLocal(index),
        int(1),
        BinaryOp(BinaryOperator::Add),
        StoreLocal(index),
        Jump { target: walk },
        Label(walked),
    ]);
}

// ---------------------------------------------------------------------------
// Phase 2 — materialisation
// ---------------------------------------------------------------------------

/// Push one decoded static ABI word. `pos` addresses the word's first byte
/// inside the frame. Mirrors the reads the flat forwarding decoder emitted,
/// including the address byte order the probe already pins.
fn emit_word(data: &Instruction, pos: &Instruction, ty: &ValueType, out: &mut Vec<Instruction>) {
    out.extend([data.clone(), pos.clone()]);
    match *ty {
        ValueType::ByteArray { fixed_len: Some(n) } => {
            out.extend([
                int(n as usize),
                Substr,
                Convert {
                    target: ConvertTarget::ByteArray,
                },
            ]);
        }
        ValueType::Boolean => {
            // The canonical encoding keeps the value in the last byte.
            out.extend([
                int(31),
                BinaryOp(BinaryOperator::Add),
                Instruction::ArrayGet,
                Convert {
                    target: ConvertTarget::Boolean,
                },
            ]);
        }
        _ => {
            let padding = if *ty == ValueType::Address { 12 } else { 0 };
            out.extend([
                int(padding),
                BinaryOp(BinaryOperator::Add),
                int(32 - padding),
                Substr,
                Convert {
                    target: ConvertTarget::Buffer,
                },
                Dup,
                Instruction::ReverseItems,
                Convert {
                    target: match ty {
                        ValueType::Address => ConvertTarget::ByteArray,
                        _ => ConvertTarget::Integer,
                    },
                },
            ]);
        }
    }
}

/// Push the absolute start of a dynamic value's region: `anchor` plus the
/// offset word stored at `pos`.
fn emit_region_base(
    data: &Instruction,
    pos: &Instruction,
    anchor: &Instruction,
    name: String,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> usize {
    let region = ctx.allocate_local(name, None);
    out.extend([
        data.clone(),
        pos.clone(),
        int(32),
        Substr,
        Convert {
            target: ConvertTarget::Buffer,
        },
        Dup,
        Instruction::ReverseItems,
        Convert {
            target: ConvertTarget::Integer,
        },
        anchor.clone(),
        BinaryOp(BinaryOperator::Add),
        StoreLocal(region),
    ]);
    region
}

/// Push the big-endian length word at `region`.
fn emit_length(
    data: &Instruction,
    region: usize,
    name: String,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> usize {
    let size = ctx.allocate_local(name, None);
    out.extend([
        data.clone(),
        LoadLocal(region),
        int(32),
        Substr,
        Convert {
            target: ConvertTarget::Buffer,
        },
        Dup,
        Instruction::ReverseItems,
        Convert {
            target: ConvertTarget::Integer,
        },
        StoreLocal(size),
    ]);
    size
}

/// Push the Neo value for `ty` encoded with its head at `pos`, whose inner
/// offsets are relative to `anchor`.
///
/// Emits **no** failure branch: validation already proved the whole region
/// well formed, and abandoning a pushed value would unbalance the caller's
/// stack.
fn materialize(
    data: &Instruction,
    ty: &ValueType,
    pos: &Instruction,
    anchor: &Instruction,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) {
    let id = ctx.next_label();
    match ty {
        ValueType::Struct { fields, .. } if !abi_value_type_is_dynamic(ty) => {
            // A static struct is a flat run of inline words. `PACK` builds
            // index 0 from the TOP of the stack, so fields must be pushed
            // last-to-first to land in declaration order.
            let mut offsets = Vec::with_capacity(fields.len());
            let mut inner = 0usize;
            for field in fields {
                offsets.push(inner);
                inner += head_words(&field.ty);
            }
            for (field, offset) in fields.iter().zip(offsets).rev() {
                let field_pos = store_pos(pos, offset * 32, format!("#field_{id}"), ctx, out);
                materialize(data, &field.ty, &LoadLocal(field_pos), anchor, ctx, out);
            }
            out.extend([int(fields.len()), Pack]);
        }
        ValueType::ByteArray { fixed_len: None } | ValueType::String => {
            let region = emit_region_base(data, pos, anchor, format!("#mregion_{id}"), ctx, out);
            let size = emit_length(data, region, format!("#mlength_{id}"), ctx, out);
            out.extend([
                data.clone(),
                LoadLocal(region),
                int(32),
                BinaryOp(BinaryOperator::Add),
                LoadLocal(size),
                Substr,
                Convert {
                    target: ConvertTarget::ByteArray,
                },
            ]);
        }
        ValueType::Struct { fields, .. } => {
            let region = emit_region_base(data, pos, anchor, format!("#mregion_{id}"), ctx, out);
            let region_base = LoadLocal(region);
            let mut offsets = Vec::with_capacity(fields.len());
            let mut inner = 0usize;
            for field in fields {
                offsets.push(inner);
                inner += head_words(&field.ty);
            }
            for (field, offset) in fields.iter().zip(offsets).rev() {
                let field_pos =
                    store_pos(&region_base, offset * 32, format!("#field_{id}"), ctx, out);
                materialize(
                    data,
                    &field.ty,
                    &LoadLocal(field_pos),
                    &region_base,
                    ctx,
                    out,
                );
            }
            out.extend([int(fields.len()), Pack]);
        }
        ValueType::Array(element) => {
            let region = emit_region_base(data, pos, anchor, format!("#mregion_{id}"), ctx, out);
            let count = emit_length(data, region, format!("#mcount_{id}"), ctx, out);
            let array = ctx.allocate_local(
                format!("#marray_{id}"),
                Some(ValueType::Array(Box::new(element.as_ref().clone()))),
            );
            let index = ctx.allocate_local(format!("#mindex_{id}"), None);
            let element_pos = ctx.allocate_local(format!("#melement_{id}"), None);
            let element_head = head_words(element);
            // An element's offsets are relative to the element head area,
            // which follows the length word.
            let element_anchor = ctx.allocate_local(format!("#manchor_{id}"), None);
            out.extend([
                LoadLocal(region),
                int(32),
                BinaryOp(BinaryOperator::Add),
                StoreLocal(element_anchor),
            ]);
            // Allocate the result up front and fill it in place, the way
            // `abi_decode_dynamic` already builds a decoded array. Pushing
            // every element and `PACK`ing at the end would grow the
            // evaluation stack once per iteration, and the manifest
            // permission dataflow joins abstract states by stack depth, so it
            // would never converge on such a loop.
            out.extend([
                LoadLocal(count),
                Instruction::NewArray {
                    element_type: element.as_ref().clone(),
                },
                StoreLocal(array),
                int(0),
                StoreLocal(index),
            ]);
            let walk = ctx.next_label();
            let walked = ctx.next_label();
            out.extend([
                Label(walk),
                LoadLocal(index),
                LoadLocal(count),
                BinaryOp(BinaryOperator::Lt),
                JumpIf { target: walked },
                LoadLocal(region),
                int(32),
                BinaryOp(BinaryOperator::Add),
                LoadLocal(index),
                int(element_head * 32),
                BinaryOp(BinaryOperator::Mul),
                BinaryOp(BinaryOperator::Add),
                StoreLocal(element_pos),
                // `SETITEM` pops the item, then the key, then the collection.
                LoadLocal(array),
                LoadLocal(index),
            ]);
            // An element's offsets are relative to the element head area,
            // not to its own head slot.
            materialize(
                data,
                element,
                &LoadLocal(element_pos),
                &LoadLocal(element_anchor),
                ctx,
                out,
            );
            out.extend([
                Instruction::ArraySet,
                LoadLocal(index),
                int(1),
                BinaryOp(BinaryOperator::Add),
                StoreLocal(index),
                Jump { target: walk },
                Label(walked),
                LoadLocal(array),
            ]);
        }
        scalar => emit_word(data, pos, scalar, out),
    }
}

// ---------------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------------

/// Decode a selector-prefixed frame into one Neo value per declared
/// parameter, each left in its own local.
///
/// A struct parameter becomes a Neo `Array`, nested the way the manifest
/// declares it; an array parameter becomes an `Array` of its elements.
pub(super) fn decode_params(
    data: &Instruction,
    types: &[ValueType],
    failed: usize,
    ctx: &mut LoweringContext,
    out: &mut Vec<Instruction>,
) -> Vec<usize> {
    let id = ctx.next_label();
    let cursor = ctx.allocate_local(format!("#frame_cursor_{id}"), None);
    let base = int(4);

    // The head must fit before any word is read. A frame with no dynamic
    // member is exactly the head; otherwise the tails follow it.
    let head: usize = types.iter().map(head_words).sum();
    out.extend([
        data.clone(),
        GetSize,
        int(4 + head * 32),
        BinaryOp(if types.iter().any(abi_value_type_is_dynamic) {
            BinaryOperator::Ge
        } else {
            BinaryOperator::Eq
        }),
        JumpIf { target: failed },
    ]);

    validate_region(data, types, &base, cursor, failed, ctx, out);

    // A canonical frame ends exactly where the last tail ends, so nothing
    // trails the decoded arguments.
    out.extend([
        data.clone(),
        GetSize,
        LoadLocal(cursor),
        BinaryOp(BinaryOperator::Eq),
        JumpIf { target: failed },
    ]);

    let mut words = 0usize;
    types
        .iter()
        .enumerate()
        .map(|(i, ty)| {
            let pos = store_pos(&base, words * 32, format!("#arg_pos_{id}_{i}"), ctx, out);
            words += head_words(ty);
            let slot = ctx.allocate_local(format!("#arg_{id}_{i}"), None);
            materialize(data, ty, &LoadLocal(pos), &base, ctx, out);
            out.push(StoreLocal(slot));
            slot
        })
        .collect()
}
