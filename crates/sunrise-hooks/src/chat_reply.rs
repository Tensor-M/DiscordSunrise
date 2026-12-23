use iced_x86::{Decoder, DecoderOptions, Instruction, Mnemonic, OpKind, Register};
use memchr::memmem;
use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};

use crate::chat_commands::{call_target, decode, rdata_lea, single};
use crate::pe::{PeImage, RuntimeFunction};
use crate::solver::{find_direct_callers_batch, lea_sites};

const EDIT_LAST: &str = "chat::EditLastMessage";
const DISPATCHED: [&str; 3] = [
    "focus_jump_section::JumpNext",
    "focus_jump_section::JumpPrev",
    "selectable::CopySelection",
];
const MESSAGE_ACTIONS: &[u8] = b"message-actions";
const REPLY_BAR: &[u8] = b"reply-bar-host";
const NO_REPLY: u64 = u64::MAX;
const PRIVATE_CHANNELS: u64 = 0x4000A;
const SEND_IN_THREADS: u64 = 0x40_0000_0800;
const ACTION_TYPE_OFF: u32 = 0x18;
const ACTION_NAME_OFF: u32 = 0x30;
const ARC_HEADER: usize = 0x10;
const CHUNK: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ChatReply {
    pub dispatch_action: u32,
    pub edit_last_action: u32,
    pub edit_last: u32,
    pub message_action: u32,
    pub cancel: u32,
    pub items: ChatItems,
    pub state_off: usize,
    pub reply_off: usize,
    pub type_off: usize,
    pub flags_off: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ChatItems {
    pub items_off: usize,
    pub list_off: usize,
    pub id_off: usize,
    pub message_off: usize,
}

pub(crate) fn solve_chat_reply(pe: &PeImage, entity: u32) -> Option<ChatReply> {
    let names: Vec<&str> = [EDIT_LAST].into_iter().chain(DISPATCHED).collect();
    let actions = find_actions(pe, &names);
    let edit_last_action = actions.get(EDIT_LAST)?.iter().min().copied()?;
    let (message_action, lookup) = solve_message_action(pe)?;
    let (state_off, reply_off) = solve_reply_state(pe, lookup)?;
    let (type_off, flags_off) = solve_message_fields(pe)?;
    Some(ChatReply {
        dispatch_action: solve_dispatch(pe, &actions)?,
        edit_last_action,
        edit_last: solve_listener(pe, edit_last_action)?,
        message_action,
        cancel: solve_cancel(pe)?,
        items: solve_items(pe, lookup, entity)?,
        state_off,
        reply_off,
        type_off,
        flags_off,
    })
}

fn is_action(pe: &PeImage, action: u32) -> bool {
    let word = |at: u32| pe.read_u64_rva(action + at * 8);
    (word(0), word(1), word(2)) == (Some(0), Some(0), Some(1))
}

fn find_actions<'a>(pe: &PeImage, names: &[&'a str]) -> FxHashMap<&'a str, Vec<u32>> {
    let rdata = pe.rdata_bytes();
    let rdata_rva = pe.rdata.virtual_address;
    let texts: FxHashMap<u32, &'a str> = names
        .par_iter()
        .flat_map_iter(|&name| {
            memmem::find_iter(rdata, name.as_bytes()).map(move |at| (rdata_rva + at as u32, name))
        })
        .collect();
    let getters: FxHashMap<u64, &'a str> = lea_sites(pe, |target| texts.contains_key(&target))
        .into_iter()
        .filter_map(|(site, target)| {
            let name = texts[&target];
            let [0x48, 0x8D, 0x05, _, _, _, _, 0xBA, len @ .., 0xC3] = pe.slice_rva(site, 13)?
            else {
                return None;
            };
            let len = u32::from_le_bytes(len.try_into().ok()?);
            (len as usize == name.len()).then_some((pe.image_base + u64::from(site), name))
        })
        .collect();
    let found: Vec<(&'a str, u32)> = rdata
        .par_chunks_exact(8)
        .enumerate()
        .filter_map(|(at, word)| {
            let name = getters.get(&u64::from_le_bytes(word.try_into().ok()?))?;
            let action = (rdata_rva + at as u32 * 8).checked_sub(ACTION_NAME_OFF)?;
            is_action(pe, action).then_some((*name, action))
        })
        .collect();
    let mut actions: FxHashMap<&'a str, Vec<u32>> = FxHashMap::default();
    for (name, action) in found {
        actions.entry(name).or_default().push(action);
    }
    actions
}

fn solve_dispatch(pe: &PeImage, actions: &FxHashMap<&str, Vec<u32>>) -> Option<u32> {
    let dispatched: FxHashSet<u32> = DISPATCHED
        .iter()
        .filter_map(|name| actions.get(name))
        .flatten()
        .copied()
        .collect();
    let calls: Vec<u32> = lea_sites(pe, |target| dispatched.contains(&target))
        .into_iter()
        .filter_map(|(site, _)| {
            let code = pe.slice_rva(site, 32)?;
            let mut code =
                Decoder::with_ip(64, code, site.into(), DecoderOptions::NONE).into_iter();
            let (load, boxed, call) = (code.next()?, code.next()?, code.next()?);
            let is_dispatch = load.op0_register() == Register::R8
                && boxed.mnemonic() == Mnemonic::Mov
                && boxed.op0_register() == Register::EDX
                && boxed.op1_kind() == OpKind::Immediate32
                && boxed.immediate(1) == 1;
            call_target(&call).filter(|_| is_dispatch)
        })
        .collect();
    single(calls.iter().copied()).filter(|_| calls.len() >= 2)
}

fn solve_listener(pe: &PeImage, action: u32) -> Option<u32> {
    let get_type = pe.va_to_rva(pe.read_u64_rva(action + ACTION_TYPE_OFF)?)?;
    let code = pe.slice_rva(get_type, 16)?;
    let action_type = Decoder::with_ip(64, code, get_type.into(), DecoderOptions::NONE)
        .into_iter()
        .take(3)
        .find(|instr| instr.mnemonic() == Mnemonic::Movups && instr.is_ip_rel_memory_operand())?;
    let action_type = pe.slice_rva(action_type.ip_rel_memory_address() as u32, 16)?;
    let listeners: FxHashSet<u32> = compare_sites(pe, action_type)
        .into_iter()
        .filter_map(|site| pe.find_function(site))
        .flat_map(|f| decode(pe, f))
        .filter_map(|instr| closure_call(pe, rdata_lea(pe, &instr)?))
        .collect();
    single(listeners.into_iter()).filter(|&rva| {
        pe.find_function(rva).is_some_and(|f| {
            f.begin_rva == rva && decode(pe, f).iter().filter_map(call_target).count() >= 3
        })
    })
}

pub(crate) fn compare_sites(pe: &PeImage, wanted: &[u8]) -> Vec<u32> {
    const PCMPEQB: [u8; 4] = [0x66, 0x0F, 0x74, 0x05];
    let text = pe.text_bytes();
    let text_rva = pe.text.virtual_address;
    (0..text.len().div_ceil(CHUNK))
        .into_par_iter()
        .flat_map_iter(|chunk| {
            let start = chunk * CHUNK;
            let end = (start + CHUNK + PCMPEQB.len() - 1).min(text.len());
            memmem::find_iter(&text[start..end], &PCMPEQB)
                .filter_map(|at| {
                    let site = text_rva + (start + at) as u32;
                    let next = site + 8;
                    let target = next.wrapping_add(pe.read_u32_rva(site + 4)?);
                    let is_wanted = pe.rdata.contains_rva(target)
                        && pe.slice_rva(target, wanted.len()) == Some(wanted);
                    is_wanted.then_some(site)
                })
                .collect::<Vec<_>>()
        })
        .collect()
}

fn closure_call(pe: &PeImage, closure: u32) -> Option<u32> {
    let is_closure = closure % 8 == 0
        && pe.read_u64_rva(closure)? == 0
        && pe.read_u64_rva(closure + 8)? < 0x1000
        && pe.read_u64_rva(closure + 16)? == 8;
    let call = pe.va_to_rva(pe.read_u64_rva(closure + 24)?)?;
    (is_closure && pe.text.contains_rva(call)).then_some(call)
}

pub(crate) fn functions_with_text(pe: &PeImage, text: &[u8]) -> FxHashSet<u32> {
    let rdata_rva = pe.rdata.virtual_address;
    let texts: FxHashSet<u32> = memmem::find_iter(pe.rdata_bytes(), text)
        .map(|at| rdata_rva + at as u32)
        .collect();
    lea_sites(pe, |target| texts.contains(&target))
        .into_iter()
        .filter_map(|(site, _)| Some(pe.find_function(site)?.begin_rva))
        .collect()
}

fn solve_message_action(pe: &PeImage) -> Option<(u32, u32)> {
    single(
        functions_with_text(pe, MESSAGE_ACTIONS)
            .into_iter()
            .filter_map(|rva| match_message_action(pe, pe.find_function(rva)?)),
    )
}

fn solve_cancel(pe: &PeImage) -> Option<u32> {
    let bar = single(functions_with_text(pe, REPLY_BAR).into_iter())?;
    let clicks = decode(pe, pe.find_function(bar)?)
        .into_iter()
        .filter(|instr| instr.mnemonic() == Mnemonic::Lea && instr.is_ip_rel_memory_operand())
        .filter_map(|instr| pe.find_function(instr.ip_rel_memory_address() as u32));
    single(clicks.filter(|&f| {
        decode(pe, f).iter().take(12).any(|instr| {
            instr.mnemonic() == Mnemonic::Mov
                && instr.op0_kind() == OpKind::Memory
                && instr.memory_base() == Register::RSP
                && instr.op1_kind() == OpKind::Immediate32to64
                && instr.immediate(1) == NO_REPLY
        })
    }))
    .map(|f| f.begin_rva)
}

fn match_message_action(pe: &PeImage, f: RuntimeFunction) -> Option<(u32, u32)> {
    let code = decode(pe, f);
    let switch = code.iter().position(|instr| {
        instr.mnemonic() == Mnemonic::Jmp && instr.op0_kind() == OpKind::Register
    })?;
    let table = code[switch.saturating_sub(6)..switch]
        .iter()
        .find_map(|instr| rdata_lea(pe, instr))?;
    let reply = table.wrapping_add(pe.read_u32_rva(table)?);
    let at = code.iter().position(|instr| instr.ip() as u32 == reply)?;
    let reply = &code[at..(at + 50).min(code.len())];
    let checks_channel = reply.iter().any(|instr| {
        instr.mnemonic() == Mnemonic::Mov
            && instr.op1_kind() == OpKind::Immediate32
            && instr.immediate(1) == PRIVATE_CHANNELS
    });
    Some((f.begin_rva, reply.iter().find_map(call_target)?)).filter(|_| checks_channel)
}

fn is_load(instr: &Instruction, to: Register, from: Register) -> bool {
    instr.mnemonic() == Mnemonic::Mov
        && instr.op0_kind() == OpKind::Register
        && instr.op0_register() == to
        && instr.op1_kind() == OpKind::Memory
        && instr.memory_base() == from
        && instr.memory_index() == Register::None
}

fn solve_items(pe: &PeImage, lookup: u32, entity: u32) -> Option<ChatItems> {
    let code = decode(pe, pe.find_function(lookup)?);
    let items_off = code
        .iter()
        .find(|instr| is_load(instr, Register::EDX, Register::RDX))?
        .memory_displacement64();
    let calls: Vec<u32> = code.iter().filter_map(call_target).take(2).collect();
    let [first, list] = calls[..] else {
        return None;
    };
    let get_list = pe.slice_rva(list, 9)?;
    let get_list: Vec<Instruction> =
        Decoder::with_ip(64, get_list, list.into(), DecoderOptions::NONE)
            .into_iter()
            .collect();
    let [rows, len, leave] = get_list[..] else {
        return None;
    };
    let list_off = rows.memory_displacement64();
    let is_list = is_load(&rows, Register::RAX, Register::RCX)
        && is_load(&len, Register::RDX, Register::RCX)
        && len.memory_displacement64() == list_off + 8
        && leave.mnemonic() == Mnemonic::Ret;
    let same_id = code.iter().find(|instr| {
        instr.mnemonic() == Mnemonic::Cmp
            && instr.op0_kind() == OpKind::Memory
            && instr.op1_kind() == OpKind::Register
            && instr.op1_register().size() == 8
    })?;
    let item = same_id.memory_base();
    let message = code.windows(2).find(|pair| {
        is_load(&pair[0], Register::RDX, item)
            && pair[1].mnemonic() == Mnemonic::Add
            && pair[1].op0_register() == Register::RDX
            && pair[1].immediate(1) == ARC_HEADER as u64
    })?;
    (first == entity && is_list).then_some(ChatItems {
        items_off: items_off as usize,
        list_off: list_off as usize,
        id_off: same_id.memory_displacement64() as usize,
        message_off: message[0].memory_displacement64() as usize,
    })
}

fn solve_reply_state(pe: &PeImage, lookup: u32) -> Option<(usize, usize)> {
    let callers: FxHashSet<u32> = find_direct_callers_batch(pe, &[lookup])
        .into_values()
        .flatten()
        .collect();
    single(callers.into_iter().filter_map(|rva| {
        let code = decode(pe, pe.find_function(rva)?);
        let takes = |arg: Register| {
            code.iter().take(16).any(|instr| {
                instr.mnemonic() == Mnemonic::Mov
                    && instr.op0_kind() == OpKind::Register
                    && instr.op1_kind() == OpKind::Register
                    && instr.op1_register() == arg
            })
        };
        if !takes(Register::R8D) || !takes(Register::R9D) {
            return None;
        }
        let at = code.windows(2).position(|pair| {
            let is_store = |instr: &Instruction| {
                instr.mnemonic() == Mnemonic::Mov
                    && instr.op0_kind() == OpKind::Memory
                    && instr.memory_base() == pair[0].memory_base()
            };
            is_store(&pair[0])
                && is_store(&pair[1])
                && pair[0].op1_kind() == OpKind::Immediate32to64
                && pair[0].immediate(1) == 1
                && pair[1].op1_kind() == OpKind::Register
                && pair[1].memory_displacement64() == pair[0].memory_displacement64() + 8
        })?;
        let state = code[at.saturating_sub(6)..at].iter().rev().find(|instr| {
            instr.mnemonic() == Mnemonic::Mov
                && instr.op0_kind() == OpKind::Register
                && instr.op0_register() == code[at].memory_base()
                && instr.op1_kind() == OpKind::Memory
        })?;
        Some((
            state.memory_displacement64() as usize,
            code[at].memory_displacement64() as usize,
        ))
    }))
}

fn solve_message_fields(pe: &PeImage) -> Option<(usize, usize)> {
    let text_rva = pe.text.virtual_address;
    let functions: FxHashSet<u32> =
        memmem::find_iter(pe.text_bytes(), &SEND_IN_THREADS.to_le_bytes())
            .filter_map(|at| Some(pe.find_function(text_rva + at as u32)?.begin_rva))
            .collect();
    single(functions.into_iter().filter_map(|rva| {
        let code = decode(pe, pe.find_function(rva)?);
        let message_type = code.windows(3).find(|run| {
            run[0].mnemonic() == Mnemonic::Movzx
                && run[0].op1_kind() == OpKind::Memory
                && run[0].memory_size().size() == 1
                && run[1].mnemonic() == Mnemonic::Cmp
                && run[1].op0_register().full_register() == run[0].op0_register().full_register()
                && run[2].mnemonic() == Mnemonic::Ja
        })?;
        let flags = code.iter().find(|instr| {
            instr.mnemonic() == Mnemonic::Test
                && instr.op0_kind() == OpKind::Memory
                && instr.memory_base() == message_type[0].memory_base()
                && instr.memory_size().size() == 1
                && instr.immediate(1) == 0x40
        })?;
        Some((
            message_type[0].memory_displacement64() as usize,
            flags.memory_displacement64() as usize,
        ))
    }))
}
