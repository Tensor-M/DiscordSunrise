use iced_x86::{Decoder, DecoderOptions, Instruction, Mnemonic, OpKind, Register};
use memchr::memmem;
use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};

use crate::chat_commands::{call_target, decode, rdata_lea, single};
use crate::pe::{PeImage, RuntimeFunction};
use crate::solver::{TextXrefIndex, find_direct_callers_batch, lea_sites};

const EDIT_LAST: &str = "chat::EditLastMessage";
const ESCAPE_CHANNELS: &str = "chat::EscapeChannels";
const DISPATCHED: [&str; 3] = [
    "focus_jump_section::JumpNext",
    "focus_jump_section::JumpPrev",
    "selectable::CopySelection",
];
const MESSAGE_ACTIONS: &[u8] = b"message-actions";
const REPLY_BAR: &[u8] = b"reply-bar-host";
const WORKSPACE_CHATS: &[u8] = b"the app makes the workspace with chat's pane views";
const CHAT_IN_SLOT: &[u8] = b"a workspace pane slot holds a ChatPaneView";
const NO_REPLY: u64 = u64::MAX;
const PRIVATE_CHANNELS: u64 = 0x4000A;
const SEND_IN_THREADS: u64 = 0x40_0000_0800;
const ACTION_TYPE_OFF: u32 = 0x18;
const ACTION_NAME_OFF: u32 = 0x30;
const ARC_HEADER: usize = 0x10;
pub(crate) const PCMPEQB: [u8; 4] = [0x66, 0x0F, 0x74, 0x05];
const MOVUPS: [u8; 3] = [0x0F, 0x10, 0x05];
const MAX_DEPTH: usize = 14;
const MAX_KNOWN: usize = 4000;
const MAX_STEP_LEN: u32 = 0x1000;
const CHUNK: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ChatReply {
    pub dispatch_action: u32,
    pub edit_last_action: u32,
    pub edit_last: u32,
    pub message_action: u32,
    pub cancel: u32,
    pub jump: u32,
    pub scroll: u32,
    pub focus_off: usize,
    pub layer_open: u32,
    pub escape_action: u32,
    pub escape: u32,
    pub workspace_chats: u32,
    pub chat_in_slot: u32,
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

pub(crate) fn solve_chat_reply(
    pe: &PeImage,
    xref_index: &TextXrefIndex,
    entity: u32,
) -> Option<ChatReply> {
    let names: Vec<&str> = [EDIT_LAST, ESCAPE_CHANNELS]
        .into_iter()
        .chain(DISPATCHED)
        .collect();
    let actions = find_actions(pe, xref_index, &names);
    let action = |name: &str| actions.get(name)?.iter().min().copied();
    let edit_last_action = action(EDIT_LAST)?;
    let escape_action = action(ESCAPE_CHANNELS)?;
    let [message_actions, reply_bar, workspace_chats, chat_in_slot] = functions_with_texts(
        pe,
        xref_index,
        [MESSAGE_ACTIONS, REPLY_BAR, WORKSPACE_CHATS, CHAT_IN_SLOT],
    );
    let workspace_chats = workspace_chats.into_iter().min()?;
    let chat_in_slot = single(chat_in_slot.into_iter())?;
    let handler = solve_workspace_handler(pe, xref_index, escape_action)?;
    let (jump, cancel) = solve_reply_bar(pe, single(reply_bar.into_iter())?)?;
    let (message_action, lookup) = solve_message_action(pe, message_actions)?;
    let (state_off, reply_off) = solve_reply_state(pe, xref_index, lookup)?;
    let (type_off, flags_off) = solve_message_fields(pe)?;
    let chat_functions = functions_with_offset(pe, state_off)?;
    let (scroll, focus_off) = solve_scroll(pe, &chat_functions)?;
    let layer_open = solve_layer_open(pe, &chat_functions, focus_off)?;
    Some(ChatReply {
        dispatch_action: solve_dispatch(pe, xref_index, &actions)?,
        edit_last_action,
        edit_last: solve_listener(pe, edit_last_action)?,
        message_action,
        cancel,
        jump,
        scroll,
        focus_off,
        layer_open,
        escape_action,
        escape: find_caller_below(pe, handler, [workspace_chats, chat_in_slot])?,
        workspace_chats,
        chat_in_slot,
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

fn find_actions<'a>(
    pe: &PeImage,
    xref_index: &TextXrefIndex,
    names: &[&'a str],
) -> FxHashMap<&'a str, Vec<u32>> {
    let rdata = pe.rdata_bytes();
    let rdata_rva = pe.rdata.virtual_address;
    let texts: FxHashMap<u32, &'a str> = names
        .par_iter()
        .flat_map_iter(|&name| {
            memmem::find_iter(rdata, name.as_bytes()).map(move |at| (rdata_rva + at as u32, name))
        })
        .collect();
    let getters: FxHashMap<u64, &'a str> = lea_sites(xref_index, texts.keys().copied())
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

fn solve_dispatch(
    pe: &PeImage,
    xref_index: &TextXrefIndex,
    actions: &FxHashMap<&str, Vec<u32>>,
) -> Option<u32> {
    let dispatched: FxHashSet<u32> = DISPATCHED
        .iter()
        .filter_map(|name| actions.get(name))
        .flatten()
        .copied()
        .collect();
    let calls: Vec<u32> = lea_sites(xref_index, dispatched.iter().copied())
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

fn action_type(pe: &PeImage, action: u32) -> Option<&[u8]> {
    let get_type = pe.va_to_rva(pe.read_u64_rva(action + ACTION_TYPE_OFF)?)?;
    let code = pe.slice_rva(get_type, 16)?;
    let load = Decoder::with_ip(64, code, get_type.into(), DecoderOptions::NONE)
        .into_iter()
        .take(3)
        .find(|instr| instr.mnemonic() == Mnemonic::Movups && instr.is_ip_rel_memory_operand())?;
    pe.slice_rva(load.ip_rel_memory_address() as u32, 16)
}

fn solve_listener(pe: &PeImage, action: u32) -> Option<u32> {
    let action_type = action_type(pe, action)?;
    let listeners: FxHashSet<u32> = type_sites(pe, &PCMPEQB, action_type)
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

pub(crate) fn type_sites(pe: &PeImage, load: &[u8], wanted: &[u8]) -> Vec<u32> {
    let text = pe.text_bytes();
    let text_rva = pe.text.virtual_address;
    (0..text.len().div_ceil(CHUNK))
        .into_par_iter()
        .flat_map_iter(|chunk| {
            let start = chunk * CHUNK;
            let end = (start + CHUNK + load.len() - 1).min(text.len());
            memmem::find_iter(&text[start..end], load)
                .filter_map(|at| {
                    let site = text_rva + (start + at) as u32;
                    let disp = site + load.len() as u32;
                    let target = (disp + 4).wrapping_add(pe.read_u32_rva(disp)?);
                    let is_wanted = pe.rdata.contains_rva(target)
                        && pe.slice_rva(target, wanted.len()) == Some(wanted);
                    is_wanted.then_some(site)
                })
                .collect::<Vec<_>>()
        })
        .collect()
}

fn solve_workspace_handler(
    pe: &PeImage,
    xref_index: &TextXrefIndex,
    action: u32,
) -> Option<u32> {
    let installers: FxHashSet<u32> = type_sites(pe, &MOVUPS, action_type(pe, action)?)
        .into_iter()
        .filter_map(|site| Some(pe.find_function(site)?.begin_rva))
        .collect();
    let text_rva = pe.text.virtual_address;
    let adders: Vec<u32> = text_lea_sites(xref_index, installers.iter().copied())
        .into_iter()
        .filter_map(|site| Some(pe.find_function(site)?.begin_rva))
        .collect();
    let registers: FxHashSet<u32> = find_direct_callers_batch(pe, xref_index, &adders)
        .into_values()
        .flatten()
        .collect();
    single(registers.into_iter().flat_map(|rva| {
        let code = pe.find_function(rva).map_or(Vec::new(), |f| decode(pe, f));
        (0..code.len())
            .filter(|&at| call_target(&code[at]).is_some_and(|call| adders.contains(&call)))
            .filter_map(|at| {
                code[at.saturating_sub(8)..at]
                    .iter()
                    .rev()
                    .find_map(|instr| {
                        let target = instr.ip_rel_memory_address() as u32;
                        (instr.mnemonic() == Mnemonic::Lea
                            && instr.is_ip_rel_memory_operand()
                            && target >= text_rva
                            && pe.text.contains_rva(target))
                        .then_some(target)
                    })
            })
            .collect::<Vec<_>>()
    }))
}

fn find_caller_below(pe: &PeImage, start: u32, wanted: [u32; 2]) -> Option<u32> {
    let mut level = vec![start];
    let mut known: FxHashSet<u32> = level.iter().copied().collect();
    for _ in 0..MAX_DEPTH {
        let next: Vec<(u32, Vec<u32>)> = level
            .par_iter()
            .map(|&rva| (rva, calls_from(pe, rva)))
            .collect();
        let mut found = next
            .iter()
            .filter(|(_, calls)| wanted.iter().all(|call| calls.contains(call)))
            .map(|(rva, _)| *rva)
            .peekable();
        if found.peek().is_some() {
            return single(found);
        }
        level = next
            .into_iter()
            .flat_map(|(_, calls)| calls)
            .filter(|&rva| known.insert(rva))
            .collect();
        if known.len() > MAX_KNOWN {
            return None;
        }
    }
    None
}

fn calls_from(pe: &PeImage, rva: u32) -> Vec<u32> {
    let Some(f) = pe.find_function(rva) else {
        let code = pe.slice_rva(rva, 32).unwrap_or_default();
        return Decoder::with_ip(64, code, rva.into(), DecoderOptions::NONE)
            .into_iter()
            .take(8)
            .find_map(|instr| tail_jump(&instr))
            .into_iter()
            .collect();
    };
    if f.len() > MAX_STEP_LEN {
        return Vec::new();
    }
    let own = f.begin_rva..f.begin_rva + f.len();
    decode(pe, f)
        .iter()
        .filter_map(|instr| {
            call_target(instr)
                .or_else(|| tail_jump(instr).filter(|target| !own.contains(target)))
                .or_else(|| closure_call(pe, rdata_lea(pe, instr)?))
        })
        .collect()
}

fn tail_jump(instr: &Instruction) -> Option<u32> {
    (instr.mnemonic() == Mnemonic::Jmp && instr.op0_kind() == OpKind::NearBranch64)
        .then(|| instr.near_branch64() as u32)
}

fn text_lea_sites(
    xref_index: &TextXrefIndex,
    targets: impl IntoIterator<Item = u32>,
) -> Vec<u32> {
    lea_sites(xref_index, targets)
        .into_iter()
        .map(|(site, _)| site)
        .collect()
}

fn closure_call(pe: &PeImage, closure: u32) -> Option<u32> {
    let is_closure = closure % 8 == 0
        && pe.read_u64_rva(closure + 8)? < 0x1000
        && matches!(pe.read_u64_rva(closure + 16)?, 1 | 8 | 16);
    let call = pe.va_to_rva(pe.read_u64_rva(closure + 24)?)?;
    (is_closure && pe.text.contains_rva(call)).then_some(call)
}

pub(crate) fn functions_with_texts<const N: usize>(
    pe: &PeImage,
    xref_index: &TextXrefIndex,
    texts: [&[u8]; N],
) -> [FxHashSet<u32>; N] {
    let rdata_rva = pe.rdata.virtual_address;
    let places: FxHashMap<u32, usize> = texts
        .par_iter()
        .enumerate()
        .flat_map_iter(|(which, text)| {
            memmem::find_iter(pe.rdata_bytes(), text).map(move |at| (rdata_rva + at as u32, which))
        })
        .collect();
    let mut functions = [(); N].map(|_| FxHashSet::default());
    for (site, target) in lea_sites(xref_index, places.keys().copied()) {
        if let Some(f) = pe.find_function(site) {
            functions[places[&target]].insert(f.begin_rva);
        }
    }
    functions
}

fn solve_message_action(pe: &PeImage, functions: FxHashSet<u32>) -> Option<(u32, u32)> {
    single(
        functions
            .into_iter()
            .filter_map(|rva| match_message_action(pe, pe.find_function(rva)?)),
    )
}

fn solve_reply_bar(pe: &PeImage, bar: u32) -> Option<(u32, u32)> {
    let clicks: Vec<RuntimeFunction> = decode(pe, pe.find_function(bar)?)
        .into_iter()
        .filter(|instr| instr.mnemonic() == Mnemonic::Lea && instr.is_ip_rel_memory_operand())
        .filter_map(|instr| pe.find_function(instr.ip_rel_memory_address() as u32))
        .collect();
    let clears = |f: RuntimeFunction| {
        decode(pe, f).iter().take(12).any(|instr| {
            instr.mnemonic() == Mnemonic::Mov
                && instr.op0_kind() == OpKind::Memory
                && instr.memory_base() == Register::RSP
                && instr.op1_kind() == OpKind::Immediate32to64
                && instr.immediate(1) == NO_REPLY
        })
    };
    let flips_ping = |f: RuntimeFunction| {
        decode(pe, f).iter().any(|instr| {
            instr.mnemonic() == Mnemonic::Xor
                && instr.op1_kind() == OpKind::Immediate8
                && instr.immediate(1) == 1
        })
    };
    let cancel = single(clicks.iter().copied().filter(|&f| clears(f)))?;
    let jump = single(clicks.into_iter().filter(|&f| !clears(f) && !flips_ping(f)))?;
    Some((jump.begin_rva, cancel.begin_rva))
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

fn solve_reply_state(
    pe: &PeImage,
    xref_index: &TextXrefIndex,
    lookup: u32,
) -> Option<(usize, usize)> {
    let callers: FxHashSet<u32> = find_direct_callers_batch(pe, xref_index, &[lookup])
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

fn is_field(instr: &Instruction, op: Mnemonic, base: Register, off: u64) -> bool {
    instr.mnemonic() == op
        && instr.op0_kind() == OpKind::Memory
        && instr.memory_base() == base
        && instr.memory_displacement64() == off
}

fn sets_to_one(instr: &Instruction) -> bool {
    instr.mnemonic() == Mnemonic::Mov
        && instr.op0_kind() == OpKind::Memory
        && instr.op1_kind() == OpKind::Immediate32to64
        && instr.immediate(1) == 1
}

fn functions_with_offset(pe: &PeImage, off: usize) -> Option<FxHashSet<u32>> {
    let text = pe.text_bytes();
    let text_rva = pe.text.virtual_address;
    let wanted = u32::try_from(off).ok()?.to_le_bytes();
    let functions = (0..text.len().div_ceil(CHUNK))
        .into_par_iter()
        .flat_map_iter(|chunk| {
            let start = chunk * CHUNK;
            let end = (start + CHUNK + wanted.len() - 1).min(text.len());
            memmem::find_iter(&text[start..end], &wanted)
                .filter_map(|at| Some(pe.find_function(text_rva + (start + at) as u32)?.begin_rva))
                .collect::<Vec<_>>()
        })
        .collect();
    Some(functions)
}

fn solve_scroll(pe: &PeImage, functions: &FxHashSet<u32>) -> Option<(u32, usize)> {
    single(functions.iter().filter_map(|&rva| {
        let code = decode(pe, pe.find_function(rva)?);
        let check = code.windows(6).position(|run| {
            let (chat, target) = (run[0].memory_base(), run[0].memory_displacement64());
            is_field(&run[0], Mnemonic::Cmp, chat, target)
                && run[0].op1_kind() == OpKind::Immediate8to64
                && run[0].immediate(1) == 1
                && is_field(&run[2], Mnemonic::Cmp, chat, 0)
                && run[2].op1_kind() == OpKind::Immediate8to32
                && run[2].immediate(1) == 1
                && is_load(&run[4], run[4].op0_register(), chat)
                && run[4].memory_displacement64() == 8
                && is_field(&run[5], Mnemonic::Cmp, chat, target + 8)
        })?;
        let chat = code[check].memory_base();
        let at = (0..check).rev().find(|&at| {
            let off = code[at].memory_displacement64();
            sets_to_one(&code[at])
                && code[at].memory_base() == chat
                && code[at + 1..(at + 4).min(check)].iter().any(|instr| {
                    is_field(instr, Mnemonic::Mov, chat, off + 8)
                        && instr.op1_kind() == OpKind::Register
                })
        })?;
        Some((rva, code[at].memory_displacement64() as usize))
    }))
}

fn solve_layer_open(pe: &PeImage, functions: &FxHashSet<u32>, focus_off: usize) -> Option<u32> {
    single(functions.iter().filter_map(|&rva| {
        let mut code = decode(pe, pe.find_function(rva)?);
        code.retain(|instr| instr.mnemonic() != Mnemonic::Nop);
        let clears = code.iter().position(|instr| {
            instr.mnemonic() == Mnemonic::Mov
                && instr.op0_kind() == OpKind::Memory
                && instr.op1_kind() == OpKind::Register
                && instr.memory_displacement64() == focus_off as u64
                && !matches!(instr.memory_base(), Register::RBP | Register::RSP)
        })?;
        let checks = |at: usize| {
            let [test, skip] = [code.get(at)?, code.get(at + 1)?];
            (test.mnemonic() == Mnemonic::Test
                && test.op0_kind() == OpKind::Register
                && test.op0_register() == test.op1_register()
                && test.op0_register().size() == 1
                && skip.mnemonic() == Mnemonic::Jne)
                .then(|| (test.op0_register(), skip.near_branch64()))
        };
        (clears..code.len()).find_map(|at| {
            let (_, leave) = checks(at)?;
            let call = (at + 2..at + 8).find(|&at| code.get(at).and_then(call_target).is_some())?;
            let (answer, same) = checks(call + 1)?;
            (answer == Register::AL && same == leave).then(|| call_target(&code[call]))?
        })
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
