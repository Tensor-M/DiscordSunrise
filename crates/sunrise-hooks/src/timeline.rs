//! Finds where Discord makes the rows of a chat from the messages of its channel.

use iced_x86::{Instruction, Mnemonic, OpKind, Register};
use memchr::memmem;
use rayon::prelude::*;
use rustc_hash::FxHashSet;

use crate::chat_commands::{call_target, decode, single};
use crate::pe::{PeImage, RuntimeFunction};
use crate::solver::find_direct_callers_batch;

/// Messages of this type get no row.
const HIDDEN_TYPE: u8 = 66;
const ARC_HEADER: usize = 0x10;
const MAX_ITER_LEN: u32 = 0xA0;
const MAX_MESSAGE_SIZE: u64 = 0x4000;
const CHUNK: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Timeline {
    pub rows: u32,
    /// Where the two parts of a channel's list of messages start and end.
    pub slices: u32,
    pub drop_message: u32,
    pub channel_off: usize,
    /// In an `Arc<Message>`, header included.
    pub message_id_off: usize,
}

/// `type_off` is in a message, `item_id_off` in the `Arc` of a row.
pub(crate) fn solve_timeline(
    pe: &PeImage,
    type_off: usize,
    item_id_off: usize,
) -> Option<Timeline> {
    let functions = functions_that_check_type(pe, (type_off + ARC_HEADER) as u32);
    single(
        functions
            .into_iter()
            .filter_map(|rva| match_rows(pe, pe.find_function(rva)?, item_id_off)),
    )
}

fn functions_that_check_type(pe: &PeImage, type_off: u32) -> FxHashSet<u32> {
    // cmp byte ptr [message + type_off], HIDDEN_TYPE
    let mut check = type_off.to_le_bytes().to_vec();
    check.push(HIDDEN_TYPE);
    functions_with_bytes(pe, &check, |text, at| {
        at >= 2 && text[at - 2] == 0x80 && text[at - 1] & 0xF8 == 0xB8
    })
}

/// The functions that have `bytes` somewhere in their code, at a place that `is_match` agrees to.
pub(crate) fn functions_with_bytes(
    pe: &PeImage,
    bytes: &[u8],
    is_match: impl Fn(&[u8], usize) -> bool + Sync,
) -> FxHashSet<u32> {
    let text = pe.text_bytes();
    let text_rva = pe.text.virtual_address;
    let is_match = &is_match;
    let sites: Vec<u32> = (0..text.len().div_ceil(CHUNK))
        .into_par_iter()
        .flat_map_iter(|chunk| {
            let start = chunk * CHUNK;
            let end = (start + CHUNK + bytes.len() - 1).min(text.len());
            memmem::find_iter(&text[start..end], bytes)
                .map(move |at| start + at)
                .filter(move |&at| is_match(text, at))
                .map(|at| text_rva + at as u32)
                .collect::<Vec<_>>()
        })
        .collect();
    sites
        .into_iter()
        .filter_map(|site| Some(pe.find_function(site)?.begin_rva))
        .collect()
}

fn match_rows(pe: &PeImage, f: RuntimeFunction, item_id_off: usize) -> Option<Timeline> {
    let code = decode(pe, f);
    let has_row = code.iter().position(|instr| {
        instr.mnemonic() == Mnemonic::Cmp
            && instr.op0_kind() == OpKind::Memory
            && instr.op1_kind() == OpKind::Register
            && instr.memory_displacement64() == item_id_off as u64
    })?;
    let id = code[has_row].op1_register();
    let message_id = code[..has_row]
        .iter()
        .rev()
        .find(|instr| instr.op0_kind() == OpKind::Register && instr.op0_register() == id)
        .filter(|instr| instr.mnemonic() == Mnemonic::Mov && instr.op1_kind() == OpKind::Memory)?;
    let channel = code.iter().find(|instr| {
        instr.mnemonic() == Mnemonic::Lea
            && instr.memory_base() == Register::RDX
            && instr.memory_index() == Register::None
    })?;
    let released = code.iter().position(|instr| {
        instr.has_lock_prefix()
            && instr.mnemonic() == Mnemonic::Dec
            && instr.op0_kind() == OpKind::Memory
    })?;
    let mut calls = code.iter().filter_map(call_target);
    Some(Timeline {
        rows: f.begin_rva,
        slices: single(calls.by_ref().filter(|&rva| splits_ring_buffer(pe, rva)))?,
        drop_message: code[released..].iter().take(4).find_map(call_target)?,
        channel_off: channel.memory_displacement64() as usize,
        message_id_off: message_id.memory_displacement64() as usize,
    })
}

/// `fn(out, ring) { *out = [first.start, first.end, second.start, second.end] }`, for entries of 16
/// bytes.
fn splits_ring_buffer(pe: &PeImage, rva: u32) -> bool {
    let Some(f) = pe
        .find_function(rva)
        .filter(|f| f.begin_rva == rva && f.len() <= MAX_ITER_LEN)
    else {
        return false;
    };
    let code = decode(pe, f);
    let scales = code
        .iter()
        .filter(|instr| instr.mnemonic() == Mnemonic::Shl && instr.immediate(1) == 4)
        .count();
    let stores: Vec<(Register, u64)> = code
        .iter()
        .filter(|instr| instr.mnemonic() == Mnemonic::Mov && instr.op0_kind() == OpKind::Memory)
        .map(|instr| (instr.memory_base(), instr.memory_displacement64()))
        .collect();
    let writes_answer = matches!(stores[..], [(out, 0), (a, 8), (b, 0x10), (c, 0x18)] if a == out && b == out && c == out);
    scales == 3 && writes_answer
}

/// How big a message is, from the functions that collect the ones they read. It has its ID at
/// `id_off`.
pub(crate) fn solve_message_size(
    pe: &PeImage,
    message_from_json: u32,
    id_off: usize,
) -> Option<usize> {
    let callers: FxHashSet<u32> = find_callers(pe, &[message_from_json]);
    single(callers.into_iter().filter_map(|rva| {
        let code = decode(pe, pe.find_function(rva)?);
        let copied = |size: u64| {
            code.iter().any(|instr| {
                instr.mnemonic() == Mnemonic::Mov
                    && instr.op0_kind() == OpKind::Register
                    && instr.op1_kind() == OpKind::Immediate32
                    && instr.immediate(1) == size
            })
        };
        let sizes = code
            .iter()
            .filter(|instr| is_scaled(instr))
            .map(|instr| instr.immediate(2));
        single(
            sizes.filter(|&size| size > id_off as u64 && size < MAX_MESSAGE_SIZE && copied(size)),
        )
    }))
    .map(|size| size as usize)
}

fn is_scaled(instr: &Instruction) -> bool {
    instr.mnemonic() == Mnemonic::Imul && instr.op2_kind() == OpKind::Immediate32to64
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TimelineClock {
    pub now: u32,
    /// In the timeline: `Option<u64>`, when it wants to be updated.
    pub due_off: usize,
}

/// ```text
/// let now = client.now();
/// if force || .. || timeline.due.is_some_and(|due| now >= due) {
/// ```
pub(crate) fn solve_timeline_clock(pe: &PeImage, update: u32) -> Option<TimelineClock> {
    let code = decode(pe, pe.find_function(update)?);
    let now = code.iter().find_map(call_target)?;
    let due_off = single(code.windows(3).filter_map(|instrs| {
        let [has_due, _, is_due] = instrs else {
            return None;
        };
        let reads = |instr: &Instruction, side: u32| {
            instr.mnemonic() == Mnemonic::Cmp && instr.op_kind(side) == OpKind::Memory
        };
        let due_off = has_due.memory_displacement64();
        (reads(has_due, 0)
            && has_due.memory_size().size() == 4
            && has_due.immediate(1) == 1
            && reads(is_due, 1)
            && is_due.memory_base() == has_due.memory_base()
            && is_due.memory_displacement64() == due_off + 8)
            .then_some(due_off as usize)
    }))?;
    Some(TimelineClock { now, due_off })
}

/// The method of a chat's list that makes its rows again if something changed, or if its last
/// argument says so.
pub(crate) fn solve_timeline_update(pe: &PeImage, rows: u32) -> Option<u32> {
    let rebuild = single(find_callers(pe, &[rows]).into_iter())?;
    let refresh: Vec<u32> = find_callers(pe, &[rebuild]).into_iter().collect();
    single(
        find_callers(pe, &refresh)
            .into_iter()
            .filter(|&rva| takes_flag(pe, rva) && is_method(pe, rva)),
    )
}

fn takes_flag(pe: &PeImage, rva: u32) -> bool {
    pe.find_function(rva)
        .filter(|f| f.begin_rva == rva)
        .is_some_and(|f| {
            let code = decode(pe, f);
            let Some(kept) = code.iter().take(24).find(|instr| {
                instr.mnemonic() == Mnemonic::Mov
                    && instr.op0_kind() == OpKind::Register
                    && instr.op1_kind() == OpKind::Register
                    && instr.op1_register() == Register::R8D
            }) else {
                return false;
            };
            code.iter().take(48).any(|instr| {
                instr.mnemonic() == Mnemonic::Test
                    && instr.op0_register().size() == 1
                    && instr.op0_register().full_register32() == kept.op0_register()
            })
        })
}

fn is_method(pe: &PeImage, rva: u32) -> bool {
    let method = (pe.image_base + u64::from(rva)).to_le_bytes();
    pe.rdata_bytes()
        .par_chunks_exact(8)
        .any(|word| word == method)
}

fn find_callers(pe: &PeImage, targets: &[u32]) -> FxHashSet<u32> {
    find_direct_callers_batch(pe, targets)
        .into_values()
        .flatten()
        .collect()
}
