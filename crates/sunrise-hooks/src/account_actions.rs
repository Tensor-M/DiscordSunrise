//! Finds how Discord's own switches change something on the account that is signed in.

use iced_x86::{Instruction, Mnemonic, OpKind, Register};
use memchr::memmem;
use rayon::prelude::*;
use rustc_hash::FxHashSet;
use sunrise_abi::{
    LocatorTable, OFF_ACCOUNT_CLIENT, OFF_ACCOUNT_COUNT, OFF_ACCOUNT_ID, OFF_APP_PENDING_UPDATES,
    RVA_ACCOUNT_GENERATION, RVA_ACCOUNTS, RVA_APP_BORROW_DROP, RVA_APP_FINISH_UPDATE,
    RVA_FIRST_ACCOUNT, SunriseCaps,
};

use crate::chat_commands::{call_target, decode, single};
use crate::pe::PeImage;
use crate::share_activity;
use crate::solver::rdata_lea_sites;

const NO_WINDOW_WARNING: &[u8] = b"call isn't bound to an account window; using the first account";
const CHUNK: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Accounts {
    list: u32,
    first: u32,
    generation: u32,
    count_off: usize,
    client_off: usize,
    id_off: usize,
}

pub(crate) fn add_account_locators(pe: &PeImage, table: &mut LocatorTable) {
    if let Some(accounts) = solve_accounts(pe) {
        for (key, rva) in [
            (RVA_ACCOUNTS, accounts.list),
            (RVA_FIRST_ACCOUNT, accounts.first),
            (RVA_ACCOUNT_GENERATION, accounts.generation),
        ] {
            table.rvas.insert(key.to_owned(), rva.into());
        }
        for (key, off) in [
            (OFF_ACCOUNT_COUNT, accounts.count_off),
            (OFF_ACCOUNT_CLIENT, accounts.client_off),
            (OFF_ACCOUNT_ID, accounts.id_off),
        ] {
            table.struct_offsets.insert(key.to_owned(), off);
        }
    }
    share_activity::add_locators(pe, table);
}

/// Whether Sunrise can reach the account that is signed in.
pub(crate) fn has_account(table: &LocatorTable, caps: SunriseCaps) -> bool {
    [
        RVA_ACCOUNTS,
        RVA_FIRST_ACCOUNT,
        RVA_ACCOUNT_GENERATION,
        RVA_APP_FINISH_UPDATE,
        RVA_APP_BORROW_DROP,
    ]
    .iter()
    .all(|key| table.rva(key).is_some())
        && [
            OFF_ACCOUNT_COUNT,
            OFF_ACCOUNT_CLIENT,
            OFF_ACCOUNT_ID,
            OFF_APP_PENDING_UPDATES,
        ]
        .iter()
        .all(|key| table.offset(key).is_some())
        && caps.contains(SunriseCaps::INVALIDATOR_PACING)
}

pub(crate) fn resolved_caps(table: &LocatorTable, caps: SunriseCaps) -> SunriseCaps {
    if has_account(table, caps) && share_activity::is_found(table) {
        SunriseCaps::SHOW_ACTIVITY
    } else {
        SunriseCaps::empty()
    }
}

pub(crate) fn functions_with(pe: &PeImage, text: &[u8]) -> FxHashSet<u32> {
    let rdata_rva = pe.rdata.virtual_address;
    memmem::find_iter(pe.rdata_bytes(), text)
        .flat_map(|at| rdata_lea_sites(pe, rdata_rva + at as u32))
        .filter_map(|site| Some(pe.find_function(site)?.begin_rva))
        .collect()
}

pub(crate) fn code_at(pe: &PeImage, rva: u32) -> Vec<Instruction> {
    pe.find_function(rva)
        .filter(|f| f.begin_rva == rva)
        .map(|f| decode(pe, f))
        .unwrap_or_default()
}

pub(crate) fn calls(code: &[Instruction]) -> impl Iterator<Item = u32> + '_ {
    code.iter().filter_map(call_target)
}

/// The base and the offset in `cmp qword [base + offset], 0`.
fn zero_check(instr: &Instruction) -> Option<(Register, u64)> {
    (instr.mnemonic() == Mnemonic::Cmp
        && instr.op0_kind() == OpKind::Memory
        && instr.memory_size().size() == 8
        && instr.op1_kind() != OpKind::Register
        && instr.immediate(1) == 0)
        .then(|| (instr.memory_base(), instr.memory_displacement64()))
}

fn solve_accounts(pe: &PeImage) -> Option<Accounts> {
    let fallback = single(functions_with(pe, NO_WINDOW_WARNING).into_iter())?;
    let code = code_at(pe, fallback);
    let start = code.iter().position(|instr| call_target(instr).is_some())?;
    let list = call_target(&code[start])?;
    let counts: Vec<u64> = code[start..(start + 12).min(code.len())]
        .iter()
        .filter_map(|instr| Some(zero_check(instr)?.1))
        .collect();
    let [_, count_off] = counts[..] else {
        return None;
    };
    let first = single(calls(&code).filter(|&rva| {
        rva != list
            && code_at(pe, rva)
                .iter()
                .take(20)
                .any(|instr| zero_check(instr) == Some((Register::RCX, count_off)))
    }))?;
    let (generation, client_off, id_off) = solve_account_id(pe)?;
    Some(Accounts {
        list,
        first,
        generation,
        count_off: count_off as usize,
        client_off,
        id_off,
    })
}

/// Reads the offsets from the function that takes an account and returns both parts of its id.
fn solve_account_id(pe: &PeImage) -> Option<(u32, usize, usize)> {
    // push rsi; sub rsp, 0x20; mov rsi, [rcx + id]; add rcx, client; call generation
    const START: [u8; 8] = [0x56, 0x48, 0x83, 0xEC, 0x20, 0x48, 0x8B, 0x71];
    // mov rdx, rax; mov rax, rsi; add rsp, 0x20; pop rsi; ret
    const END: [u8; 12] = [
        0x48, 0x89, 0xC2, 0x48, 0x89, 0xF0, 0x48, 0x83, 0xC4, 0x20, 0x5E, 0xC3,
    ];
    const CALL_END: usize = 18;
    const LEN: usize = CALL_END + END.len();
    let text = pe.text_bytes();
    let found: Vec<(u32, usize, usize)> = (0..text.len().div_ceil(CHUNK))
        .into_par_iter()
        .flat_map_iter(|chunk| {
            let start = chunk * CHUNK;
            let end = (start + CHUNK + LEN - 1).min(text.len());
            memmem::find_iter(&text[start..end], &START)
                .filter_map(|at| {
                    let code = text[start..end].get(at..at + LEN)?;
                    let [id, 0x48, 0x83, 0xC1, client, 0xE8, call @ ..] =
                        &code[START.len()..CALL_END]
                    else {
                        return None;
                    };
                    let next = pe.text.virtual_address + (start + at + CALL_END) as u32;
                    let call = i32::from_le_bytes(call.try_into().ok()?);
                    (code[CALL_END..] == END).then_some((
                        next.wrapping_add_signed(call),
                        usize::from(*client),
                        usize::from(*id),
                    ))
                })
                .collect::<Vec<_>>()
        })
        .collect();
    single(found.into_iter())
}
