use iced_x86::{Instruction, Mnemonic, OpKind, Register};
use sunrise_abi::{
    LocatorTable, OFF_MENU_TRANSLATE_MESSAGE, OFF_MESSAGE_TEXT_LEN, RVA_CAN_TRANSLATE,
    RVA_MENU_TRANSLATE_CLICK,
};

use crate::chat_commands::{call_target, decode, rdata_lea, single};
use crate::pe::PeImage;
use crate::solver::SectionIndex;

const REVERT_ID: &[u8] = b"revert-translation";
const REVERT_KEY: &[u8] = b"AI_TRANSLATE_REVERT";
const CLICK_SIZE: u64 = 0x20;
const CLOSURE_CALL: u32 = 0x28;
const LANGUAGE_CODE_AND_NAME: [u64; 3] = [0, 0x10, 0x18];

pub(crate) const RDATA_ANCHORS: &[&[u8]] = &[REVERT_ID, REVERT_KEY];

pub(crate) fn add_menu_translate_locators(
    pe: &PeImage,
    index: &SectionIndex<'_>,
    table: &mut LocatorTable,
) {
    let Some(found) = solve(pe, index) else {
        return;
    };
    for (key, rva) in [
        (RVA_CAN_TRANSLATE, found.can_translate),
        (RVA_MENU_TRANSLATE_CLICK, found.click),
    ] {
        table.rvas.insert(key.to_owned(), rva.into());
    }
    for (key, off) in [
        (OFF_MESSAGE_TEXT_LEN, found.text_len_off),
        (OFF_MENU_TRANSLATE_MESSAGE, found.message_off),
    ] {
        table.struct_offsets.insert(key.to_owned(), off);
    }
}

struct MenuTranslate {
    can_translate: u32,
    click: u32,
    text_len_off: usize,
    message_off: usize,
}

fn solve(pe: &PeImage, index: &SectionIndex<'_>) -> Option<MenuTranslate> {
    let [with_id, with_key] = index
        .rdata
        .functions_with_texts(pe, index.text, [REVERT_ID, REVERT_KEY]);
    let item = single(with_id.intersection(&with_key).copied())?;
    let code = decode(pe, pe.find_function(item)?);
    let mut calls = (0..code.len()).filter(|&at| call_target(&code[at]).is_some());
    let (first, second) = (calls.next()?, calls.next()?);
    let can_translate = call_target(&code[first])?;
    let click = single(code.iter().filter_map(|instr| click_call(pe, rdata_lea(pe, instr)?)))?;
    takes_language(pe, click)?;
    Some(MenuTranslate {
        can_translate,
        click,
        text_len_off: solve_text_len(pe, can_translate)?,
        message_off: solve_message(&code, first, second)?,
    })
}

fn click_call(pe: &PeImage, closure: u32) -> Option<u32> {
    let is_click = closure % 8 == 0
        && pe.read_u64_rva(closure + 8)? == CLICK_SIZE
        && pe.read_u64_rva(closure + 16)? == 8;
    let call = pe.va_to_rva(pe.read_u64_rva(closure + CLOSURE_CALL)?)?;
    (is_click && pe.text.contains_rva(call)).then_some(call)
}

fn loaded_from(instr: &Instruction) -> Option<(Register, Register)> {
    (instr.mnemonic() == Mnemonic::Mov
        && instr.op0_kind() == OpKind::Register
        && instr.op1_kind() == OpKind::Memory)
        .then(|| (instr.op0_register(), instr.memory_base()))
}

fn takes_language(pe: &PeImage, click: u32) -> Option<()> {
    let code = decode(pe, pe.find_function(click)?);
    let kept = code.iter().find(|instr| {
        instr.mnemonic() == Mnemonic::Mov
            && instr.op0_kind() == OpKind::Register
            && instr.op1_kind() == OpKind::Register
            && instr.op1_register() == Register::RDX
    })?;
    let language = kept.op0_register();
    let read = code
        .iter()
        .filter(|instr| loaded_from(instr).is_some_and(|(_, from)| from == language))
        .map(Instruction::memory_displacement64);
    read.take(LANGUAGE_CODE_AND_NAME.len()).eq(LANGUAGE_CODE_AND_NAME).then_some(())
}

fn solve_text_len(pe: &PeImage, can_translate: u32) -> Option<usize> {
    let code = decode(pe, pe.find_function(can_translate)?);
    let loads = code.windows(2).find(|pair| {
        loaded_from(&pair[0]) == Some((Register::RCX, Register::RDX))
            && loaded_from(&pair[1]) == Some((Register::RDX, Register::RDX))
    })?;
    let [text, len] = [&loads[0], &loads[1]].map(|load| load.memory_displacement64());
    (len == text + 8).then_some(len as usize)
}

fn solve_message(code: &[Instruction], first: usize, second: usize) -> Option<usize> {
    let id = code[first..second].iter().rev().find(|instr| {
        instr.mnemonic() == Mnemonic::Mov
            && instr.op0_register() == Register::RDX
            && instr.op1_kind() == OpKind::Register
    })?;
    let id = id.op1_register();
    let is_loaded = code[first..second]
        .iter()
        .any(|instr| loaded_from(instr).is_some_and(|(to, _)| to == id));
    let kept = code[second..].iter().find(|instr| {
        instr.mnemonic() == Mnemonic::Mov
            && instr.op0_kind() == OpKind::Memory
            && instr.op1_kind() == OpKind::Register
            && instr.op1_register() == id
    })?;
    let off = kept.memory_displacement64();
    (is_loaded && off < CLICK_SIZE).then_some(off as usize)
}
