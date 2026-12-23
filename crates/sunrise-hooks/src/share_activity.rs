//! Finds "Share my activity": how the switch in Discord's activity panel reads and changes it.

use iced_x86::{Instruction, Mnemonic, OpKind, Register};
use memchr::memmem;
use rayon::prelude::*;
use rustc_hash::FxHashSet;
use sunrise_abi::{
    LocatorTable, OFF_ACCOUNT_SESSION, OFF_USER_SETTINGS, OFF_USER_SETTINGS_LOADED,
    RVA_APPLY_USER_SETTINGS, RVA_SET_USER_SETTING, RVA_SHARE_ACTIVITY, RVA_SHARES_ACTIVITY, RVA_USER_SETTINGS_DROP,
    RVA_USER_SETTINGS_READ,
};

use crate::account_actions::{calls, code_at, functions_with};
use crate::chat_commands::{call_target, rdata_lea, single};
use crate::pe::PeImage;

const SHARE_SWITCH: &[u8] = b"sharing-popout-switch";
const SHARE_SETTING: &[u8] = b"status.show_current_game";
const SHARE_CLOSURE_SIZE: u64 = 0x20;
const FUTURE_SIZE: u64 = 0x10;
const MAX_CALLS_AFTER_SWITCH: usize = 24;
/// The lock in front of what Discord knows about an account.
const LOCK_SIZE: usize = 0x10;
const CHUNK: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ShareActivity {
    switch: u32,
    /// Changes any of the user's settings.
    set_setting: u32,
    read: u32,
    drop: u32,
    is_on: u32,
    settings_off: usize,
    /// Takes over the settings that Discord's server sends, for whatever reason it does.
    apply: u32,
    loaded_off: usize,
    session_off: usize,
}

pub(crate) fn add_locators(pe: &PeImage, table: &mut LocatorTable) {
    let Some(share) = solve(pe) else {
        return;
    };
    for (key, rva) in [
        (RVA_SHARE_ACTIVITY, share.switch),
        (RVA_SET_USER_SETTING, share.set_setting),
        (RVA_USER_SETTINGS_READ, share.read),
        (RVA_USER_SETTINGS_DROP, share.drop),
        (RVA_SHARES_ACTIVITY, share.is_on),
        (RVA_APPLY_USER_SETTINGS, share.apply),
    ] {
        table.rvas.insert(key.to_owned(), rva.into());
    }
    for (key, off) in [
        (OFF_USER_SETTINGS, share.settings_off),
        (OFF_USER_SETTINGS_LOADED, share.loaded_off),
        (OFF_ACCOUNT_SESSION, share.session_off),
    ] {
        table.struct_offsets.insert(key.to_owned(), off);
    }
}

pub(crate) fn is_found(table: &LocatorTable) -> bool {
    [
        RVA_SHARE_ACTIVITY,
        RVA_SET_USER_SETTING,
        RVA_USER_SETTINGS_READ,
        RVA_USER_SETTINGS_DROP,
        RVA_SHARES_ACTIVITY,
        RVA_APPLY_USER_SETTINGS,
    ]
    .iter()
    .all(|key| table.rva(key).is_some())
        && table.offset(OFF_USER_SETTINGS).is_some()
        && table.offset(OFF_USER_SETTINGS_LOADED).is_some()
        && table.offset(OFF_ACCOUNT_SESSION).is_some()
}

fn solve(pe: &PeImage) -> Option<ShareActivity> {
    let popout = code_at(pe, single(functions_with(pe, SHARE_SWITCH).into_iter())?);
    let (switch, set_setting) = solve_switch(pe, &popout)?;
    let (at, is_on, field) = popout.iter().enumerate().find_map(|(at, instr)| {
        let rva = call_target(instr)?;
        Some((at, rva, setting_field(pe, rva)?))
    })?;
    let settings_off = settings_offset(&popout[..at])?;
    let read = popout[..at].iter().rev().find_map(call_target)?;
    let drop = calls(&popout[at + 1..]).next()?;
    let is_found = writes_field(pe, set_setting, field)
        && reads_account_data(pe, read)
        && code_at(pe, drop)
            .iter()
            .any(|instr| instr.mnemonic() == Mnemonic::Xadd && instr.has_lock_prefix());
    let (apply, loaded_off) = solve_apply(pe, settings_off)?;
    let session_off = solve_session(pe, loaded_off)?;
    is_found.then_some(ShareActivity {
        switch,
        set_setting,
        read,
        drop,
        is_on,
        settings_off,
        apply,
        loaded_off,
        session_off,
    })
}

/// Before it replaces the settings, it notes that they are no longer Discord's defaults.
fn solve_apply(pe: &PeImage, settings_off: usize) -> Option<(u32, usize)> {
    let settings = settings_off.checked_sub(LOCK_SIZE)? as u32;
    let functions = functions_with_offset(pe, settings, |before| {
        matches!(*before, [0x48..=0x4F, 0x8D, _])
    });
    single(functions.into_iter().filter_map(|rva| {
        let code = code_at(pe, rva);
        let takes_a_kind = code.iter().take(24).any(|instr| {
            instr.mnemonic() == Mnemonic::Cmp
                && instr.op0_kind() == OpKind::Register
                && instr.op0_register() == Register::DL
        });
        let loaded = code.windows(2).find_map(|pair| {
            let (set, settings_at) = (&pair[0], &pair[1]);
            let is_loaded_flag = set.mnemonic() == Mnemonic::Mov
                && set.op0_kind() == OpKind::Memory
                && set.op1_kind() == OpKind::Immediate8
                && set.immediate8() == 1
                && settings_at.mnemonic() == Mnemonic::Lea
                && settings_at.memory_displacement64() == u64::from(settings)
                && settings_at.memory_base() == set.memory_base();
            is_loaded_flag.then(|| set.memory_displacement64() as usize)
        })?;
        takes_a_kind.then_some((rva, loaded + LOCK_SIZE))
    }))
}

/// Locks what Discord knows about the account of a client, for reading.
fn reads_account_data(pe: &PeImage, rva: u32) -> bool {
    matches!(
        pe.slice_rva(rva, 15),
        Some([
            0x48, 0x8B, 0x02, // mov rax, [rdx]
            0x48, 0x8B, 0x90, _, _, _, _, // mov rdx, [rax + data]
            0x48, 0x83, 0xC2, 0x10, // add rdx, 0x10
            0xE9,
        ])
    )
}

/// Where the status settings and the switch in them are, read from the function that takes the
/// user's settings and answers whether it is on. It is on unless it was turned off.
fn setting_field(pe: &PeImage, rva: u32) -> Option<(u32, u32)> {
    let [
        0x83, 0xB9, g0, g1, g2, g3, 0x02, // cmp dword [rcx + group], 2
        0x0F, 0x94, 0xC2, // sete dl
        0x80, 0xB9, f0, f1, f2, f3, 0x00, // cmp byte [rcx + field], 0
        0x0F, 0x95, 0xC0, // setne al
        0x08, 0xD0, // or al, dl
        0xC3,
    ] = *pe.slice_rva(rva, 23)?
    else {
        return None;
    };
    Some((
        u32::from_le_bytes([g0, g1, g2, g3]),
        u32::from_le_bytes([f0, f1, f2, f3]),
    ))
}

/// Discord loads this right before it adds where the account's data is.
fn settings_offset(before_call: &[Instruction]) -> Option<usize> {
    let [.., load, add] = before_call else {
        return None;
    };
    (load.mnemonic() == Mnemonic::Mov
        && load.op0_register() == Register::ECX
        && load.op1_kind() == OpKind::Immediate32
        && add.mnemonic() == Mnemonic::Add
        && add.op0_register() == Register::RCX
        && add.op1_kind() == OpKind::Memory)
        .then(|| load.immediate32() as usize)
}

/// Whether what changes the setting writes the same field.
fn writes_field(pe: &PeImage, set_setting: u32, (group, field): (u32, u32)) -> bool {
    let is_at = |instr: &Instruction, offset: u32| {
        instr.op0_kind() == OpKind::Memory && instr.memory_displacement64() == u64::from(offset)
    };
    code_at(pe, set_setting)
        .iter()
        .filter(|instr| instr.mnemonic() == Mnemonic::Lea && instr.is_ip_rel_memory_operand())
        .map(|instr| instr.ip_rel_memory_address() as u32)
        .filter(|rva| pe.text.contains_rva(*rva))
        .any(|rva| {
            let code = code_at(pe, rva);
            code.iter()
                .any(|instr| instr.mnemonic() == Mnemonic::Cmp && is_at(instr, group))
                && code.iter().any(|instr| {
                    instr.mnemonic() == Mnemonic::Mov
                        && is_at(instr, field)
                        && instr.op1_kind() == OpKind::Register
                        && instr.op1_register().size() == 1
                })
        })
}

/// A trait object starts with how to drop it, its size and its alignment.
fn vtable_functions<const N: usize>(pe: &PeImage, vtable: u32, size: u64) -> Option<[u32; N]> {
    let word = |at: u32| pe.read_u64_rva(vtable + at * 8);
    let is_vtable = vtable % 8 == 0 && word(1)? == size && word(2)? == 8;
    let mut functions = [0; N];
    for (at, function) in functions.iter_mut().enumerate() {
        let rva = pe.va_to_rva(word(3 + at as u32)?)?;
        *function = pe.text.contains_rva(rva).then_some(rva)?;
    }
    is_vtable.then_some(functions)
}

fn rdata_leas(pe: &PeImage, rva: u32) -> Vec<u32> {
    code_at(pe, rva)
        .iter()
        .filter_map(|instr| rdata_lea(pe, instr))
        .collect()
}

/// What runs when the switch is flipped, and what that calls to change the setting. None unless
/// the setting has the right name.
fn solve_switch(pe: &PeImage, popout: &[Instruction]) -> Option<(u32, u32)> {
    let switch = popout.iter().position(|instr| {
        rdata_lea(pe, instr).and_then(|rva| pe.slice_rva(rva, SHARE_SWITCH.len()))
            == Some(SHARE_SWITCH)
    })?;
    single(
        calls(&popout[switch..])
            .take(MAX_CALLS_AFTER_SWITCH)
            .flat_map(|rva| rdata_leas(pe, rva))
            .filter_map(|vtable| {
                let [_, call_mut, call] = vtable_functions(pe, vtable, SHARE_CLOSURE_SIZE)?;
                Some((call, share_switch_setter(pe, call).filter(|_| call_mut == call)?))
            }),
    )
}

/// The closure holds the client, both parts of the account id, and whether the status changes too.
fn share_switch_setter(pe: &PeImage, rva: u32) -> Option<u32> {
    let code = code_at(pe, rva);
    let reads: Vec<(u64, usize)> = code
        .iter()
        .take_while(|instr| call_target(instr).is_none())
        .filter(|instr| instr.mnemonic() == Mnemonic::Mov && instr.memory_base() == Register::RCX)
        .map(|instr| (instr.memory_displacement64(), instr.memory_size().size()))
        .collect();
    if reads != [(0, 8), (0x8, 8), (0x10, 8), (0x18, 1)] {
        return None;
    }
    calls(&code_at(pe, calls(&code).next()?))
        .flat_map(|rva| rdata_leas(pe, rva))
        .filter_map(|vtable| vtable_functions(pe, vtable, FUTURE_SIZE))
        .find_map(|[poll]| share_setter(pe, poll))
}

fn share_setter(pe: &PeImage, poll: u32) -> Option<u32> {
    let code = code_at(pe, poll);
    let at = code.iter().position(|instr| call_target(instr).is_some())?;
    let setting = code[..at].iter().rev().find(|instr| {
        instr.mnemonic() == Mnemonic::Mov
            && instr.op0_kind() == OpKind::Register
            && instr.op0_register().full_register() == Register::R8
    })?;
    if setting.op1_kind() != OpKind::Immediate8 {
        return None;
    }
    let set_bool = code_at(pe, call_target(&code[at])?);
    calls(&set_bool).find(|&rva| {
        let called: FxHashSet<u32> = calls(&code_at(pe, rva)).collect();
        called
            .into_iter()
            .any(|names| setting_name(pe, names, setting.immediate8()) == Some(SHARE_SETTING))
    })
}

/// Discord names a setting with a list of lengths and a list of where the names are.
fn setting_name(pe: &PeImage, names: u32, setting: u8) -> Option<&[u8]> {
    let [
        0x0F, 0xB6, 0xC1, // movzx eax, cl
        0x48, 0x8D, 0x0D, l0, l1, l2, l3, // lea rcx, [lengths]
        0x0F, 0xB6, 0x14, 0x08, // movzx edx, byte [rax + rcx]
        0x48, 0x8D, 0x0D, p0, p1, p2, p3, // lea rcx, [places]
        0x48, 0x63, 0x04, 0x81, // movsxd rax, dword [rcx + rax * 4]
        0x48, 0x01, 0xC8, // add rax, rcx
        0xC3,
    ] = *pe.slice_rva(names, 29)?
    else {
        return None;
    };
    let setting = u32::from(setting);
    let lengths = (names + 10).wrapping_add_signed(i32::from_le_bytes([l0, l1, l2, l3]));
    let places = (names + 21).wrapping_add_signed(i32::from_le_bytes([p0, p1, p2, p3]));
    let [len] = *pe.slice_rva(lengths.checked_add(setting)?, 1)? else {
        return None;
    };
    let place = pe.read_u32_rva(places.checked_add(setting * 4)?)?;
    pe.slice_rva(places.wrapping_add(place), len.into())
}

/// Functions with an instruction that ends in this offset. `is_wanted` gets the bytes before it.
fn functions_with_offset(
    pe: &PeImage,
    offset: u32,
    is_wanted: impl Fn(&[u8; 3]) -> bool + Sync,
) -> FxHashSet<u32> {
    let wanted = offset.to_le_bytes();
    let text = pe.text_bytes();
    (0..text.len().div_ceil(CHUNK))
        .into_par_iter()
        .flat_map_iter(|chunk| {
            let start = chunk * CHUNK;
            let end = (start + CHUNK + wanted.len() - 1).min(text.len());
            memmem::find_iter(&text[start..end], &wanted)
                .filter_map(|at| {
                    let before = text[..start + at].last_chunk()?;
                    let site = pe.text.virtual_address + (start + at) as u32;
                    is_wanted(before).then(|| pe.find_function(site)).flatten()
                })
                .map(|f| f.begin_rva)
                .collect::<Vec<_>>()
        })
        .collect()
}

/// READY brings the settings as well, but does not note it there. So before Discord looks at that
/// note, it checks whether there is a session, which READY starts.
fn solve_session(pe: &PeImage, loaded_off: usize) -> Option<usize> {
    let loaded = loaded_off.checked_sub(LOCK_SIZE)? as u32;
    let session = single(
        functions_with_offset(pe, loaded, |_| true)
            .into_iter()
            .flat_map(|rva| {
                let code = code_at(pe, rva);
                code.windows(3)
                    .filter_map(|run| session_check(run, loaded))
                    .collect::<Vec<_>>()
            }),
    )?;
    Some(session as usize + LOCK_SIZE)
}

fn session_check(run: &[Instruction], loaded: u32) -> Option<u64> {
    let [has_session, jump, is_loaded] = run else {
        return None;
    };
    let is_check = has_session.mnemonic() == Mnemonic::Cmp
        && has_session.op0_kind() == OpKind::Memory
        && has_session.memory_size().size() == 8
        && has_session.op1_kind() == OpKind::Immediate8to64
        && has_session.immediate(1) == u64::MAX
        && jump.mnemonic() == Mnemonic::Jne
        && matches!(is_loaded.mnemonic(), Mnemonic::Movzx | Mnemonic::Cmp)
        && is_loaded.memory_displacement64() == u64::from(loaded)
        && is_loaded.memory_base() == has_session.memory_base();
    is_check.then(|| has_session.memory_displacement64())
}
