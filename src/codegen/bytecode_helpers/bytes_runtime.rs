use super::*;
use crate::opcode::OpCode;

pub(crate) fn emit_new_buffer(bytecode: &mut Vec<u8>) {
    bytecode.push(OpCode::NEWBUFFER.byte());
}

// Stack item type tags (operands of CONVERT/ISTYPE). These are NOT
// opcodes — they're the StackItem type tag bytes that follow the
// CONVERT (0xDB) or ISTYPE (0xD9) opcode in the script.
pub(crate) fn stack_item_type_code(target: ir::ConvertTarget) -> u8 {
    match target {
        ir::ConvertTarget::Any => 0x00,
        ir::ConvertTarget::Boolean => 0x20,
        ir::ConvertTarget::Integer => 0x21,
        ir::ConvertTarget::ByteArray => 0x28,
        ir::ConvertTarget::Buffer => 0x30,
        ir::ConvertTarget::Array => 0x40,
        ir::ConvertTarget::Map => 0x48,
    }
}

pub(crate) fn emit_convert(bytecode: &mut Vec<u8>, target: ir::ConvertTarget) {
    bytecode.push(OpCode::CONVERT.byte());
    bytecode.push(stack_item_type_code(target));
}

pub(crate) fn emit_is_type(bytecode: &mut Vec<u8>, target: ir::ConvertTarget) {
    bytecode.push(OpCode::ISTYPE.byte());
    bytecode.push(stack_item_type_code(target));
}

/// Encode a single field without allocating locals. Keeping the whole
/// operation on the stack lets optimized builds reuse it across methods.
pub(crate) fn emit_abi_field(
    code: &mut Vec<u8>,
    width: usize,
    numeric: bool,
    sign_extend: bool,
) -> Result<(), String> {
    use ir::ConvertTarget::{Buffer, ByteArray, Integer};
    use OpCode::{
        CAT, DUP, JMP, JMPIFNOT, LT, MEMCPY, MIN, NEWBUFFER, OVER, PUSH0, REVERSEITEMS, ROT, SIZE,
        SUBSTR, TUCK,
    };
    if !(1..=32).contains(&width) {
        return Err(format!("invalid ABI field width {width}"));
    }
    let size = |code: &mut Vec<u8>, n: usize| push_integer_bigint(code, &n.into());
    if numeric {
        emit_convert(code, ByteArray);
    }
    if sign_extend {
        // Neo represents the high half of uint256 as negative numbers too.
        // Extend the little-endian bytes before selecting the low word.
        code.push(DUP.byte());
        emit_convert(code, Integer);
        code.extend([PUSH0.byte(), LT.byte()]);
        let nonnegative = code.len();
        code.extend([JMPIFNOT.byte(), 0]);
        push_data(code, &[0xff; 32][..width]);
        let join = code.len();
        code.extend([JMP.byte(), 0]);
        code[nonnegative + 1] = (code.len() - nonnegative) as u8;
        size(code, width);
        code.push(NEWBUFFER.byte());
        code[join + 1] = (code.len() - join) as u8;
        code.extend([CAT.byte(), PUSH0.byte()]);
        size(code, width);
        code.push(SUBSTR.byte());
        emit_convert(code, Buffer);
    } else {
        // Keep one alias below MEMCPY's five operands. Bound the source
        // read even if the caller supplied a short bytesN or address.
        size(code, if numeric { width } else { 32 });
        code.extend([
            NEWBUFFER.byte(),
            TUCK.byte(),
            PUSH0.byte(),
            ROT.byte(),
            PUSH0.byte(),
            OVER.byte(),
            SIZE.byte(),
        ]);
        size(code, width);
        code.extend([MIN.byte(), MEMCPY.byte()]);
    }
    if numeric {
        code.extend([DUP.byte(), REVERSEITEMS.byte()]);
    }
    emit_convert(code, ByteArray);
    Ok(())
}
