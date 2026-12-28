//! Finds how Discord sends what was typed, and where it lists its own slash commands.

use iced_x86::{Decoder, DecoderOptions, Instruction, Mnemonic, OpKind, Register};
use rustc_hash::FxHashSet;

use crate::pe::{PeImage, RuntimeFunction};
use crate::solver::{SectionIndex, TextXrefIndex, find_direct_callers_batch, rdata_lea_sites};

/// One of Discord's commands: when it is available, its name, the key and the text of its
/// description, its options, and two bytes.
pub const COMMAND_SIZE: u32 = 0x58;
const COMMAND_NAME_OFF: u32 = 0x10;
const COMMAND_KEY_OFF: u32 = 0x20;
const COMMAND_TEXT_OFF: u32 = 0x30;
const COMMAND_OPTIONS_OFF: u32 = 0x40;
const COMMAND_ID_OFF: u32 = 0x51;
const COMMAND_ANCHOR: (&[u8], &str) = (b"COMMAND_SHRUG_DESCRIPTION", "shrug");
const MIN_COMMANDS: u32 = 8;
const MAX_COMMANDS: u32 = 64;

const MAX_CALLER_DEPTH: usize = 6;
const MAX_CALLERS: usize = 2000;
const MAX_LOOKUP_DEPTH: usize = 4;

const SELECTED_EVENT: &[u8] = b"application_command_selected";
/// In the table of an event's functions: the one that says its name.
const EVENT_NAME_OFF: u32 = 0x20;

pub(crate) const RDATA_ANCHORS: &[&[u8]] = &[COMMAND_ANCHOR.0, SELECTED_EVENT];

/// What `read` in `ChatOptions` writes.
const CHAT_OPTIONS_SIZE: u64 = 0xA8;

/// What `plan` answers for one of Discord's own commands.
const PLAN_BUILTIN_COMMAND: u64 = 9;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CommandTable {
    start: u32,
    end: u32,
    anchor: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CommandLookup {
    pub typed: u32,
    pub by_id: u32,
    pub from_row: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ChatSubmit {
    pub submit: u32,
    pub plan: u32,
    pub plan_drop: u32,
    pub entity: u32,
    pub entities_off: usize,
    /// In the chat: which entity its message box is.
    pub box_off: usize,
    /// In the message box: its text.
    pub text_off: usize,
    pub enter: ChatEnter,
    pub options: Option<ChatOptions>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ChatOptions {
    pub read: u32,
    pub show_wrong: u32,
    pub drop: u32,
}

/// What Enter does while there is a list above the message box.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ChatEnter {
    pub rva: u32,
    /// In the chat: whether Enter picks something from the list. Otherwise it closes the list and
    /// submits.
    pub picks_off: usize,
    /// In the chat: the number of the highlighted row.
    pub row_off: usize,
}

pub(crate) fn decode(pe: &PeImage, f: RuntimeFunction) -> Vec<Instruction> {
    let Some(code) = pe.function_bytes(f) else {
        return Vec::new();
    };
    Decoder::with_ip(64, code, f.begin_rva.into(), DecoderOptions::NONE)
        .into_iter()
        .collect()
}

pub(crate) fn call_target(instr: &Instruction) -> Option<u32> {
    (instr.mnemonic() == Mnemonic::Call && instr.op0_kind() == OpKind::NearBranch64)
        .then(|| instr.near_branch64() as u32)
}

pub(crate) fn rdata_lea(pe: &PeImage, instr: &Instruction) -> Option<u32> {
    let target = instr.ip_rel_memory_address() as u32;
    (instr.mnemonic() == Mnemonic::Lea
        && instr.is_ip_rel_memory_operand()
        && pe.rdata.contains_rva(target))
    .then_some(target)
}

/// The only value of an iterator, or None if there are none or they differ.
pub(crate) fn single<T: PartialEq>(mut values: impl Iterator<Item = T>) -> Option<T> {
    let first = values.next()?;
    values.all(|value| value == first).then_some(first)
}

fn read_str(pe: &PeImage, slice_rva: u32, max_len: u64) -> Option<&str> {
    let text = pe.va_to_rva(pe.read_u64_rva(slice_rva)?)?;
    let len = pe.read_u64_rva(slice_rva + 8)?;
    if len == 0 || len > max_len || !pe.rdata.contains_rva(text) {
        return None;
    }
    std::str::from_utf8(pe.slice_rva(text, len as usize)?).ok()
}

fn command_name(pe: &PeImage, command: u32) -> Option<&str> {
    let is_name = |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-' || c == b'_';
    let is_key = |c: u8| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'_';
    let name = read_str(pe, command + COMMAND_NAME_OFF, 32)?;
    let key = read_str(pe, command + COMMAND_KEY_OFF, 128)?;
    read_str(pe, command + COMMAND_TEXT_OFF, 512)?;
    let is_command = name.bytes().all(is_name)
        && key.bytes().all(is_key)
        && pe.read_u64_rva(command)? <= 32
        && pe.read_u64_rva(command + COMMAND_OPTIONS_OFF + 8)? <= 25;
    is_command.then_some(name)
}

pub(crate) fn find_command_table(pe: &PeImage, index: &SectionIndex<'_>) -> Option<CommandTable> {
    let (key, name) = COMMAND_ANCHOR;
    let key_len = key.len() as u64;
    let anchor = single(
        index
            .rdata
            .rvas(key)
            .iter()
            .copied()
            .flat_map(|text_rva| {
                index
                    .relocs
                    .rdata_ptr_relocs
                    .get(&text_rva)
                    .map_or(&[][..], Vec::as_slice)
                    .iter()
                    .filter(|&&loc_rva| pe.read_u64_rva(loc_rva + 8) == Some(key_len))
                    .filter_map(|&loc_rva| loc_rva.checked_sub(COMMAND_KEY_OFF))
                    .filter(|&command| command_name(pe, command) == Some(name))
                    .collect::<Vec<_>>()
            }),
    )?;
    let count_from = |step: fn(u32) -> Option<u32>| {
        std::iter::successors(step(anchor), |&command| step(command))
            .take(MAX_COMMANDS as usize)
            .take_while(|&command| command_name(pe, command).is_some())
            .count() as u32
    };
    let before = count_from(|command| command.checked_sub(COMMAND_SIZE));
    let after = count_from(|command| command.checked_add(COMMAND_SIZE));
    let count = before + 1 + after;
    (MIN_COMMANDS..=MAX_COMMANDS)
        .contains(&count)
        .then_some(CommandTable {
            start: anchor - before * COMMAND_SIZE,
            end: anchor + (after + 1) * COMMAND_SIZE,
            anchor,
        })
}

/// Every list of Discord's own commands is made by the same function. It gets the table as an
/// iterator, whose first two fields are where it starts and ends.
pub(crate) fn solve_command_list(
    pe: &PeImage,
    xref_index: &TextXrefIndex,
    table: CommandTable,
) -> Option<u32> {
    let calls: Vec<u32> = rdata_lea_sites(xref_index, table.start)
        .into_iter()
        .filter_map(|site| {
            let code = decode(pe, pe.find_function(site)?);
            let at = code.iter().position(|instr| instr.ip() as u32 == site)?;
            let nearby = &code[at..(at + 40).min(code.len())];
            let end = nearby
                .iter()
                .position(|instr| rdata_lea(pe, instr) == Some(table.end))?;
            nearby[end..].iter().find_map(call_target)
        })
        .collect();
    let list = single(calls.iter().copied()).filter(|_| calls.len() >= 3)?;
    let f = pe.find_function(list).filter(|f| f.begin_rva == list)?;
    let steps_over_commands = decode(pe, f).iter().any(|instr| {
        instr.mnemonic() == Mnemonic::Add
            && instr.op1_kind() == OpKind::Immediate8to64
            && instr.immediate(1) == u64::from(COMMAND_SIZE)
    });
    steps_over_commands.then_some(list)
}

pub(crate) fn solve_command_lookup(
    pe: &PeImage,
    xref_index: &TextXrefIndex,
    table: CommandTable,
    list: u32,
) -> Option<CommandLookup> {
    let calls = |rva: u32| -> FxHashSet<u32> {
        pe.find_function(rva)
            .map(|f| decode(pe, f).iter().filter_map(call_target).collect())
            .unwrap_or_default()
    };
    let list_calls = calls(list);
    let (from_row, by_name) = single(rdata_lea_sites(xref_index, table.start).into_iter().filter_map(
        |site| {
            let reader = pe.find_function(site)?.begin_rva;
            let from_row = calls(reader)
                .intersection(&list_calls)
                .copied()
                .find(|&rva| reads_command_row(pe, rva))?;
            Some((from_row, reader))
        },
    ))?;

    let by_id = single(find_callers(pe, xref_index, from_row).into_iter().filter(|&rva| {
        ![list, by_name].contains(&rva) && !list_calls.contains(&rva) && checks_for_minus(pe, rva)
    }))?;

    let mut typed = by_name;
    for _ in 0..MAX_LOOKUP_DEPTH {
        let callers = find_callers(pe, xref_index, typed);
        if let [caller] = callers[..] {
            typed = caller;
            continue;
        }
        let matching = callers.iter().filter(|&&caller| passes_typed_text(pe, caller, typed));
        return (matching.count() >= 3).then_some(CommandLookup {
            typed,
            by_id,
            from_row,
        });
    }
    None
}

/// Discord tells its servers which command someone selected. Returns the function that only does
/// that.
pub(crate) fn solve_command_selected_event(
    pe: &PeImage,
    index: &SectionIndex<'_>,
) -> Option<u32> {
    let events = index
        .rdata
        .rvas(SELECTED_EVENT)
        .iter()
        .copied()
        .flat_map(|text_rva| rdata_lea_sites(index.text, text_rva))
        .flat_map(|name| {
            index
                .relocs
                .text_ptr_relocs
                .get(&name)
                .map_or(&[][..], Vec::as_slice)
                .iter()
                .copied()
                .collect::<Vec<_>>()
        })
        .filter_map(|loc_rva| loc_rva.checked_sub(EVENT_NAME_OFF));
    single(
        events
            .flat_map(|event| rdata_lea_sites(index.text, event))
            .filter_map(|site| Some(pe.find_function(site)?.begin_rva)),
    )
}

fn find_callers(pe: &PeImage, xref_index: &TextXrefIndex, rva: u32) -> Vec<u32> {
    find_direct_callers_batch(pe, xref_index, &[rva]).into_values().flatten().collect()
}

fn checks_for_minus(pe: &PeImage, rva: u32) -> bool {
    pe.find_function(rva).is_some_and(|f| {
        decode(pe, f).iter().take(24).any(|instr| {
            instr.mnemonic() == Mnemonic::Mov
                && instr.op0_kind() == OpKind::Memory
                && instr.op1_kind() == OpKind::Immediate32
                && instr.immediate(1) == u64::from(b'-')
        })
    })
}

fn reads_command_row(pe: &PeImage, rva: u32) -> bool {
    let Some(f) = pe.find_function(rva).filter(|f| f.begin_rva == rva) else {
        return false;
    };
    let code = decode(pe, f);
    let Some(options_size) = code.iter().find(|instr| {
        instr.mnemonic() == Mnemonic::Imul
            && instr.op1_kind() == OpKind::Memory
            && instr.memory_displacement64() == u64::from(COMMAND_OPTIONS_OFF + 8)
            && instr.immediate(2) == u64::from(COMMAND_SIZE)
    }) else {
        return false;
    };
    let reads = |mnemonic: Mnemonic, off: u32| {
        code.iter().any(|instr| {
            instr.mnemonic() == mnemonic
                && instr.op1_kind() == OpKind::Memory
                && instr.memory_base() == options_size.memory_base()
                && instr.memory_displacement64() == u64::from(off)
        })
    };
    reads(Mnemonic::Movzx, COMMAND_ID_OFF) && reads(Mnemonic::Mov, COMMAND_OPTIONS_OFF)
}

fn passes_typed_text(pe: &PeImage, caller: u32, callee: u32) -> bool {
    let Some(f) = pe.find_function(caller) else {
        return false;
    };
    let code = decode(pe, f);
    let Some(at) = code.iter().position(|instr| call_target(instr) == Some(callee)) else {
        return false;
    };
    let mut stack_args: Vec<(u64, usize)> = code[at.saturating_sub(16)..at]
        .iter()
        .filter(|instr| {
            instr.mnemonic() == Mnemonic::Mov
                && instr.op0_kind() == OpKind::Memory
                && instr.memory_base() == Register::RSP
        })
        .map(|instr| (instr.memory_displacement64(), instr.memory_size().size()))
        .collect();
    stack_args.sort_unstable();
    stack_args == [(0x20, 8), (0x28, 8), (0x30, 1), (0x38, 8), (0x40, 8)]
}

/// Sending starts in the chat's `submit`. It asks `plan` what the text is, and that has to look
/// for Discord's own commands, so both are among the callers of whatever reads their table.
pub(crate) fn solve_chat_submit(
    pe: &PeImage,
    index: &SectionIndex<'_>,
    table: CommandTable,
) -> Option<ChatSubmit> {
    let mut level: Vec<u32> = rdata_lea_sites(index.text, table.anchor)
        .into_iter()
        .filter_map(|site| Some(pe.find_function(site)?.begin_rva))
        .collect();
    let mut known: FxHashSet<u32> = level.iter().copied().collect();
    for _ in 0..MAX_CALLER_DEPTH {
        level = find_direct_callers_batch(pe, index.text, &level)
            .into_values()
            .flatten()
            .filter(|&caller| known.insert(caller))
            .collect();
        if level.is_empty() || known.len() > MAX_CALLERS {
            return None;
        }
        let found: Vec<ChatSubmit> = known
            .iter()
            .filter_map(|&rva| match_chat_submit(pe, index, pe.find_function(rva)?))
            .filter(|submit| known.contains(&submit.plan))
            .collect();
        match found[..] {
            [] => {}
            [submit] => return Some(submit),
            _ => return None,
        }
    }
    None
}

/// ```text
/// call plan(&answer, ..)
/// ..
/// match answer.tag {
///     3 => {}
///     4 => clear_message_box(),
///     ..
/// }
/// if answer.tag != 9 { drop(answer) }
/// ```
fn match_chat_submit(
    pe: &PeImage,
    index: &SectionIndex<'_>,
    f: RuntimeFunction,
) -> Option<ChatSubmit> {
    if !(0x400..0x4000).contains(&f.len()) {
        return None;
    }
    let code = decode(pe, f);
    let index_of = |rva: u32| code.iter().position(|instr| instr.ip() as u32 == rva);
    let (switch, table, answer_off) = (0..code.len()).find_map(|at| tag_switch(pe, &code[..=at]))?;
    let arm = |tag: u32| {
        let target = table.wrapping_add(pe.read_u32_rva(table + (tag - 3) * 4)?);
        index_of(target)
    };
    let (nothing, clear) = (arm(3)?, arm(4)?);

    let takes_answer = |instr: &Instruction| {
        instr.mnemonic() == Mnemonic::Lea
            && instr.op0_register() == Register::RCX
            && instr.memory_base() == Register::RBP
            && instr.memory_displacement64() == answer_off
    };
    let is_builtin_check = |instr: &Instruction| {
        instr.mnemonic() == Mnemonic::Cmp
            && instr.op0_kind() == OpKind::Memory
            && instr.memory_base() == Register::RBP
            && instr.memory_displacement64() == answer_off
            && instr.op1_kind() == OpKind::Immediate8to32
            && instr.immediate(1) == PLAN_BUILTIN_COMMAND
    };
    let [check, skip, ..] = &code[nothing..] else {
        return None;
    };
    if !is_builtin_check(check) || skip.mnemonic() != Mnemonic::Jne {
        return None;
    }
    let drop_at = index_of(skip.near_branch64() as u32)?;
    let drops = &code[drop_at..(drop_at + 6).min(code.len())];
    let plan_drop = drops[drops.iter().position(takes_answer)?..]
        .iter()
        .find_map(call_target)?;

    let clears = &code[clear..(clear + 14).min(code.len())];
    let leaves = clears
        .iter()
        .position(|instr| instr.mnemonic() == Mnemonic::Jmp)?;
    if clears[leaves].near_branch64() != check.ip()
        || clears[..leaves].iter().filter_map(call_target).count() != 1
    {
        return None;
    }

    let plan = single(
        (0..switch)
            .filter(|&at| takes_answer(&code[at]))
            .filter_map(|at| code[at..(at + 6).min(switch)].iter().find_map(call_target)),
    )?;
    let (entity, entities_off, box_off, text_off) =
        single((0..switch).filter_map(|at| entity_lookup(&code[at..])))?;
    let enter = solve_chat_enter(pe, index, list_state(&code)?)?;
    Some(ChatSubmit {
        submit: f.begin_rva,
        plan,
        plan_drop,
        entity,
        entities_off,
        box_off,
        text_off,
        enter,
        options: arm(9).and_then(|at| solve_chat_options(pe, &code[at..])),
    })
}

/// ```text
/// call read(&options, ..)
/// call show_and_report(&options, ..)
/// test al, al
/// jne  ..
/// call run_builtin_command
/// ```
fn solve_chat_options(pe: &PeImage, builtin_command: &[Instruction]) -> Option<ChatOptions> {
    let function = |rva: u32| {
        let f = pe.find_function(rva).filter(|f| f.begin_rva == rva)?;
        let code = decode(pe, f);
        let calls: Vec<u32> = code.iter().filter_map(call_target).collect();
        Some((code, calls))
    };
    let is_test = |instr: &Instruction| {
        instr.mnemonic() == Mnemonic::Test && instr.op0_register() == Register::AL
    };
    let shown = builtin_command.iter().take(40).position(is_test)?;
    let mut calls = builtin_command[..shown].iter().rev().filter_map(call_target);
    let (show_and_drop, read) = (calls.next()?, calls.next()?);

    let (code, calls) = function(show_and_drop)?;
    let &[_, show_and_report, drop] = &calls[..] else {
        return None;
    };
    let copies_options = code.iter().any(|instr| {
        instr.mnemonic() == Mnemonic::Mov
            && instr.op0_register() == Register::R8D
            && instr.op1_kind() == OpKind::Immediate32
            && instr.immediate(1) == CHAT_OPTIONS_SIZE
    });
    let (code, calls) = function(show_and_report)?;
    let &[show_wrong, .., _] = &calls[..] else {
        return None;
    };
    let first_call = code.iter().position(|instr| call_target(instr).is_some())?;
    let reports_if_shown = code[first_call..].iter().take(4).any(is_test);
    (copies_options && reports_if_shown).then_some(ChatOptions {
        read,
        show_wrong,
        drop,
    })
}

/// If `code` ends with a jump through a table for the tags from 3 on, returns where in the code
/// that is, the table, and where on the stack the tag is.
fn tag_switch(pe: &PeImage, code: &[Instruction]) -> Option<(usize, u32, u64)> {
    let at = code.len() - 1;
    if code[at].mnemonic() != Mnemonic::Jmp || code[at].op0_kind() != OpKind::Register {
        return None;
    }
    let before = &code[at.saturating_sub(16)..at];
    let table = before.iter().rev().find_map(|instr| rdata_lea(pe, instr))?;
    let from_tag_3 = before.iter().rposition(|instr| {
        instr.mnemonic() == Mnemonic::Lea
            && instr.memory_index() == Register::None
            && instr.memory_displacement64() as i64 == -3
    })?;
    let tag = before[from_tag_3].memory_base();
    let loads_tag = before[..from_tag_3].iter().rev().find(|instr| {
        instr.mnemonic() == Mnemonic::Mov
            && instr.op0_kind() == OpKind::Register
            && instr.op0_register().full_register() == tag
    })?;
    (loads_tag.memory_base() == Register::RBP)
        .then(|| (at, table, loads_tag.memory_displacement64()))
}

/// At the start, with the chat in rcx:
/// ```text
/// cmp  dword [rcx+LIST], 2
/// jne  L
/// ..
/// L: lea rcx, [chat+LIST]
/// call is_empty
/// test al, al
/// jne  ..
/// cmp  byte [chat+PICKS], 0
/// ```
///
/// Returns LIST and PICKS.
fn list_state(code: &[Instruction]) -> Option<(u64, u64)> {
    let at = has_list_check(code)?;
    let list_off = code[at].memory_displacement64();
    let has_list = code.get(at + 1).filter(|jump| jump.mnemonic() == Mnemonic::Jne)?;
    let list = code
        .iter()
        .position(|instr| instr.ip() == has_list.near_branch64())?;
    let [load, call, test, jump, picks, ..] = &code[list..] else {
        return None;
    };
    let picks_off = picks.memory_displacement64();
    let is_check = load.mnemonic() == Mnemonic::Lea
        && load.op0_register() == Register::RCX
        && load.memory_displacement64() == list_off
        && call_target(call).is_some()
        && test.mnemonic() == Mnemonic::Test
        && jump.mnemonic() == Mnemonic::Jne
        && is_memory_cmp(picks, OpKind::Immediate8, 0)
        && picks.memory_base() == load.memory_base()
        && (list_off..list_off + 0x400).contains(&picks_off);
    is_check.then_some((list_off, picks_off))
}

fn is_memory_cmp(instr: &Instruction, kind: OpKind, value: u64) -> bool {
    instr.mnemonic() == Mnemonic::Cmp
        && instr.op0_kind() == OpKind::Memory
        && instr.op1_kind() == kind
        && instr.immediate(1) == value
}

fn has_list_check(code: &[Instruction]) -> Option<usize> {
    code.iter().take(24).position(|instr| {
        is_memory_cmp(instr, OpKind::Immediate8to32, 2) && instr.memory_base() == Register::RCX
    })
}

/// ```text
/// cmp  dword [rcx+LIST], 2
/// je   ..
/// mov  row, [chat+ROW]
/// cmp  row, [chat+ROWS+8]
/// jae  ..
/// imul at, row, SIZE
/// add  at, [chat+ROWS]
/// ..
/// cmp  byte [chat+PICKS], 1
/// jne  close_list_and_submit
/// ```
fn solve_chat_enter(
    pe: &PeImage,
    index: &SectionIndex<'_>,
    (list_off, picks_off): (u64, u64),
) -> Option<ChatEnter> {
    let picks_u32 = u32::try_from(picks_off).ok()?;
    let functions: FxHashSet<u32> = index
        .text
        .cmp_byte_disp32_1_sites(picks_u32)
        .into_iter()
        .filter_map(|site| pe.find_function(site))
        .map(|f| f.begin_rva)
        .collect();
    single(functions.into_iter().filter_map(|rva| {
        let code = decode(pe, pe.find_function(rva)?);
        let at = has_list_check(&code)?;
        if code[at].memory_displacement64() != list_off {
            return None;
        }
        let [skip, load, check, leave, size, add, ..] = &code[at + 1..] else {
            return None;
        };
        let row_off = load.memory_displacement64();
        let is_row = skip.mnemonic() == Mnemonic::Je
            && load.mnemonic() == Mnemonic::Mov
            && load.op0_register().size() == 8
            && load.op1_kind() == OpKind::Memory
            && (list_off..picks_off).contains(&row_off)
            && check.mnemonic() == Mnemonic::Cmp
            && check.op0_register() == load.op0_register()
            && check.memory_base() == load.memory_base()
            && leave.mnemonic() == Mnemonic::Jae
            && size.mnemonic() == Mnemonic::Imul
            && size.op1_register() == load.op0_register()
            && add.mnemonic() == Mnemonic::Add
            && add.memory_displacement64() + 8 == check.memory_displacement64();
        let may_submit = code.windows(2).any(|pair| {
            is_memory_cmp(&pair[0], OpKind::Immediate8, 1)
                && pair[0].memory_displacement64() == picks_off
                && pair[1].mnemonic() == Mnemonic::Jne
        });
        (is_row && may_submit).then_some(ChatEnter {
            rva,
            picks_off: picks_off as usize,
            row_off: row_off as usize,
        })
    }))
}

/// ```text
/// add  rcx, ENTITIES
/// mov  edx, [chat+BOX]
/// mov  r8d, [chat+BOX+4]
/// call entity
/// test rax, rax
/// ..
/// mov  a, rax
/// ..
/// mov  b, [a+TEXT]
/// mov  c, [a+TEXT+8]
/// ```
fn entity_lookup(code: &[Instruction]) -> Option<(u32, usize, usize, usize)> {
    let [add, first, second, call, test, ..] = code else {
        return None;
    };
    let loads = |instr: &Instruction, register: Register| {
        instr.mnemonic() == Mnemonic::Mov
            && instr.op0_register() == register
            && instr.op1_kind() == OpKind::Memory
    };
    let is_lookup = add.mnemonic() == Mnemonic::Add
        && add.op0_register() == Register::RCX
        && add.op1_kind() == OpKind::Immediate8to64
        && loads(first, Register::EDX)
        && loads(second, Register::R8D)
        && first.memory_base() == second.memory_base()
        && second.memory_displacement64() == first.memory_displacement64() + 4
        && test.mnemonic() == Mnemonic::Test
        && test.op0_register() == Register::RAX;
    if !is_lookup {
        return None;
    }
    let entities_off = add.immediate(1) as usize;
    let is_offset = entities_off % 8 == 0 && (8..0x400).contains(&entities_off);
    let after = &code[5..code.len().min(30)];
    let kept = after.iter().find(|instr| {
        instr.mnemonic() == Mnemonic::Mov
            && instr.op0_kind() == OpKind::Register
            && instr.op1_kind() == OpKind::Register
            && instr.op1_register() == Register::RAX
    })?;
    let text_off = after.windows(2).find_map(|pair| {
        let loads_text = pair.iter().all(|instr| {
            instr.mnemonic() == Mnemonic::Mov
                && instr.op0_kind() == OpKind::Register
                && instr.op0_register().size() == 8
                && instr.op1_kind() == OpKind::Memory
                && instr.memory_base() == kept.op0_register()
        });
        let [ptr, len] = [&pair[0], &pair[1]].map(|instr| instr.memory_displacement64());
        (loads_text && len == ptr + 8).then_some(ptr as usize)
    })?;
    let box_off = first.memory_displacement64() as usize;
    call_target(call)
        .filter(|_| is_offset)
        .map(|entity| (entity, entities_off, box_off, text_off))
}
