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
    // Snapshot the instruction stream length so we can roll back on failure.
    let snapshot = instructions.len();
    if forwarded::returned_bytes(block, ctx, instructions).is_some() {
        return true;
    }
    if selector_call::lower(block, ctx, instructions).is_some() {
        return true;
    }

    let mut state = YulLoweringState::new();
    if modexp::lower_words(block, ctx, instructions).is_some()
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
    if let Some(rest) = word_call::prefix(body, &mut state, ctx, instructions) {
        body = rest;
    } else if let Some(rest) = static_call::prefix(body, &mut state, ctx, instructions) {
        body = rest;
    }
    for stmt in body {
        if !lower_yul_statement(stmt, &mut state, ctx, instructions) {
            // Roll back any partial IR so the enclosing caller can emit the
            // legacy no-op warning without leaving orphan instructions.
            instructions.truncate(snapshot);
            return false;
        }
    }

    // Memory is block-local. Transient storage lives in the invocation's
    // static slots, so branches and internal calls need no map prelude.
    if let Some(mem_local) = state.memory_local {
        instructions.splice(
            snapshot..snapshot,
            [
                Instruction::PushLiteral(LiteralValue::Integer(BigInt::from(YUL_MEMORY_BYTES))),
                Instruction::NewBuffer,
                Instruction::StoreLocal(mem_local),
            ],
        );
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
    linear: bool,
    memory_local: Option<usize>,
    yul_locals: std::collections::HashMap<String, usize>,
    /// Local variables holding an address field's slot on a straight-line path.
    address_slots: std::collections::HashSet<String>,
}

impl YulLoweringState {
    pub(crate) fn new() -> Self {
        Self {
            linear: false,
            memory_local: None,
            yul_locals: std::collections::HashMap::new(),
            address_slots: std::collections::HashSet::new(),
        }
    }

    /// Lazily allocate the yul memory buffer local. The caller is responsible
    /// for emitting the NEWBUFFER + StoreLocal prelude — we do this centrally
    /// in `lower_yul_block` after the whole body has been lowered so the
    /// allocation always sits before the first use.
    pub(crate) fn ensure_memory(&mut self, ctx: &mut LoweringContext) -> usize {
        if let Some(slot) = self.memory_local {
            return slot;
        }
        let slot = ctx.allocate_local("__yul_memory".to_string(), None);
        self.memory_local = Some(slot);
        slot
    }
}

/// Lower a slice of yul statements with the standard "stop on first
/// failure" semantics. Used by the `Block`, `If`, `For` (init / body /
/// post), and `Switch` (case body, default body) arms of
/// `lower_yul_statement` — six sites that previously inlined the same
/// `for s in stmts { if !lower_yul_statement(s, …) { return false; } }`
/// loop. Returns `true` iff every statement lowered successfully.
fn lower_yul_block_stmts(
    stmts: &[solang_parser::pt::YulStatement],
    state: &mut YulLoweringState,
    ctx: &mut LoweringContext,
    instructions: &mut Vec<Instruction>,
) -> bool {
    for s in stmts {
        if !lower_yul_statement(s, state, ctx, instructions) {
            return false;
        }
    }
    true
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
    if !lower_yul_expression(&call.arguments[0], state, ctx, instructions) {
        return false;
    }
    if !lower_yul_expression(&call.arguments[1], state, ctx, instructions) {
        return false;
    }
    instructions.push(Instruction::BinaryOp(op_for(&call.id.name)));
    true
}

mod arrays;
mod buffers;
mod dispatch;
pub(crate) use dispatch::*;
mod forwarded;
mod forwarded_dynamic;
pub(crate) use forwarded::forward_solidity;
mod linear;
mod logs;
mod modexp;
mod opcodes;
mod selector_call;
mod slots;
mod static_call;
mod word_call;
pub(crate) use opcodes::*;
