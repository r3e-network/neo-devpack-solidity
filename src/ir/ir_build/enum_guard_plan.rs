//! Enum range validation for externally supplied parameters.
//!
//! Solidity's ABI decoder rejects enum values outside `0..variant_count`
//! with an empty revert. NeoVM entry points receive raw `StackItem`s, so the
//! function prologue reconstructs which parameters are declared as enums,
//! enum arrays, structs containing enum fields, or arrays/nested structs
//! thereof, and validates the runtime values before the body runs.

use super::*;

#[derive(Clone)]
enum EnumGuardPlan {
    /// Scalar enum (`array_depth == 0`) or enum array (`array_depth >= 1`).
    Enum(StructEnumField),
    /// Struct value represented as an Array of fields; `None` entries are
    /// fields that need no enum validation.
    Struct(Vec<Option<EnumGuardPlan>>),
    /// Runtime array whose elements follow the inner plan.
    Array(Box<EnumGuardPlan>),
}

/// Build the enum-validation plan for a parameter declared with type `ty`,
/// or `None` when the type transitively contains no enum fields.
fn build_external_enum_param_plan(ty: &str, ctx: &LoweringContext) -> Option<EnumGuardPlan> {
    let (leaf, depth) = declared_type_leaf_and_dim(ty)?;
    if let Some(variants) = declared_enum_variants(&leaf, ctx) {
        return Some(EnumGuardPlan::Enum(StructEnumField {
            variants,
            array_depth: depth,
        }));
    }
    let base = build_struct_plan(&leaf, ctx)?;
    Some(if depth == 0 {
        base
    } else {
        (0..depth).fold(base, |inner, _| {
            EnumGuardPlan::Array(Box::new(inner))
        })
    })
}

fn build_struct_plan(leaf: &str, ctx: &LoweringContext) -> Option<EnumGuardPlan> {
    let (struct_name, fields) = ctx.defined_struct_fields(leaf).or_else(|| {
        leaf.rsplit('.')
            .next()
            .and_then(|short| ctx.defined_struct_fields(short))
    })?;
    let mut plans = Vec::with_capacity(fields.len());
    let mut has_enum = false;
    for field in &fields {
        let child = if let Some(spec) = ctx.struct_field_enum(&struct_name, &field.name) {
            Some(EnumGuardPlan::Enum(spec))
        } else {
            build_type_plan(&field.ty, ctx)
        };
        has_enum |= child.is_some();
        plans.push(child);
    }
    has_enum.then_some(EnumGuardPlan::Struct(plans))
}

fn build_type_plan(ty: &ValueType, ctx: &LoweringContext) -> Option<EnumGuardPlan> {
    match ty {
        ValueType::Struct { name, .. } => build_struct_plan(name, ctx),
        ValueType::Array(inner) => {
            build_type_plan(inner, ctx).map(|plan| EnumGuardPlan::Array(Box::new(plan)))
        }
        _ => None,
    }
}

fn declared_enum_variants(leaf: &str, ctx: &LoweringContext) -> Option<usize> {
    ctx.enum_variant_map
        .get(leaf)
        .or_else(|| {
            leaf.rsplit('.')
                .next()
                .and_then(|short| ctx.enum_variant_map.get(short))
        })
        .map(|variants| variants.len())
}

/// Normalize a declared type string to `(leaf type name, array depth)`.
fn declared_type_leaf_and_dim(ty: &str) -> Option<(String, usize)> {
    let compact: String = ty.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    let base = compact
        .strip_suffix("memory")
        .or_else(|| compact.strip_suffix("calldata"))
        .or_else(|| compact.strip_suffix("storage"))
        .unwrap_or(&compact);
    let depth = base.matches('[').count();
    let leaf = base.split('[').next()?;
    Some((leaf.to_string(), depth))
}

/// Emit runtime validation for the plan against the value on the stack top.
/// Leaves the value untouched on success; an invalid enum reverts empty.
fn emit_plan(plan: &EnumGuardPlan, ctx: &mut LoweringContext, instructions: &mut Vec<Instruction>) {
    match plan {
        EnumGuardPlan::Enum(spec) => {
            emit_abi_decode_struct_enum_guard(*spec, ctx, instructions);
        }
        EnumGuardPlan::Struct(fields) => {
            let local = ctx.allocate_local("__param_enum_struct".to_string(), None);
            instructions.push(Instruction::StoreLocal(local));
            for (index, child) in fields.iter().enumerate() {
                let Some(child) = child else {
                    continue;
                };
                instructions.push(Instruction::LoadLocal(local));
                instructions.push(Instruction::PushLiteral(LiteralValue::Integer(
                    BigInt::from(index as u64),
                )));
                instructions.push(Instruction::ArrayGet);
                emit_plan(child, ctx, instructions);
                instructions.push(Instruction::Drop(ValueType::Any));
            }
            instructions.push(Instruction::LoadLocal(local));
        }
        EnumGuardPlan::Array(inner) => {
            emit_array_plan(inner, ctx, instructions);
        }
    }
}

/// Validate each element of the array on the stack top against `inner`,
/// leaving the array on the stack.
fn emit_array_plan(inner: &EnumGuardPlan, ctx: &mut LoweringContext, instructions: &mut Vec<Instruction>) {
    let arr_local = ctx.allocate_local("__param_enum_arr".to_string(), None);
    let idx_local = ctx.allocate_local("__param_enum_idx".to_string(), None);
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
    emit_plan(inner, ctx, instructions);
    instructions.push(Instruction::Drop(ValueType::Any));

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

/// Emit enum-range validation for every externally supplied parameter of
/// `metadata` whose declared type contains an enum.
pub(crate) fn emit_external_enum_param_guards(
    metadata: &FunctionMetadata,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) {
    for (param_index, param) in metadata.parameters.iter().enumerate() {
        let Some(plan) = build_external_enum_param_plan(&param.ty, ctx) else {
            continue;
        };
        instructions.push(Instruction::LoadParameter(param_index));
        emit_plan(&plan, ctx, instructions);
        instructions.push(Instruction::Drop(ValueType::Any));
    }
}
