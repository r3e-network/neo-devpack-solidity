use super::*;

// ===========================================================================
// Task #99 — yul (inline assembly) lowering.
//
// Lower the supported arithmetic, memory, storage and control flow
// operations transactionally. Unknown blocks retain a named warning.
// Typed buffers and arrays bypass the raw memory space when their
// address patterns are recognized (see buffers.rs and arrays.rs).
//
// Memory model:
//   Pointer loops and explicit bytes allocations use a dynamically sized
//   buffer (linear.rs). Other blocks use a scratch area.
//   Scratch memory is allocated once per block when needed. Accesses
//   beyond the reserved size trap on the VM.
//
// Return handling:
//   yul `return(offset, length)` terminates the function with the memory
//   slice as its return payload. For a Solidity function declared
//   `returns (uintN)` / `returns (intN)` / `returns (bool)` (the common
//   case, and the one exercised by the batch39_n3 harness), we re-interpret
//   the slice as a big-endian integer so the main-frame RET emits the
//   expected 32-byte BE-packed value. Otherwise the raw buffer is returned.

/// Lower a yul block, returning `true` iff every statement in the block was
/// successfully lowered. A `false` result causes the enclosing assembly
/// statement to fall back to the legacy no-op warning path, preserving
/// compilation for contracts using unsupported yul constructs.
pub(crate) fn lower_yul_block(
    block: &solang_parser::pt::YulBlock,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> bool {
    let snapshot = instructions.len();
    let helpers = ctx.yul_helpers.len();
    let loops = std::mem::take(&mut ctx.loop_stack);
    // Drop any construct recorded by an enclosing or earlier block.
    ctx.yul_unsupported = None;
    let ok = lower_block(block, ctx, instructions)
        && exits::propagate(ctx, helpers, instructions, snapshot);
    ctx.loop_stack = loops;
    if !ok {
        instructions.truncate(snapshot);
        ctx.yul_helpers.truncate(helpers);
        // A block rejected by a whole-shape recognizer never reaches the
        // statement dispatcher, so it records no construct of its own.
        if ctx.yul_unsupported.is_none() {
            ctx.yul_unsupported = block
                .statements
                .first()
                .map(|stmt| dispatch::head_construct(stmt));
        }
    }
    ok
}

fn lower_block(
    block: &solang_parser::pt::YulBlock,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> bool {
    let snapshot = instructions.len();
    if forwarded::returned_bytes(block, ctx, instructions).is_some() {
        return true;
    }
    if selector_call::lower(block, ctx, instructions).is_some() {
        return true;
    }

    let mut state = YulLoweringState::new();
    if modexp::lower_words(block, ctx, instructions).is_some()
        || modexp::lower_arrays(block, ctx, instructions).is_some()
        || modexp::lower_bytes(block, ctx, instructions).is_some()
    {
        return true;
    }
    if buffers::packed_string(block, ctx, instructions).is_some() {
        return true;
    }
    if buffers::empty_calldata(block, ctx, instructions).is_some() {
        return true;
    }
    if arrays::retype_words(block, ctx, instructions).is_some() {
        return true;
    }
    if let Some(ok) = buffers::bind_cursor(block, &mut state, ctx, instructions) {
        return ok;
    }
    if let Some(array_init) = arrays::singleton_allocations(block, ctx) {
        instructions.extend(array_init);
        return true;
    }

    if let Some(ok) = linear::lower(block, ctx, instructions) {
        return ok;
    }
    let mut body = block.statements.as_slice();
    if let Some(ok) = transfer::scratch(body, &mut state, ctx, instructions) {
        if !ok {
            return false;
        }
        body = &[];
    } else if let Some(rest) = word_call::prefix(body, &mut state, ctx, instructions) {
        body = rest;
    } else if let Some(rest) = static_call::prefix(body, &mut state, ctx, instructions) {
        body = rest;
    }
    if !storage_words::mapping_tail(body, &mut state, ctx, instructions)
        .unwrap_or_else(|| lower_yul_block_stmts(body, &mut state, ctx, instructions))
    {
        return false;
    }

    // Memory is block-local. Transient storage lives in the invocation's
    // static slots, so branches and internal calls need no map prelude.
    if let Some(mem_local) = state.memory_local {
        if !state.uses_memory {
            for op in &mut instructions[snapshot..] {
                if *op == Instruction::LoadLocal(mem_local) {
                    *op = Instruction::PushLiteral(LiteralValue::Null);
                }
            }
            return true;
        }
        // Error wrappers copy the previous call's return data after their
        // static header and may append an ABI-padded context word. Size the
        // scratch area from the actual return buffer at block entry.
        let mut prelude = if state.copies_return_data {
            vec![
                Instruction::LoadReturnData,
                Instruction::GetSize,
                // 0x80 free pointer + 4-byte selector + up to eight ABI
                // words and the padding for the copied payload.
                Instruction::PushLiteral(LiteralValue::int(0x80 + 4 + 8 * 32 + 31)),
                Instruction::BinaryOp(BinaryOperator::Add),
            ]
        } else {
            vec![Instruction::PushLiteral(LiteralValue::Integer(
                BigInt::from(if state.wide_scratch {
                    320
                } else {
                    YUL_MEMORY_BYTES
                }),
            ))]
        };
        prelude.extend([
            Instruction::NewBuffer,
            // Solidity initializes the 32-byte free memory word at
            // 0x40 to 0x80. The scratch buffer starts zero-filled.
            Instruction::Dup,
            Instruction::PushLiteral(LiteralValue::int(0x5f)),
            Instruction::PushLiteral(LiteralValue::int(0x80)),
            Instruction::ArraySet,
            Instruction::StoreLocal(mem_local),
        ]);
        instructions.splice(snapshot..snapshot, prelude);
    }
    true
}

/// Default size of the Yul scratch buffer. Chosen to cover the standard
/// `0x40` free-memory-pointer slot (64–95) plus a 32-byte return slot at
/// 0–31 plus some scratch space. Yul blocks that mstore above this bound
/// will trap at runtime with `MEMCPY: range out of bounds`.
pub(crate) const YUL_MEMORY_BYTES: u64 = 256;

/// Per-block lowering state. Tracks the NeoVM local slot holding the yul
/// memory buffer (lazily allocated on first mstore/mload) and a map of yul
/// variable names to NeoVM local slots.
pub(crate) struct YulLoweringState {
    function_scopes: Vec<std::rc::Rc<functions::Scope>>,
    leave_target: Option<usize>,
    linear: bool,
    memory_local: Option<usize>,
    uses_memory: bool,
    wide_scratch: bool,
    copies_return_data: bool,
    yul_locals: std::collections::HashMap<String, usize>,
    /// Slots holding offsets into a particular calldata byte string.
    calldata_pointers: std::collections::HashMap<usize, Instruction>,
    /// Offset/length pairs bound in the current assembly scope.
    calldata_bindings: Vec<pointers::Binding>,
    /// Local variables holding an address field's slot on a straight-line path.
    address_slots: std::collections::HashSet<String>,
}

impl YulLoweringState {
    pub(crate) fn new() -> Self {
        Self {
            function_scopes: Vec::new(),
            leave_target: None,
            linear: false,
            memory_local: None,
            uses_memory: false,
            wide_scratch: false,
            copies_return_data: false,
            yul_locals: std::collections::HashMap::new(),
            address_slots: std::collections::HashSet::new(),
            calldata_pointers: std::collections::HashMap::new(),
            calldata_bindings: Vec::new(),
        }
    }

    /// Lazily allocate the yul memory buffer local. The caller is responsible
    /// for emitting the NEWBUFFER + StoreLocal prelude — we do this centrally
    /// in `lower_yul_block` after the whole body has been lowered so the
    /// allocation always sits before the first use.
    pub(crate) fn ensure_memory(&mut self, ctx: &mut LoweringContext) -> usize {
        self.uses_memory = true;
        self.memory_handle(ctx)
    }

    // The hidden argument is shared by all reachable helpers. Delay
    // allocating a buffer until we see an actual memory instruction.
    fn memory_handle(&mut self, ctx: &mut LoweringContext) -> usize {
        if let Some(slot) = self.memory_local {
            return slot;
        }
        let slot = ctx.allocate_local("__yul_memory".to_string(), None);
        self.memory_local = Some(slot);
        slot
    }
}

fn lower_yul_block_stmts(
    stmts: &[solang_parser::pt::YulStatement],
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> bool {
    functions::scope(stmts, state, ctx, instructions, |_, _, _| true)
}

/// Lower a yul 2-arg arithmetic / bitwise call (`add`/`sub`/`mul` and
/// `and`/`or`/`xor`) and emit a single `BinaryOp`. The arity check,
/// recursive argument lowering, and operator lookup were duplicated
/// across the two match arms. `op_for` returns the `BinaryOperator` for
/// the matched name; the caller is responsible for restricting `name`
/// to the set the closure handles.
fn lower_two_arg_yul_call(
    call: &solang_parser::pt::YulFunctionCall,
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
    op_for: impl Fn(&str) -> BinaryOperator,
) -> bool {
    if call.arguments.len() != 2 {
        return false;
    }
    if !opcodes::numeric_operand(&call.arguments[0], state, ctx, instructions) {
        return false;
    }
    if !opcodes::numeric_operand(&call.arguments[1], state, ctx, instructions) {
        return false;
    }
    instructions.push(Instruction::BinaryOp(op_for(&call.id.name)));
    true
}

mod arrays;
mod buffers;
mod dispatch;
mod system_calls;
pub(crate) use dispatch::*;
mod exits;
mod forwarded;
mod forwarded_dynamic;
mod functions;
pub(crate) use forwarded::forward_solidity;
mod linear;
mod logs;
mod memory_call;
mod modexp;
mod payload_call;
mod opcodes;
mod pointers;
mod selector_call;
mod slots;
mod static_call;
mod storage_words;
mod views;
pub(crate) use views::*;
mod transfer;
mod word_call;
pub(crate) use opcodes::*;

/// Keep the identifier's source location when interpreting a Solidity
/// operand. In particular, BYTE needs the declaring library's bytesN width
/// to distinguish a left-aligned lookup table from an integer word.
fn solidity_operand_type(
    expr: &solang_parser::pt::YulExpression,
    state: &YulLoweringState,
    ctx: &LoweringContext,
) -> Option<ValueType> {
    let solang_parser::pt::YulExpression::Variable(id) = expr else {
        return None;
    };
    if state.yul_locals.contains_key(&id.name) {
        return None;
    }
    ctx.identifier_type(id)
}
