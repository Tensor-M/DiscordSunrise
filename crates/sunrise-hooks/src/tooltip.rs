//! Finds how Discord puts a tooltip on something that can be clicked.

use iced_x86::{Instruction, Mnemonic, OpKind, Register};
use memchr::memmem;
use rustc_hash::FxHashSet;
use sunrise_abi::{
    LocatorTable, OFF_CLICKABLE_DIV, OFF_CLICKABLE_TAB_STOP, RVA_CLICKABLE_NEW,
    RVA_CLICKABLE_TOOLTIP, RVA_GPUI_DIV_NEW, RVA_TITLE_BAR_BUTTON, RVA_TOOLTIP_INTO_ANY,
};

use crate::account_actions::{calls, code_at};
use crate::chat_commands::{call_target, single};
use crate::pe::PeImage;
use crate::solver::{find_direct_callers_batch, lea_sites};

const TOOLTIP_FILE: &[u8] = b"leyline/src\\hosted\\tooltip.rs";
const PATH_START: &[u8] = b"external/+";
const MAX_PATH_LEN: usize = 256;
const DIV_SIZE: u32 = 136;
const MAX_WRAPPER_LEN: usize = 32;

struct Tooltip {
    /// Takes a name and what it is called for screen readers.
    new_clickable: u32,
    /// Puts a text on a clickable. The result is something else, with a function of its own.
    add_text: u32,
    into_any: u32,
    /// In a clickable: the element itself.
    div_off: usize,
    /// In a clickable: whether the Tab key stops there.
    tab_stop_off: usize,
}

pub(crate) fn add_locators(pe: &PeImage, table: &mut LocatorTable) {
    let (Some(button), Some(new_div)) = (table.rva(RVA_TITLE_BAR_BUTTON), table.rva(RVA_GPUI_DIV_NEW))
    else {
        return;
    };
    let Some(tooltip) = solve(pe, button as u32, new_div as u32) else {
        return;
    };
    for (key, rva) in [
        (RVA_CLICKABLE_NEW, tooltip.new_clickable),
        (RVA_CLICKABLE_TOOLTIP, tooltip.add_text),
        (RVA_TOOLTIP_INTO_ANY, tooltip.into_any),
    ] {
        table.rvas.insert(key.to_owned(), rva.into());
    }
    for (key, offset) in [
        (OFF_CLICKABLE_DIV, tooltip.div_off),
        (OFF_CLICKABLE_TAB_STOP, tooltip.tab_stop_off),
    ] {
        table.struct_offsets.insert(key.to_owned(), offset);
    }
}

fn solve(pe: &PeImage, title_bar_button: u32, new_div: u32) -> Option<Tooltip> {
    let (into_any, callers) = solve_into_any(pe)?;
    let used: FxHashSet<u32> = callers
        .into_iter()
        .filter_map(|site| pe.find_function(site))
        .flat_map(|f| calls(&code_at(pe, f.begin_rva)).collect::<Vec<_>>())
        .collect();
    let add_text = single(used.iter().copied().filter(|&rva| adds_text(&code_at(pe, rva))))?;
    let (new_clickable, div_off) = single(
        calls(&code_at(pe, title_bar_button))
            .filter(|rva| used.contains(rva))
            .filter_map(|rva| Some((rva, clickable_div(&code_at(pe, rva), new_div)?))),
    )?;
    Some(Tooltip {
        new_clickable,
        add_text,
        into_any,
        div_off,
        tab_stop_off: tab_stop(&code_at(pe, new_clickable))?,
    })
}

/// The short function in Discord's tooltip file that others call, and where they do.
fn solve_into_any(pe: &PeImage) -> Option<(u32, Vec<u32>)> {
    let rdata = pe.rdata_bytes();
    let rdata_rva = pe.rdata.virtual_address;
    let file = memmem::find(rdata, TOOLTIP_FILE)?;
    let around = file.saturating_sub(MAX_PATH_LEN);
    let path = around + memmem::rfind(&rdata[around..file], PATH_START)?;
    let path_va = pe.image_base + u64::from(rdata_rva) + path as u64;
    let locations: FxHashSet<u32> = memmem::find_iter(rdata, &path_va.to_le_bytes())
        .map(|at| rdata_rva + at as u32)
        .collect();
    let functions: FxHashSet<u32> = lea_sites(pe, |target| locations.contains(&target))
        .into_iter()
        .filter_map(|(site, _)| Some(pe.find_function(site)?.begin_rva))
        .filter(|&rva| code_at(pe, rva).len() <= MAX_WRAPPER_LEN)
        .collect();
    let functions: Vec<u32> = functions.into_iter().collect();
    let mut called = find_direct_callers_batch(pe, &functions)
        .into_iter()
        .filter(|(_, sites)| !sites.is_empty());
    called.next().filter(|_| called.next().is_none())
}

fn uses(instr: &Instruction, register: Register) -> bool {
    (0..instr.op_count()).any(|op| {
        instr.op_kind(op) == OpKind::Register
            && instr.op_register(op).full_register() == register
    }) || instr.memory_base() == register
        || instr.memory_index() == register
}

/// It hands the clickable and the text on as it got them, with where and how to show it.
fn adds_text(code: &[Instruction]) -> bool {
    code.len() <= MAX_WRAPPER_LEN
        && calls(code).count() == 1
        && code
            .iter()
            .any(|instr| instr.mnemonic() == Mnemonic::Lea && instr.op0_register() == Register::R9)
        && !code
            .iter()
            .any(|instr| uses(instr, Register::RDX) || uses(instr, Register::R8))
}

/// Where a function that makes a clickable copies the element to.
fn clickable_div(code: &[Instruction], new_div: u32) -> Option<usize> {
    calls(code).find(|rva| *rva == new_div)?;
    single(code.windows(6).filter_map(|window| {
        let (call, before) = window.split_last()?;
        call_target(call)?;
        before.iter().find(|instr| {
            instr.mnemonic() == Mnemonic::Mov
                && instr.op0_kind() == OpKind::Register
                && instr.op0_register() == Register::R8D
                && instr.op1_kind() == OpKind::Immediate32
                && instr.immediate32() == DIV_SIZE
        })?;
        before
            .iter()
            .find(|instr| {
                instr.mnemonic() == Mnemonic::Lea
                    && instr.op0_register() == Register::RCX
                    && !matches!(instr.memory_base(), Register::RSP | Register::RBP)
            })
            .map(|instr| instr.memory_displacement64() as usize)
    }))
}

/// The only flag that a new clickable has on.
fn tab_stop(code: &[Instruction]) -> Option<usize> {
    single(code.iter().filter_map(|instr| {
        let is_flag = instr.mnemonic() == Mnemonic::Mov
            && instr.op0_kind() == OpKind::Memory
            && instr.op1_kind() == OpKind::Immediate8
            && instr.immediate8() == 1
            && !matches!(instr.memory_base(), Register::RSP | Register::RBP);
        is_flag.then(|| instr.memory_displacement64() as usize)
    }))
}
