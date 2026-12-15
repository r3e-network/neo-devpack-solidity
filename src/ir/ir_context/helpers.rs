use super::*;

pub(crate) fn load_expression(
    expr: &Expression,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) {
    let mut tmp = Vec::new();
    if lower_expression(expr, ctx, &mut tmp) {
        instructions.append(&mut tmp);
    }
}

/// Convert the stack top into a writable `Buffer` for a memory `bytes`/`string`
/// value. `Convert→Buffer` copies an immutable `ByteString` (literal, storage
/// load, `abi.encode*` result, external calldata) and preserves the identity of
/// an existing `Buffer` (memory alias). A trailing conversion already emitted
/// for the same value (e.g. `type(C).creationCode` lowers to `ContractCode` +
/// `Convert Buffer`) is reused instead of duplicated.
pub(crate) fn emit_buffer_conversion(instructions: &mut Vec<Instruction>) {
    if matches!(
        instructions.last(),
        Some(Instruction::Convert {
            target: ConvertTarget::Buffer
        })
    ) {
        return;
    }
    instructions.push(Instruction::Convert {
        target: ConvertTarget::Buffer,
    });
}

/// True when a memory value of `ty` transitively contains a dynamic
/// `bytes`/`string` leaf that must be stored as a mutable Buffer.
pub(crate) fn memory_type_needs_buffer_normalization(ty: &ValueType) -> bool {
    match ty {
        ValueType::ByteArray { fixed_len: None } | ValueType::String => true,
        ValueType::Struct { fields, .. } => fields
            .iter()
            .any(|field| memory_type_needs_buffer_normalization(&field.ty)),
        ValueType::Array(element) => memory_type_needs_buffer_normalization(element),
        _ => false,
    }
}

/// Recursively normalize every memory `bytes`/`string` leaf inside the
/// aggregate value on the stack top into a mutable Buffer. Used when a
/// struct/array value crosses from storage, `abi.decode`, calldata or a
/// literal into a memory binding: each immutable ByteString field becomes an
/// independent writable Buffer, while existing Buffers keep their identity so
/// memory-to-memory assignment still aliases. Leaves the value on the stack.
pub(crate) fn emit_memory_buffer_normalization(
    ty: &ValueType,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) {
    if !memory_type_needs_buffer_normalization(ty) {
        return;
    }
    match ty {
        ValueType::ByteArray { fixed_len: None } | ValueType::String => {
            emit_buffer_conversion(instructions);
        }
        ValueType::Struct { fields, .. } => {
            let fields = fields.clone();
            let local = ctx.allocate_local(
                "__mem_buf_norm_struct".to_string(),
                Some(ty.clone()),
            );
            instructions.push(Instruction::StoreLocal(local));
            for (index, field) in fields.iter().enumerate() {
                if !memory_type_needs_buffer_normalization(&field.ty) {
                    continue;
                }
                instructions.push(Instruction::LoadLocal(local));
                instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                    BigInt::from(index as u64),
                )));
                instructions.push(Instruction::LoadLocal(local));
                instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                    BigInt::from(index as u64),
                )));
                instructions.push(Instruction::ArrayGet);
                emit_memory_buffer_normalization(&field.ty, ctx, instructions);
                instructions.push(Instruction::ArraySet);
            }
            instructions.push(Instruction::LoadLocal(local));
        }
        ValueType::Array(element) => {
            let element = (**element).clone();
            let arr_local = ctx.allocate_local(
                "__mem_buf_norm_arr".to_string(),
                Some(ty.clone()),
            );
            let idx_local = ctx.allocate_local("__mem_buf_norm_idx".to_string(), None);
            let elem_local = ctx.allocate_local("__mem_buf_norm_elem".to_string(), None);
            let loop_start = ctx.next_label();
            let done = ctx.next_label();
            instructions.push(Instruction::StoreLocal(arr_local));
            instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                BigInt::zero(),
            )));
            instructions.push(Instruction::StoreLocal(idx_local));
            instructions.push(Instruction::Label(loop_start));
            instructions.push(Instruction::LoadLocal(idx_local));
            instructions.push(Instruction::LoadLocal(arr_local));
            instructions.push(Instruction::GetSize);
            instructions.push(Instruction::BinaryOp(BinaryOperator::Lt));
            instructions.push(Instruction::JumpIf { target: done });

            instructions.push(Instruction::LoadLocal(arr_local));
            instructions.push(Instruction::LoadLocal(idx_local));
            instructions.push(Instruction::ArrayGet);
            emit_memory_buffer_normalization(&element, ctx, instructions);
            instructions.push(Instruction::StoreLocal(elem_local));

            instructions.push(Instruction::LoadLocal(arr_local));
            instructions.push(Instruction::LoadLocal(idx_local));
            instructions.push(Instruction::LoadLocal(elem_local));
            instructions.push(Instruction::ArraySet);

            instructions.push(Instruction::LoadLocal(idx_local));
            instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                BigInt::one(),
            )));
            instructions.push(Instruction::BinaryOp(BinaryOperator::Add));
            instructions.push(Instruction::StoreLocal(idx_local));
            instructions.push(Instruction::Jump {
                target: loop_start,
            });
            instructions.push(Instruction::Label(done));
            instructions.push(Instruction::LoadLocal(arr_local));
        }
        _ => {}
    }
}

pub(crate) fn push_default_for_type(ty: &PtType, instructions: &mut Vec<Instruction>) {
    match ty {
        PtType::Address | PtType::AddressPayable => {
            instructions.push(Instruction::PushLiteral(LiteralValue::Address(vec![
                0u8;
                20
            ])));
        }
        PtType::Bool => instructions.push(Instruction::PushLiteral(LiteralValue::Boolean(false))),
        PtType::String => {
            instructions.push(Instruction::PushLiteral(LiteralValue::String(Vec::new())))
        }
        PtType::Uint(_) | PtType::Int(_) => {
            instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                BigInt::zero(),
            )));
        }
        PtType::Bytes(len) => instructions.push(Instruction::PushLiteral(LiteralValue::ByteArray(
            vec![0u8; *len as usize],
        ))),
        PtType::DynamicBytes => instructions.push(Instruction::PushLiteral(
            LiteralValue::ByteArray(Vec::new()),
        )),
        _ => instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
            BigInt::zero(),
        ))),
    }
}

pub(crate) fn push_default_for_value_type(
    value_type: &ValueType,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> bool {
    match value_type {
        ValueType::Integer { .. } => {
            instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                BigInt::zero(),
            )));
            true
        }
        ValueType::Boolean => {
            instructions.push(Instruction::PushLiteral(LiteralValue::Boolean(false)));
            true
        }
        ValueType::String => {
            instructions.push(Instruction::PushLiteral(LiteralValue::String(Vec::new())));
            true
        }
        ValueType::Address => {
            instructions.push(Instruction::PushLiteral(LiteralValue::Address(vec![
                0u8;
                20
            ])));
            true
        }
        ValueType::ByteArray { fixed_len } => {
            let bytes = fixed_len
                .map(|len| vec![0u8; len as usize])
                .unwrap_or_else(Vec::new);
            instructions.push(Instruction::PushLiteral(LiteralValue::ByteArray(bytes)));
            true
        }
        ValueType::Array(element_type) => {
            instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                BigInt::zero(),
            )));
            instructions.push(Instruction::NewArray {
                element_type: (**element_type).clone(),
            });
            true
        }
        ValueType::Struct { name, fields } => {
            let tmp_id = ctx.next_label();
            let struct_local = ctx.allocate_local(
                format!("__default_struct_{tmp_id}"),
                Some(ValueType::Array(Box::new(ValueType::Any))),
            );

            instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                BigInt::from(fields.len() as u64),
            )));
            instructions.push(Instruction::NewArray {
                element_type: ValueType::Any,
            });
            instructions.push(Instruction::StoreLocal(struct_local));

            for (index, field) in fields.iter().enumerate() {
                instructions.push(Instruction::LoadLocal(struct_local));
                instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                    BigInt::from(index as u64),
                )));
                // A fixed-size array field needs a real Array of its declared
                // length (nested per dimension) with default elements — an
                // empty NEWARRAY 0 made `s.b[0] = x` fault at runtime. The
                // bounds live in the context because `ValueType::Array`
                // collapses `T[N]` and `T[]`.
                if let Some(dims) = ctx.struct_field_fixed_dims(name, &field.name) {
                    if let Some(leaf) = array_leaf_static_value_type_ctx(&field.ty, ctx) {
                        push_default_for_fixed_array(&dims, &leaf, ctx, instructions);
                    } else {
                        push_default_for_value_type(&field.ty, ctx, instructions);
                    }
                } else {
                    push_default_for_value_type(&field.ty, ctx, instructions);
                }
                instructions.push(Instruction::ArraySet);
            }

            instructions.push(Instruction::LoadLocal(struct_local));
            true
        }
        ValueType::Mapping { .. } | ValueType::Any => {
            instructions.push(Instruction::PushLiteral(LiteralValue::Null));
            true
        }
    }
}

/// Build a zero-initialized nested array for a fixed-size field, matching the
/// nested Array shape the rest of the compiler uses for `T[N]` values.
pub(crate) fn push_default_for_fixed_array(
    dims: &[usize],
    leaf_type: &ValueType,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) {
    if dims.is_empty() {
        push_default_for_value_type(leaf_type, ctx, instructions);
        return;
    }
    let total = dims
        .iter()
        .try_fold(1usize, |acc, dim| acc.checked_mul(*dim));
    if !matches!(total, Some(1..=MAX_FIXED_ARRAY_LEAVES)) {
        push_default_for_value_type(&ValueType::Array(Box::new(leaf_type.clone())), ctx, instructions);
        return;
    }
    let element_type = if dims.len() == 1 {
        leaf_type.clone()
    } else {
        ValueType::Array(Box::new(leaf_type.clone()))
    };
    let tmp_id = ctx.next_label();
    let arr_local = ctx.allocate_local(
        format!("__default_fixed_arr_{tmp_id}"),
        Some(ValueType::Array(Box::new(element_type.clone()))),
    );
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::from(dims[0] as u64),
    )));
    instructions.push(Instruction::NewArray {
        element_type: element_type.clone(),
    });
    instructions.push(Instruction::StoreLocal(arr_local));

    let idx_local = ctx.allocate_local(format!("__default_fixed_idx_{tmp_id}"), None);
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::zero(),
    )));
    instructions.push(Instruction::StoreLocal(idx_local));
    let loop_label = ctx.next_label();
    let end_label = ctx.next_label();
    instructions.push(Instruction::Label(loop_label));
    instructions.push(Instruction::LoadLocal(idx_local));
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::from(dims[0] as u64),
    )));
    instructions.push(Instruction::BinaryOp(BinaryOperator::Lt));
    instructions.push(Instruction::JumpIf { target: end_label });

    instructions.push(Instruction::LoadLocal(arr_local));
    instructions.push(Instruction::LoadLocal(idx_local));
    if dims.len() == 1 {
        push_default_for_value_type(leaf_type, ctx, instructions);
    } else {
        push_default_for_fixed_array(&dims[1..], leaf_type, ctx, instructions);
    }
    instructions.push(Instruction::ArraySet);

    instructions.push(Instruction::LoadLocal(idx_local));
    instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
        BigInt::one(),
    )));
    instructions.push(Instruction::BinaryOp(BinaryOperator::Add));
    instructions.push(Instruction::StoreLocal(idx_local));
    instructions.push(Instruction::Jump { target: loop_label });
    instructions.push(Instruction::Label(end_label));
    instructions.push(Instruction::LoadLocal(arr_local));
}

pub(crate) fn push_default_for_storage_value_type(
    value_type: &ValueType,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> bool {
    match value_type {
        // Storage arrays are represented by their length stored at the base slot.
        ValueType::Array(_) => {
            instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                BigInt::zero(),
            )));
            true
        }
        // A complete struct is passed to the recursive storage emitter
        // as a memory value. Its nested arrays must be empty VM arrays,
        // so the same deep-copy path handles assignment and delete.
        _ => push_default_for_value_type(value_type, ctx, instructions),
    }
}
