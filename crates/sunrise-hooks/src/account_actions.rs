use iced_x86::{Instruction, Mnemonic, OpKind, Register};
use sunrise_abi::{
    LocatorTable, OFF_ACCOUNT_CLIENT, OFF_ACCOUNT_COUNT, OFF_ACCOUNT_ID, OFF_APP_PENDING_UPDATES,
    RVA_ACCOUNT_GENERATION, RVA_ACCOUNTS, RVA_APP_BORROW_DROP, RVA_APP_FINISH_UPDATE,
    RVA_FIRST_ACCOUNT, SunriseCaps,
};

use crate::chat_commands::{call_target, decode, single};
use crate::pe::PeImage;
use crate::share_activity;
use crate::solver::SectionIndex;

const NO_WINDOW_WARNING: &[u8] = b"call isn't bound to an account window; using the first account";

pub(crate) const RDATA_ANCHORS: &[&[u8]] = &[NO_WINDOW_WARNING];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Accounts {
    list: u32,
    first: u32,
    generation: u32,
    count_off: usize,
    client_off: usize,
    id_off: usize,
}

pub(crate) fn add_account_locators(
    pe: &PeImage,
    index: &SectionIndex<'_>,
    table: &mut LocatorTable,
) {
    if let Some(accounts) = solve_accounts(pe, index) {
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
    share_activity::add_locators(pe, index, table);
}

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

pub(crate) fn code_at(pe: &PeImage, rva: u32) -> Vec<Instruction> {
    pe.find_function(rva)
        .filter(|f| f.begin_rva == rva)
        .map(|f| decode(pe, f))
        .unwrap_or_default()
}

pub(crate) fn calls(code: &[Instruction]) -> impl Iterator<Item = u32> + '_ {
    code.iter().filter_map(call_target)
}

fn zero_check(instr: &Instruction) -> Option<(Register, u64)> {
    (instr.mnemonic() == Mnemonic::Cmp
        && instr.op0_kind() == OpKind::Memory
        && instr.memory_size().size() == 8
        && instr.op1_kind() != OpKind::Register
        && instr.immediate(1) == 0)
        .then(|| (instr.memory_base(), instr.memory_displacement64()))
}

fn solve_accounts(pe: &PeImage, index: &SectionIndex<'_>) -> Option<Accounts> {
    let fallback = single(
        index
            .rdata
            .functions_with(pe, index.text, NO_WINDOW_WARNING)
            .into_iter(),
    )?;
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
    let (generation, client_off, id_off) = solve_account_id(pe, index)?;
    Some(Accounts {
        list,
        first,
        generation,
        count_off: count_off as usize,
        client_off,
        id_off,
    })
}

fn solve_account_id(pe: &PeImage, index: &SectionIndex<'_>) -> Option<(u32, usize, usize)> {
    const START_LEN: usize = 8;
    const END: [u8; 12] = [
        0x48, 0x89, 0xC2, 0x48, 0x89, 0xF0, 0x48, 0x83, 0xC4, 0x20, 0x5E, 0xC3,
    ];
    const CALL_END: usize = 18;
    const LEN: usize = CALL_END + END.len();
    let found = index
        .text
        .account_id_sites()
        .iter()
        .copied()
        .filter_map(|site| {
            let code = pe.slice_rva(site, LEN)?;
            let [id, 0x48, 0x83, 0xC1, client, 0xE8, call @ ..] = &code[START_LEN..CALL_END]
            else {
                return None;
            };
            let next = site.wrapping_add(CALL_END as u32);
            let call = i32::from_le_bytes(call.try_into().ok()?);
            (code[CALL_END..] == END).then_some((
                next.wrapping_add_signed(call),
                usize::from(*client),
                usize::from(*id),
            ))
        });
    single(found)
}
