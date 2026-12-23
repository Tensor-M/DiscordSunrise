//! Finds what Discord runs for "Mark Folder As Read" and for marking a list of channels as read.

use iced_x86::{Code, Instruction, Mnemonic, OpKind, Register};
use rustc_hash::FxHashSet;
use sunrise_abi::{
    LocatorTable, OFF_MARK_CHANNELS_STATE, RVA_MARK_CHANNELS_READ, RVA_MARK_SERVERS_READ,
    RVA_SERVERS_UNREAD, SunriseCaps,
};

use crate::account_actions::has_account;
use crate::chat_commands::{call_target, decode, rdata_lea, single};
use crate::chat_reply::{PCMPEQB, functions_with_texts, type_sites};
use crate::pe::PeImage;

const FOLDER_ITEM: &[u8; 16] = b"mark-folder-read";
/// The names of the tasks behind "Mark As Read" on a category and on the favorites.
const CHANNEL_TASKS: [&[u8]; 2] = [
    b"libdiscord::ops::read_ack::<impl libdiscord::client::inner::Client>::counting_ack<discord_desktop_channel_list::channel_menu::menu::",
    b"libdiscord::ops::read_ack::<impl libdiscord::client::inner::Client>::counting_ack<discord_desktop_channel_list::channel_menu::favorites_menu::",
];
/// The task may not need more memory than this. The renderer hands it as much.
const MAX_TASK_SIZE: u64 = 0x1000;

pub(crate) fn add_read_all_locators(pe: &PeImage, table: &mut LocatorTable) {
    for (key, rva) in [
        (RVA_MARK_SERVERS_READ, solve_mark_servers(pe)),
        (RVA_SERVERS_UNREAD, solve_servers_unread(pe)),
    ] {
        if let Some(rva) = rva {
            table.rvas.insert(key.to_owned(), rva.into());
        }
    }
    if let Some((rva, state_off)) = solve_mark_channels(pe) {
        table.rvas.insert(RVA_MARK_CHANNELS_READ.to_owned(), rva.into());
        table.struct_offsets.insert(OFF_MARK_CHANNELS_STATE.to_owned(), state_off);
    }
}

pub(crate) fn resolved_caps(table: &LocatorTable, caps: SunriseCaps) -> SunriseCaps {
    let is_found = [RVA_MARK_SERVERS_READ, RVA_SERVERS_UNREAD, RVA_MARK_CHANNELS_READ]
        .iter()
        .all(|key| table.rva(key).is_some())
        && table.offset(OFF_MARK_CHANNELS_STATE).is_some();
    if is_found && has_account(table, caps) {
        SunriseCaps::MARK_READ
    } else {
        SunriseCaps::empty()
    }
}

fn code_at(pe: &PeImage, rva: u32) -> Vec<Instruction> {
    let function = pe.find_function(rva).filter(|f| f.begin_rva == rva);
    function.map(|f| decode(pe, f)).unwrap_or_default()
}

/// The folder's menu compares what was picked with its entries, and passes the servers on.
fn solve_mark_servers(pe: &PeImage) -> Option<u32> {
    single(type_sites(pe, &PCMPEQB, FOLDER_ITEM).into_iter().filter_map(|site| {
        let code = decode(pe, pe.find_function(site)?);
        let picked = &code[code.iter().position(|instr| instr.ip() as u32 == site)?..];
        let call = picked.iter().position(|instr| call_target(instr).is_some())?;
        // The number of servers and the App. The four arguments before them are in registers.
        let mut on_stack: Vec<u64> = picked[..call]
            .iter()
            .filter(|instr| {
                instr.mnemonic() == Mnemonic::Mov
                    && instr.op0_kind() == OpKind::Memory
                    && instr.memory_base() == Register::RSP
            })
            .map(Instruction::memory_displacement64)
            .collect();
        on_stack.sort_unstable();
        (on_stack == [0x20, 0x28])
            .then(|| call_target(&picked[call]))
            .flatten()
    }))
}

/// The menu greys the entry out unless one of the servers has something unread.
fn solve_servers_unread(pe: &PeImage) -> Option<u32> {
    let [functions] = functions_with_texts(pe, [FOLDER_ITEM]);
    single(functions.into_iter().filter_map(|rva| {
        let code = code_at(pe, rva);
        let entry = code.iter().position(|instr| {
            rdata_lea(pe, instr).and_then(|text| pe.slice_rva(text, FOLDER_ITEM.len()))
                == Some(FOLDER_ITEM)
        })?;
        let is_negated = |instr: &Instruction| {
            instr.code() == Code::Xor_AL_imm8 && instr.immediate8() == 1
        };
        code[entry..]
            .windows(4)
            .filter(|run| run[1..].iter().any(is_negated))
            .find_map(|run| call_target(&run[0]))
    }))
}

fn solve_mark_channels(pe: &PeImage) -> Option<(u32, usize)> {
    let [category, favorites] = CHANNEL_TASKS.map(|name| task_calls(pe, name));
    single(
        category?
            .intersection(&favorites?)
            .filter_map(|&rva| Some((rva, match_mark_channels(&code_at(pe, rva))?))),
    )
}

/// Everything that a task calls when it runs.
fn task_calls(pe: &PeImage, name: &[u8]) -> Option<FxHashSet<u32>> {
    let [functions] = functions_with_texts(pe, [name]);
    let start = single(functions.into_iter())?;
    let run = single(code_at(pe, start).iter().filter_map(|instr| {
        let vtable = rdata_lea(pe, instr).filter(|rva| rva % 8 == 0)?;
        let is_vtable = pe.read_u64_rva(vtable + 16)? == 8
            && (1..=MAX_TASK_SIZE).contains(&pe.read_u64_rva(vtable + 8)?);
        let run = pe.va_to_rva(pe.read_u64_rva(vtable + 24)?)?;
        (is_vtable && pe.text.contains_rva(run)).then_some(run)
    }))?;
    Some(code_at(pe, run).iter().filter_map(call_target).collect())
}

/// The task is the client, the channels and how many there are, then what it needs itself, and its
/// state. Returns where the state is, but only if the task is always done after one run.
fn match_mark_channels(code: &[Instruction]) -> Option<usize> {
    let copy_of = |from: Register| {
        code.iter()
            .take(16)
            .find(|instr| {
                instr.mnemonic() == Mnemonic::Mov
                    && instr.op0_kind() == OpKind::Register
                    && instr.op1_kind() == OpKind::Register
                    && instr.op1_register() == from
            })
            .map(Instruction::op0_register)
    };
    let (out, task) = (copy_of(Register::RCX)?, copy_of(Register::RDX)?);
    let state = code.iter().take(16).find(|instr| {
        instr.mnemonic() == Mnemonic::Movzx
            && instr.memory_base() == Register::RDX
            && instr.memory_size().size() == 1
    })?;
    let loads = |offset: u64| {
        code.iter().take(40).find(|instr| {
            instr.mnemonic() == Mnemonic::Mov
                && instr.op0_kind() == OpKind::Register
                && instr.op0_register().size() == 8
                && instr.memory_base() == task
                && instr.memory_displacement64() == offset
        })
    };
    let (_client, channels, count) = (loads(0)?, loads(8)?, loads(0x10)?);
    let is_list = code.iter().take(40).any(|instr| {
        instr.mnemonic() == Mnemonic::Lea
            && instr.memory_base() == channels.op0_register()
            && instr.memory_index() == count.op0_register()
            && instr.memory_index_scale() == 8
    });
    let results: Vec<i32> = code
        .iter()
        .filter(|instr| {
            instr.mnemonic() == Mnemonic::Mov
                && instr.op0_kind() == OpKind::Memory
                && instr.memory_base() == out
                && instr.memory_displacement64() == 0
        })
        .map(|instr| match instr.op1_kind() {
            OpKind::Immediate32 => instr.immediate32() as i32,
            _ => 0,
        })
        .collect();
    let state_off = state.memory_displacement64();
    (is_list && results == [-1] && state_off < MAX_TASK_SIZE).then_some(state_off as usize)
}
