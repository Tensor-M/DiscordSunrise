use iced_x86::{Instruction, Mnemonic, OpKind, Register};
use memchr::memmem;
use sunrise_abi::{LocatorTable, RVA_PROFILE_WIDTH, RVA_SIDEBAR_WIDTH};

use crate::chat_commands::{call_target, decode, rdata_lea, single};
use crate::pe::PeImage;
use crate::solver::{TextXrefIndex, lea_sites};

/// Only the workspace has the handle that resizes the sidebar.
const HANDLE_TEXT: &[u8] = b"DESKTOP_RESIZE_SIDEBAR";
const WIDTH_TYPE: &[u8] = b"::sidebar_resize::";
const MAX_TYPE_LEN: usize = 96;
const MAX_GETTER_LEN: u32 = 0xC0;
const NEAR: usize = 48;

pub(crate) fn add_locators(pe: &PeImage, xref_index: &TextXrefIndex, table: &mut LocatorTable) {
    let texts = memmem::find_iter(pe.rdata_bytes(), HANDLE_TEXT)
        .map(|at| pe.rdata.virtual_address + at as u32);
    let found = single(
        lea_sites(xref_index, texts)
            .into_iter()
            .filter_map(|(site, _)| pe.find_function(site))
            .filter_map(|workspace| find_widths(pe, &decode(pe, workspace))),
    );
    if let Some((sidebar, profile)) = found {
        table.rvas.insert(RVA_SIDEBAR_WIDTH.to_owned(), sidebar.into());
        table.rvas.insert(RVA_PROFILE_WIDTH.to_owned(), profile.into());
    }
}

/// The workspace asks for the width of the sidebar and gives a pointer to it to the profile.
fn find_widths(pe: &PeImage, code: &[Instruction]) -> Option<(u32, u32)> {
    code.iter().enumerate().find_map(|(at, instr)| {
        let sidebar = call_target(instr).filter(|&rva| returns_the_width(pe, rva))?;
        let after = &code[at + 1..code.len().min(at + NEAR)];
        let slot = after.iter().find(|instr| {
            matches!(instr.mnemonic(), Mnemonic::Movss | Mnemonic::Movd)
                && instr.op0_kind() == OpKind::Memory
                && instr.op1_register() == Register::XMM0
        })?;
        let given = after.iter().position(|instr| {
            instr.mnemonic() == Mnemonic::Lea
                && instr.op0_register() == Register::R9
                && instr.memory_base() == slot.memory_base()
                && instr.memory_displacement64() == slot.memory_displacement64()
        })?;
        let profile = after[given..].iter().find_map(call_target)?;
        Some((sidebar, profile))
    })
}

fn returns_the_width(pe: &PeImage, rva: u32) -> bool {
    let Some(f) = pe.find_function(rva).filter(|f| f.begin_rva == rva && f.len() <= MAX_GETTER_LEN) else {
        return false;
    };
    let code = decode(pe, f);
    let has_result = code.iter().any(|instr| {
        instr.mnemonic() == Mnemonic::Movss
            && instr.op0_register() == Register::XMM0
            && instr.op1_kind() == OpKind::Memory
    });
    has_result
        && code.iter().filter_map(|instr| rdata_lea(pe, instr)).any(|text| {
            pe.slice_rva(text, MAX_TYPE_LEN)
                .is_some_and(|text| memmem::find(text, WIDTH_TYPE).is_some())
        })
}
