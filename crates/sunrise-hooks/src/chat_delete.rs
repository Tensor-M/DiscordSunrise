use iced_x86::{Code, Decoder, DecoderOptions, Instruction, Mnemonic, OpKind, Register};
use sunrise_abi::{
    LocatorTable, OFF_ACCOUNT_CLIENT, OFF_CHAT_HOVER_PAUSED, OFF_CHAT_HOVERED,
    OFF_CHAT_HOVERED_PAUSED, OFF_MAY_DELETE, OFF_MESSAGE_ACTION_DELETE, RVA_CHAT_ACCOUNT, RVA_MESSAGE_ACTION, RVA_MESSAGE_RIGHTS,
    RVA_USER_SETTINGS_DROP, RVA_USER_SETTINGS_READ,
};

use crate::account_actions::{calls, code_at};
use crate::chat_commands::{call_target, rdata_lea, single};
use crate::pe::PeImage;
use crate::solver::SectionIndex;

const MAX_ACTIONS: u32 = 32;
const MAX_CASE_LEN: usize = 24;
const MAX_HOVER_LEN: usize = 0x80;
const MAX_ARGUMENTS: usize = 8;
const LOCK_HEADER: u64 = 0x10;
const CELL_HEADER: usize = 0x18;
const RIGHTS_SIZE: usize = 0x17;

pub(crate) fn add_locators(pe: &PeImage, index: &SectionIndex<'_>, table: &mut LocatorTable) {
    let Some(found) = solve(pe, index, table) else {
        return;
    };
    for (key, rva) in [
        (RVA_CHAT_ACCOUNT, found.account),
        (RVA_MESSAGE_RIGHTS, found.rights),
    ] {
        table.rvas.insert(key.to_owned(), rva.into());
    }
    for (key, off) in [
        (OFF_MESSAGE_ACTION_DELETE, found.action),
        (OFF_MAY_DELETE, found.may_delete_off),
        (OFF_CHAT_HOVERED, found.hover.message_off),
        (OFF_CHAT_HOVERED_PAUSED, found.hover.paused_message_off),
        (OFF_CHAT_HOVER_PAUSED, found.hover.is_paused_off),
    ] {
        table.struct_offsets.insert(key.to_owned(), off);
    }
}

struct ChatDelete {
    action: usize,
    account: u32,
    rights: u32,
    may_delete_off: usize,
    hover: Hover,
}

struct Hover {
    is_paused_off: usize,
    paused_message_off: usize,
    message_off: usize,
}

fn solve(pe: &PeImage, index: &SectionIndex<'_>, table: &LocatorTable) -> Option<ChatDelete> {
    let rva = |key: &str| u32::try_from(table.rva(key)?).ok();
    let message_action = rva(RVA_MESSAGE_ACTION)?;
    let code = code_at(pe, message_action);
    let switch = code.iter().position(|instr| {
        instr.mnemonic() == Mnemonic::Jmp && instr.op0_kind() == OpKind::Register
    })?;
    let account = solve_account(
        pe,
        code[..switch].iter().rev().find_map(call_target)?,
        table.offset(OFF_ACCOUNT_CLIENT)?,
    )?;
    let cases = code[..switch].iter().rev().find_map(|instr| rdata_lea(pe, instr))?;
    let (action, skips_question) = solve_delete(pe, &code, cases)?;
    let lock = [rva(RVA_USER_SETTINGS_READ)?, rva(RVA_USER_SETTINGS_DROP)?];
    let (rights, skips_off) = solve_rights(pe, skips_question, lock)?;
    Some(ChatDelete {
        action,
        account,
        rights,
        may_delete_off: solve_may_delete(pe, rights, skips_off)?,
        hover: solve_hover(pe, index)?,
    })
}

fn solve_account(pe: &PeImage, client: u32, client_off: usize) -> Option<u32> {
    let code = code_at(pe, client);
    let [account, get_client] = calls(&code).collect::<Vec<_>>()[..] else {
        return None;
    };
    let client_off = u8::try_from(client_off).ok()?;
    (pe.slice_rva(get_client, 5)? == [0x48, 0x8D, 0x41, client_off, 0xC3]).then_some(account)
}

fn solve_delete(pe: &PeImage, code: &[Instruction], cases: u32) -> Option<(usize, u32)> {
    single((0..MAX_ACTIONS).filter_map(|action| {
        let case = cases.wrapping_add(pe.read_u32_rva(cases + action * 4)?);
        let at = code.iter().position(|instr| instr.ip() as u32 == case)?;
        let case = &code[at..(at + MAX_CASE_LEN).min(code.len())];
        let [no_question, shift, skip, ..] = case else {
            return None;
        };
        let is_delete = no_question.code() == Code::Mov_r8_imm8
            && no_question.op0_register() == Register::R9L
            && no_question.immediate(1) == 1
            && shift.mnemonic() == Mnemonic::Test
            && skip.mnemonic() == Mnemonic::Jne;
        let skips_question = calls(case).nth(1)?;
        is_delete.then_some((action as usize, skips_question))
    }))
}

fn solve_rights(pe: &PeImage, skips_question: u32, lock: [u32; 2]) -> Option<(u32, usize)> {
    let code = code_at(pe, skips_question);
    let called: Vec<usize> =
        (0..code.len()).filter(|&at| call_target(&code[at]).is_some()).collect();
    let [_, at, _] = *called.windows(3).find(|run| {
        [run[0], run[2]].map(|at| call_target(&code[at])) == lock.map(Some)
    })?
    else {
        return None;
    };
    let arguments = &code[at.saturating_sub(MAX_ARGUMENTS)..at];
    let skips_header = arguments.iter().any(|instr| {
        instr.mnemonic() == Mnemonic::Add
            && instr.op0_register() == Register::RDX
            && instr.immediate(1) == LOCK_HEADER
    });
    let rights = arguments.iter().rev().find(|instr| {
        instr.mnemonic() == Mnemonic::Lea && instr.op0_register() == Register::RCX
    })?;
    let read = code[at + 1..].iter().find(|instr| instr.mnemonic() != Mnemonic::Nop)?;
    let is_read = read.mnemonic() == Mnemonic::Mov
        && read.op0_kind() == OpKind::Register
        && read.op0_register().size() == 1
        && read.op1_kind() == OpKind::Memory
        && read.memory_base() == rights.memory_base();
    let off = read
        .memory_displacement64()
        .checked_sub(rights.memory_displacement64())? as usize;
    (skips_header && is_read && off < RIGHTS_SIZE).then(|| Some((call_target(&code[at])?, off)))?
}

fn solve_may_delete(pe: &PeImage, rights: u32, skips_off: usize) -> Option<usize> {
    let code = code_at(pe, rights);
    let is_on_stack = |instr: &Instruction| {
        instr.op0_kind() == OpKind::Register
            && instr.op1_kind() == OpKind::Memory
            && instr.memory_base() == Register::RSP
    };
    let is_answer = |instr: &Instruction| {
        instr.code() == Code::Mov_rm8_r8
            && instr.op0_kind() == OpKind::Memory
            && instr.memory_base() != Register::RSP
    };
    let skips = code.iter().position(|instr| {
        is_answer(instr) && instr.memory_displacement64() == skips_off as u64
    })?;
    let answer = code[skips].memory_base();
    let kept_in = code[skips].op1_register().full_register();
    let may_delete = code[..skips].iter().rev().find(|instr| {
        instr.mnemonic() == Mnemonic::Movzx
            && is_on_stack(instr)
            && instr.op0_register().full_register() == kept_in
    })?;
    single(code.windows(2).filter_map(|pair| {
        let is_same = is_on_stack(&pair[0])
            && pair[0].mnemonic() == Mnemonic::Mov
            && pair[0].memory_displacement64() == may_delete.memory_displacement64()
            && is_answer(&pair[1])
            && pair[1].memory_base() == answer
            && pair[1].op1_register().full_register() == pair[0].op0_register().full_register();
        is_same.then(|| pair[1].memory_displacement64() as usize)
    }))
    .filter(|&off| off < RIGHTS_SIZE)
}

fn solve_hover(pe: &PeImage, index: &SectionIndex<'_>) -> Option<Hover> {
    let hover = single(index.text.message_hover_sites().iter().copied())?;
    let code: Vec<Instruction> = Decoder::with_ip(
        64,
        pe.slice_rva(hover, MAX_HOVER_LEN)?,
        hover.into(),
        DecoderOptions::NONE,
    )
    .into_iter()
    .collect();
    let is_store = |instr: &Instruction| {
        instr.mnemonic() == Mnemonic::Mov
            && instr.op0_kind() == OpKind::Memory
            && instr.memory_base() == Register::RCX
            && instr.memory_size().size() == 8
    };
    let mut stores = code.windows(2).filter_map(|pair| {
        let off = pair[0].memory_displacement64();
        let keeps_message = is_store(&pair[0])
            && pair[0].op1_kind() == OpKind::Immediate32to64
            && pair[0].immediate(1) == 1
            && is_store(&pair[1])
            && pair[1].op1_kind() == OpKind::Register
            && pair[1].op1_register() == Register::RDX
            && pair[1].memory_displacement64() == off + 8;
        keeps_message.then_some(off as usize + CELL_HEADER)
    });
    let (paused_message_off, message_off) = (stores.next()?, stores.next()?);
    stores.next().is_none().then_some(Hover {
        is_paused_off: code[0].memory_displacement64() as usize + CELL_HEADER,
        paused_message_off,
        message_off,
    })
}
