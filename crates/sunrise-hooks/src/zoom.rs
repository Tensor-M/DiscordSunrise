use iced_x86::{Decoder, DecoderOptions, Instruction, Mnemonic, OpKind, Register};
use memchr::memmem;
use sunrise_abi::{LocatorTable, RVA_ZOOMED_SIZE};

use crate::chat_commands::single;
use crate::pe::PeImage;

/// `movzx eax, cl; cvtsi2ss xmm0, eax; mov eax, [rip+..]`
const START: [u8; 9] = [0x0F, 0xB6, 0xC1, 0xF3, 0x0F, 0x2A, 0xC0, 0x8B, 0x05];
const SIZE: usize = 0x23;

pub(crate) fn add_locators(pe: &PeImage, table: &mut LocatorTable) {
    let starts = memmem::find_iter(pe.text_bytes(), &START)
        .map(|at| pe.text.virtual_address + at as u32)
        .filter(|&rva| multiplies_by_a_thread_local(pe, rva));
    if let Some(rva) = single(starts) {
        table.rvas.insert(RVA_ZOOMED_SIZE.to_owned(), rva.into());
    }
}

/// Discord's function that takes a size and gives it back zoomed. The zoom is thread local.
fn multiplies_by_a_thread_local(pe: &PeImage, rva: u32) -> bool {
    let bytes = pe.slice_rva(rva, SIZE).unwrap_or_default();
    let code: Vec<Instruction> =
        Decoder::with_ip(64, bytes, u64::from(rva), DecoderOptions::NONE).into_iter().collect();
    let [_, _, _, block, slot, multiply, back] = &code[..] else {
        return false;
    };
    block.mnemonic() == Mnemonic::Mov
        && block.memory_segment() == Register::GS
        && block.memory_displacement64() == 0x58
        && slot.mnemonic() == Mnemonic::Mov
        && slot.memory_base() == block.op0_register()
        && multiply.mnemonic() == Mnemonic::Mulss
        && multiply.op0_register() == Register::XMM0
        && multiply.op1_kind() == OpKind::Memory
        && multiply.memory_base() == slot.op0_register()
        && back.mnemonic() == Mnemonic::Ret
}
