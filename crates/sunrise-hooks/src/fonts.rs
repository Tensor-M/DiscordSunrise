use iced_x86::{Instruction, Mnemonic, OpKind, Register};
use sunrise_abi::{
    GLOBAL_TEXT_SYSTEM_METHODS, LocatorTable, OFF_FONTS_VERSION, RVA_ADD_FONTS, RVA_RESOLVE_FONT,
};

use crate::account_actions::{calls, code_at};
use crate::chat_commands::single;
use crate::pe::PeImage;
use crate::solver::SectionIndex;

const NOT_FOUND_TEXT: &[u8] = b"\x18failed to resolve font '";
const SYSTEM_FONT_TEXT: &[u8] = b".SystemUIFont";

pub(crate) const RDATA_ANCHORS: &[&[u8]] = &[NOT_FOUND_TEXT, SYSTEM_FONT_TEXT];

const METHOD_SIZE: u32 = 8;
const ADD_FONTS: u32 = 0x18;
const FONT_ID: u32 = 0x30;
const TEXT_SYSTEM_SIZE: std::ops::Range<u64> = 0x100..0x400;
const ADD_FONT_FILE: u64 = 0x38;
const CREATE_COLLECTION_FROM_FONT_SET: u64 = 0x128;
const ARC_HEADER: u64 = 0x10;
const START: usize = 40;

pub(crate) fn add_locators(pe: &PeImage, index: &SectionIndex<'_>, table: &mut LocatorTable) {
    let resolve = find_resolve_font(pe, index);
    let methods = find_text_system(pe, index);
    let (Some((resolve, version)), Some((methods, add_fonts))) = (resolve, methods) else {
        return;
    };
    for (key, rva) in [(RVA_RESOLVE_FONT, resolve), (RVA_ADD_FONTS, add_fonts)] {
        table.rvas.insert(key.to_owned(), rva.into());
    }
    table.globals.insert(GLOBAL_TEXT_SYSTEM_METHODS.to_owned(), methods.into());
    table.struct_offsets.insert(OFF_FONTS_VERSION.to_owned(), version);
}

fn callers(pe: &PeImage, index: &SectionIndex<'_>, rva: u32) -> Vec<u32> {
    index.text.direct_callers_batch(pe, &[rva]).remove(&rva).unwrap_or_default()
}

fn find_resolve_font(pe: &PeImage, index: &SectionIndex<'_>) -> Option<(u32, usize)> {
    let resolve = single(
        index
            .rdata
            .functions_with(pe, index.text, NOT_FOUND_TEXT)
            .into_iter()
            .flat_map(|gives_up| {
                callers(pe, index, gives_up).into_iter().filter(move |&rva| {
                    calls(&code_at(pe, rva)).filter(|&called| called == gives_up).count() >= 2
                })
            }),
    )?;
    let version = single(
        callers(pe, index, resolve)
            .into_iter()
            .filter_map(|rva| version_of_known_fonts(&code_at(pe, rva))),
    )?;
    Some((resolve, version))
}

fn version_of_known_fonts(code: &[Instruction]) -> Option<usize> {
    let load_from = |instr: &Instruction, base: Register| {
        (instr.mnemonic() == Mnemonic::Mov
            && instr.op0_kind() == OpKind::Register
            && instr.op1_kind() == OpKind::Memory
            && instr.memory_base() == base)
            .then(|| (instr.op0_register(), instr.memory_displacement64()))
    };
    let start = &code[..code.len().min(START)];
    start.windows(3).enumerate().find_map(|(at, loads)| {
        let (text_system, _) = load_from(&loads[0], Register::RCX)?;
        let (counter, version) = load_from(&loads[1], text_system)?;
        let (value, header) = load_from(&loads[2], counter)?;
        let is_compared = start[at + 3..].iter().any(|instr| {
            instr.mnemonic() == Mnemonic::Cmp
                && instr.op0_register() == value
                && instr.op1_kind() == OpKind::Memory
        });
        (is_compared && header == ARC_HEADER)
            .then(|| version.checked_sub(ARC_HEADER))
            .flatten()
            .map(|version| version as usize)
    })
}

fn find_text_system(pe: &PeImage, index: &SectionIndex<'_>) -> Option<(u32, u32)> {
    let places = index
        .rdata
        .functions_with(pe, index.text, SYSTEM_FONT_TEXT)
        .into_iter()
        .flat_map(|selects| callers(pe, index, selects))
        .flat_map(|caches| callers(pe, index, caches))
        .flat_map(|font_id| index.relocs.pointers_to(pe, font_id).iter().copied());
    single(places.filter_map(|place| {
        let methods = place.checked_sub(FONT_ID)?;
        let size = pe.read_u64_rva(methods + METHOD_SIZE)?;
        let align = pe.read_u64_rva(methods + 2 * METHOD_SIZE)?;
        if !TEXT_SYSTEM_SIZE.contains(&size) || align != u64::from(METHOD_SIZE) {
            return None;
        }
        let add_fonts = pe.va_to_rva(pe.read_u64_rva(methods + ADD_FONTS)?)?;
        let code = code_at(pe, add_fonts);
        let calls_method = |offset: u64| {
            code.iter().any(|instr| {
                instr.op0_kind() == OpKind::Register
                    && instr.op1_kind() == OpKind::Memory
                    && instr.memory_base() != Register::RBP
                    && instr.memory_displacement64() == offset
            })
        };
        [ADD_FONT_FILE, CREATE_COLLECTION_FROM_FONT_SET]
            .into_iter()
            .all(calls_method)
            .then_some((methods, add_fonts))
    }))
}
