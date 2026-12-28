use iced_x86::Instruction;

/// Safely extracts an immediate operand from an `iced_x86` instruction.
///
/// Returns `None` if `operand` is out of bounds or is not an immediate operand
/// (for example `OpKind::Register` or `OpKind::Memory`), avoiding panics in
/// `Instruction::immediate`.
#[inline]
pub(crate) fn immediate_operand(instr: &Instruction, operand: u32) -> Option<u64> {
    instr.try_immediate(operand).ok()
}

/// Adds a `u32` byte offset to a base RVA, returning `None` on overflow.
#[inline]
pub(crate) fn checked_rva_add(base_rva: u32, offset: u32) -> Option<u32> {
    base_rva.checked_add(offset)
}

/// Adds a `usize` byte offset to a base RVA, returning `None` if `offset` does
/// not fit in `u32` or if the addition overflows `u32`.
#[inline]
pub(crate) fn checked_rva_add_usize(base_rva: u32, offset: usize) -> Option<u32> {
    u32::try_from(offset)
        .ok()
        .and_then(|off| base_rva.checked_add(off))
}

/// Subtracts a section base RVA from an RVA, returning `None` on underflow.
#[inline]
pub(crate) fn checked_rva_sub(rva: u32, base_rva: u32) -> Option<usize> {
    rva.checked_sub(base_rva).map(|delta| delta as usize)
}

#[cfg(test)]
mod tests {
    use iced_x86::{Decoder, DecoderOptions};

    use super::*;

    fn decode_one(bytes: &[u8]) -> Instruction {
        let mut decoder = Decoder::with_ip(64, bytes, 0x1000, DecoderOptions::NONE);
        decoder.decode()
    }

    #[test]
    fn immediate_operand_returns_none_for_memory_register_and_oob() {
        // cmp rax, qword ptr [rdi + 0x18]
        let cmp_mem = decode_one(&[0x48, 0x3B, 0x47, 0x18]);
        assert_eq!(immediate_operand(&cmp_mem, 0), None);
        assert_eq!(immediate_operand(&cmp_mem, 1), None);
        assert_eq!(immediate_operand(&cmp_mem, 2), None);

        // cmp rax, rdi
        let cmp_reg = decode_one(&[0x48, 0x39, 0xF8]);
        assert_eq!(immediate_operand(&cmp_reg, 1), None);
    }

    #[test]
    fn immediate_operand_extracts_signed_and_unsigned_immediates() {
        // cmp qword ptr [rdi + 0x18], -1 (Immediate8to64 -> u64::MAX)
        let cmp_imm8 = decode_one(&[0x48, 0x83, 0x7F, 0x18, 0xFF]);
        assert_eq!(immediate_operand(&cmp_imm8, 1), Some(u64::MAX));

        // imul rax, rcx, 0x220 (Immediate32to64)
        let imul_imm = decode_one(&[0x48, 0x69, 0xC1, 0x20, 0x02, 0x00, 0x00]);
        assert_eq!(immediate_operand(&imul_imm, 2), Some(0x220));
    }

    #[test]
    fn checked_rva_arithmetic_handles_boundaries() {
        assert_eq!(checked_rva_add(0x1000, 0x18), Some(0x1018));
        assert_eq!(checked_rva_add(u32::MAX, 1), None);
        assert_eq!(checked_rva_add(u32::MAX - 7, 8), None);

        assert_eq!(checked_rva_add_usize(0x1000, 0x20), Some(0x1020));
        assert_eq!(checked_rva_add_usize(u32::MAX - 4, 4), Some(u32::MAX));
        assert_eq!(checked_rva_add_usize(u32::MAX - 4, 5), None);
        #[cfg(target_pointer_width = "64")]
        assert_eq!(checked_rva_add_usize(0, (u32::MAX as usize) + 1), None);

        assert_eq!(checked_rva_sub(0x1020, 0x1000), Some(0x20));
        assert_eq!(checked_rva_sub(0x0FFF, 0x1000), None);
    }
}
