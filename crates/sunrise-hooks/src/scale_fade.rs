use iced_x86::{Instruction, Mnemonic, OpKind, Register};
use sunrise_abi::{LocatorTable, RVA_MANA_SCALE_FADE};

use crate::account_actions::code_at;
use crate::chat_commands::{call_target, single};
use crate::pe::PeImage;
use crate::solver::{SectionIndex, find_direct_callers_batch};

const NAME: &[u8] = b"mana_gpui::components::motion::effects::ScaleFade";
const PROPS_SIZE: u64 = 0x90;
const WRITTEN: [u64; 7] = [0x38, 0x78, 0x7C, 0x80, 0x8C, 0x8D, 0x8F];
const MAX_BEFORE_CALL: usize = 40;

pub(crate) const RDATA_ANCHORS: &[&[u8]] = &[NAME];

pub(crate) fn add_locators(pe: &PeImage, index: &SectionIndex<'_>, table: &mut LocatorTable) {
    let [named] = index.rdata.functions_with_texts(pe, index.text, [NAME]);
    let new = single(named.into_iter().filter(|&rva| takes_props(&code_at(pe, rva))));
    let Some(new) = new else {
        return;
    };
    let callers = find_direct_callers_batch(pe, index.text, &[new]);
    let is_known = callers
        .values()
        .flatten()
        .any(|&caller| fills_props(&code_at(pe, caller), new));
    if is_known {
        table.rvas.insert(RVA_MANA_SCALE_FADE.to_owned(), new.into());
    }
}

fn takes_props(code: &[Instruction]) -> bool {
    let first_call = code.iter().position(|instr| call_target(instr).is_some());
    first_call.is_some_and(|call| {
        code[..call].iter().any(|instr| {
            instr.mnemonic() == Mnemonic::Mov
                && instr.op0_register() == Register::R8D
                && instr.op1_kind() == OpKind::Immediate32
                && instr.immediate(1) == PROPS_SIZE
        })
    })
}

fn fills_props(code: &[Instruction], new: u32) -> bool {
    code.iter().enumerate().any(|(at, instr)| {
        if call_target(instr) != Some(new) {
            return false;
        }
        let before = &code[at.saturating_sub(MAX_BEFORE_CALL)..at];
        let props = before.iter().rev().find(|instr| {
            instr.mnemonic() == Mnemonic::Lea && instr.op0_register() == Register::RDX
        });
        props.is_some_and(|props| {
            WRITTEN.iter().all(|off| {
                before.iter().any(|instr| {
                    instr.op0_kind() == OpKind::Memory
                        && instr.memory_base() == props.memory_base()
                        && instr.memory_displacement64()
                            == props.memory_displacement64().wrapping_add(*off)
                })
            })
        })
    })
}
