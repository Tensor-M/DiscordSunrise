use iced_x86::{Instruction, Mnemonic, OpKind, Register};
use sunrise_abi::{
    LocatorTable, OFF_MENU_ITEM_COLOR, OFF_MENU_ITEM_DISABLED, RVA_MENU_BUILD,
    RVA_MENU_ITEM_WITH_ICON, RVA_MENU_OPEN,
};

use crate::account_actions::{calls, code_at};
use crate::chat_commands::{call_target, decode, rdata_lea, single};
use crate::pe::PeImage;
use crate::solver::SectionIndex;

const MENU_VIEW: &[u8] = b"discord_desktop_workspace::nav::menus::MenuView";
const MENU_SCOPE: &[u8] =
    b"alloc::rcs::rc::Rc<core::cell::Cell<discord_desktop_workspace::nav::user_menu_build::Scope>>";

pub(crate) const RDATA_ANCHORS: &[&[u8]] = &[MENU_VIEW, MENU_SCOPE];

const BUILDER_SIZE: u64 = 0x38;
const BUILDER_ALIGN: u64 = 8;
const BUILDER_ARG: u64 = 7;
const ACTION_PROPS: u32 = 0x20;
const DANGER: u64 = 2;
const SETTERS_NEARBY: usize = 8;

pub(crate) fn add_locators(pe: &PeImage, index: &SectionIndex<'_>, table: &mut LocatorTable) {
    let [views, scopes] =
        index.rdata.functions_with_texts(pe, index.text, [MENU_VIEW, MENU_SCOPE]);
    let found = single(views.iter().filter_map(|&open| {
        let code = code_at(pe, open);
        let build = single(code.iter().filter_map(|instr| {
            let build = solve_build(pe, rdata_lea(pe, instr)?)?;
            scopes.contains(&build).then_some(build)
        }))?;
        takes_builder(&code).then_some((open, build))
    }));
    if let Some((open, build)) = found {
        table.rvas.insert(RVA_MENU_OPEN.to_owned(), open.into());
        table.rvas.insert(RVA_MENU_BUILD.to_owned(), build.into());
    }
    let looks = table.rva(RVA_MENU_ITEM_WITH_ICON).and_then(|rva| solve_looks(pe, rva as u32));
    if let Some((color, disabled)) = looks {
        table.struct_offsets.insert(OFF_MENU_ITEM_COLOR.to_owned(), color);
        table.struct_offsets.insert(OFF_MENU_ITEM_DISABLED.to_owned(), disabled);
    }
}

fn solve_build(pe: &PeImage, vtable: u32) -> Option<u32> {
    let word = |at: u32| pe.read_u64_rva(vtable.checked_add(at * 8)?);
    if word(1)? != BUILDER_SIZE || word(2)? != BUILDER_ALIGN {
        return None;
    }
    let builds = |at: u32| calls(&code_at(pe, pe.va_to_rva(word(at)?)?)).next();
    let build = builds(3)?;
    (builds(4)? == build && builds(5)? == build).then_some(build)
}

fn takes_builder(code: &[Instruction]) -> bool {
    let Some(builder) = stack_arg(code, BUILDER_ARG) else {
        return false;
    };
    code.windows(2).any(|pair| {
        let (load, test) = (&pair[0], &pair[1]);
        load.mnemonic() == Mnemonic::Mov
            && load.op1_kind() == OpKind::Memory
            && load.memory_base() == Register::RBP
            && load.memory_displacement64() == builder
            && test.mnemonic() == Mnemonic::Cmp
            && test.op0_kind() == OpKind::Memory
            && test.memory_base() == load.op0_register()
            && test.memory_displacement64() == 0
            && test.op1_kind() != OpKind::Register
            && test.immediate(1) == 0
    })
}

fn stack_arg(code: &[Instruction], number: u64) -> Option<u64> {
    let pushed = code.iter().take_while(|instr| instr.mnemonic() == Mnemonic::Push).count();
    let [room, frame] = code.get(pushed..pushed + 2)? else {
        return None;
    };
    let is_frame = room.mnemonic() == Mnemonic::Sub
        && room.op0_register() == Register::RSP
        && frame.mnemonic() == Mnemonic::Lea
        && frame.op0_register() == Register::RBP
        && frame.memory_base() == Register::RSP;
    let above = pushed as u64 * 8 + room.immediate(1);
    is_frame.then(|| (above + number * 8).checked_sub(frame.memory_displacement64())).flatten()
}

fn solve_looks(pe: &PeImage, with_icon: u32) -> Option<(usize, usize)> {
    let mut nearby = Vec::new();
    let mut next = pe.find_function(with_icon)?.end_rva;
    for _ in 0..SETTERS_NEARBY {
        let Some(function) = pe.find_function(next) else {
            break;
        };
        nearby.push(decode(pe, function));
        next = function.end_rva;
    }
    let icon = code_at(pe, with_icon);
    let writes = |code: &[Instruction]| code.iter().position(is_item_write);
    let at = writes(&icon)?;
    let is_action = icon[..at].iter().any(|instr| {
        instr.mnemonic() == Mnemonic::Mov
            && instr.op0_register() == Register::EAX
            && instr.op1_kind() == OpKind::Immediate32
            && instr.immediate32() == ACTION_PROPS
    });
    let find = |fits: fn(&[Instruction]) -> bool| {
        single(nearby.iter().filter_map(|code| {
            let at = writes(code)?;
            let is_setter = call_target(code.iter().rev().find(|i| call_target(i).is_some())?)
                == icon.iter().rev().find_map(call_target);
            (is_setter && fits(&code[..=at])).then(|| {
                ACTION_PROPS as usize + code[at].memory_displacement64() as usize
            })
        }))
    };
    let color = find(|code| {
        let write = &code[code.len() - 1];
        write.op1_kind() == OpKind::Immediate8 && write.immediate(1) == DANGER
    })?;
    let disabled = find(|code| {
        let [.., flip, write] = code else {
            return false;
        };
        flip.mnemonic() == Mnemonic::Xor
            && flip.op0_register() == Register::R8L
            && flip.op1_kind() == OpKind::Immediate8
            && flip.immediate(1) == 1
            && write.op1_kind() == OpKind::Register
            && write.op1_register() == Register::R8L
    })?;
    (is_action && color != disabled).then_some((color, disabled))
}

fn is_item_write(instr: &Instruction) -> bool {
    instr.mnemonic() == Mnemonic::Mov
        && instr.op0_kind() == OpKind::Memory
        && instr.memory_base() == Register::RDX
        && instr.memory_index() == Register::RAX
}
