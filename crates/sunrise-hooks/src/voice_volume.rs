//! Finds how Discord reads, changes and sends how loud a person or a stream is, and the numbers
//! that end its volume sliders at 200%.

use iced_x86::{Code, Instruction, Mnemonic, OpKind, Register};
use memchr::memmem;
use rayon::prelude::*;
use rustc_hash::FxHashSet;
use sunrise_abi::{
    GLOBAL_VOLUME_SLIDERS, LocatorTable, RVA_ACCOUNT_BY_ID, RVA_ACCOUNT_GENERATION, RVA_ACCOUNTS,
    RVA_VOLUME_APPLY_PERSON, RVA_VOLUME_APPLY_STREAM, RVA_VOLUME_GET_PERSON,
    RVA_VOLUME_GET_STREAM, RVA_VOLUME_MAX_DRAG, RVA_VOLUME_MAX_FILL, RVA_VOLUME_MAX_KEYS,
    RVA_VOLUME_MAX_MENU, RVA_VOLUME_MAX_PERCENT, RVA_VOLUME_QUEUE, RVA_VOLUME_SEND,
    RVA_VOLUME_SEND_GAIN, RVA_VOLUME_SET_PERSON, RVA_VOLUME_SET_STREAM, RVA_VOLUME_SLIDERS,
    RVA_VOLUME_SLIDERS_DROP, RVA_VOLUME_SLIDERS_TAKE, SunriseCaps,
};

use crate::account_actions::has_account;
use crate::chat_commands::{call_target, decode, rdata_lea, single};
use crate::pe::PeImage;
use crate::solver::{find_direct_callers_batch, lea_sites};

const PERSON_ITEM: &[u8] = b"user-volume";
const STREAM_ITEM: &[u8] = b"stream-volume";
const HOVER_SLIDER: &[u8] = b"stream-volume-slider";
const SEND_VOLUME: &[u8] = b"set_user_volume";
const SEND_GAIN: &[u8] = b"set_user_source_gain";
/// How the two setters are told apart: the name they save the volume under.
const PERSON_NAME: &[u8] = b"default";
const STREAM_NAME: &[u8] = b"stream";
const DISCORD_MAX: f32 = 200.0;
const PERSON_DEFAULT: f32 = 100.0;
const STREAM_DEFAULT: f32 = 18.0;
/// Below 100%, the volume is the percentage to the power of this.
const CURVE: f64 = 2.8;
/// How many sliders the menu keeps.
const KEPT_SLIDERS: u32 = 32;
const MAX_REQUESTS: u64 = 1024;
const ENUM_NICHE: u64 = 1 << 63;
const CHUNK: usize = 4 * 1024 * 1024;

const RVA_KEYS: [&str; 18] = [
    RVA_ACCOUNT_BY_ID,
    RVA_VOLUME_GET_PERSON,
    RVA_VOLUME_GET_STREAM,
    RVA_VOLUME_SET_PERSON,
    RVA_VOLUME_SET_STREAM,
    RVA_VOLUME_APPLY_PERSON,
    RVA_VOLUME_APPLY_STREAM,
    RVA_VOLUME_QUEUE,
    RVA_VOLUME_SEND,
    RVA_VOLUME_SEND_GAIN,
    RVA_VOLUME_SLIDERS,
    RVA_VOLUME_SLIDERS_TAKE,
    RVA_VOLUME_SLIDERS_DROP,
    RVA_VOLUME_MAX_MENU,
    RVA_VOLUME_MAX_PERCENT,
    RVA_VOLUME_MAX_DRAG,
    RVA_VOLUME_MAX_KEYS,
    RVA_VOLUME_MAX_FILL,
];

pub(crate) fn add_volume_locators(pe: &PeImage, table: &mut LocatorTable) {
    let Some((sliders, rvas)) = solve(pe, table) else {
        return;
    };
    table
        .globals
        .insert(GLOBAL_VOLUME_SLIDERS.to_owned(), sliders.into());
    for (key, rva) in RVA_KEYS.into_iter().zip(rvas) {
        table.rvas.insert(key.to_owned(), rva.into());
    }
}

/// Everything or nothing: a slider that goes further than the sound must not exist.
pub(crate) fn resolved_caps(table: &LocatorTable, caps: SunriseCaps) -> SunriseCaps {
    if has_account(table, caps)
        && table.global(GLOBAL_VOLUME_SLIDERS).is_some()
        && RVA_KEYS.iter().all(|key| table.rva(key).is_some())
    {
        SunriseCaps::VOICE_VOLUME
    } else {
        SunriseCaps::empty()
    }
}

fn solve(pe: &PeImage, table: &LocatorTable) -> Option<(u32, [u32; RVA_KEYS.len()])> {
    let accounts = table.rva(RVA_ACCOUNTS)? as u32;
    let generation = table.rva(RVA_ACCOUNT_GENERATION)? as u32;
    let texts = functions_with(pe, [PERSON_ITEM, STREAM_ITEM, HOVER_SLIDER]);
    let menu = solve_menu(pe, &texts)?;
    let account_by_id = single(menu.calls.iter().filter_map(|&call| {
        let signed_in = calls(&code_at(pe, call)).next()?;
        match calls(&code_at(pe, signed_in)).collect::<Vec<_>>()[..] {
            [first, by_id, last] if (first, last) == (accounts, generation) => Some(by_id),
            _ => None,
        }
    }))?;
    let [person, stream] = solve_setters(pe)?;
    let hover = solve_hover(pe, &texts[2], &menu)?;
    let (send, send_gain) = solve_requests(pe)?;
    let rvas = [
        account_by_id,
        menu.get_person,
        menu.get_stream,
        person.set,
        stream.set,
        person.apply,
        stream.apply,
        hover.queue,
        send,
        send_gain,
        menu.sliders,
        menu.take,
        menu.drop,
        menu.max,
        menu.percent_max,
        hover.drag_max,
        hover.keys_max,
        hover.fill_max,
    ];
    Some((menu.sliders_slot, rvas))
}

fn code_at(pe: &PeImage, rva: u32) -> Vec<Instruction> {
    pe.find_function(rva)
        .filter(|f| f.begin_rva == rva)
        .map(|f| decode(pe, f))
        .unwrap_or_default()
}

fn calls(code: &[Instruction]) -> impl Iterator<Item = u32> + '_ {
    code.iter().filter_map(call_target)
}

fn next_call(code: &[Instruction]) -> Option<u32> {
    calls(code).next()
}

/// The functions that use each of the texts.
fn functions_with<const N: usize>(pe: &PeImage, texts: [&[u8]; N]) -> [FxHashSet<u32>; N] {
    let rdata_rva = pe.rdata.virtual_address;
    let places = texts.map(|text| {
        memmem::find_iter(pe.rdata_bytes(), text)
            .map(|at| rdata_rva + at as u32)
            .collect::<FxHashSet<u32>>()
    });
    let sites = lea_sites(pe, |target| places.iter().any(|places| places.contains(&target)));
    places.map(|places| {
        sites
            .iter()
            .filter(|(_, target)| places.contains(target))
            .filter_map(|(site, _)| Some(pe.find_function(*site)?.begin_rva))
            .collect()
    })
}

/// Where an instruction keeps the distance to the number it reads, if it reads `number`. The
/// distance is the last thing in all the instructions this is for.
fn reads(pe: &PeImage, instr: &Instruction, mnemonic: Mnemonic, number: &[u8]) -> Option<u32> {
    let is_read = instr.mnemonic() == mnemonic
        && instr.is_ip_rel_memory_operand()
        && instr.op_count() == 2
        && pe.slice_rva(instr.ip_rel_memory_address() as u32, number.len()) == Some(number);
    is_read.then(|| instr.next_ip() as u32 - 4)
}

fn only_read(pe: &PeImage, code: &[Instruction], mnemonic: Mnemonic, number: &[u8]) -> Option<u32> {
    single(code.iter().filter_map(|instr| reads(pe, instr, mnemonic, number)))
}

struct Menu {
    calls: Vec<u32>,
    sliders: u32,
    sliders_slot: u32,
    take: u32,
    drop: u32,
    get_person: u32,
    get_stream: u32,
    percent_max: u32,
    max: u32,
}

/// The volume in the menu of a person or a stream.
fn solve_menu(pe: &PeImage, texts: &[FxHashSet<u32>; 3]) -> Option<Menu> {
    let code = single(texts[0].intersection(&texts[1]).filter_map(|&rva| {
        let code = code_at(pe, rva);
        let marks_the_middle = code.iter().any(|instr| {
            instr.mnemonic() == Mnemonic::Mov
                && instr.op1_kind() == OpKind::Immediate32
                && instr.immediate32() == PERSON_DEFAULT.to_bits()
        });
        marks_the_middle.then_some(code)
    }))?;

    let first_call = code.iter().position(|instr| call_target(instr).is_some())?;
    let sliders_slot = code[..first_call].iter().rev().find_map(|instr| {
        let target = instr.ip_rel_memory_address() as u32;
        (instr.code() == Code::Lea_r64_m
            && instr.op0_register() == Register::RCX
            && instr.is_ip_rel_memory_operand()
            && pe.data.contains_rva(target))
        .then_some(target)
    })?;
    let keeps = code.iter().position(|instr| {
        instr.mnemonic() == Mnemonic::Mov
            && instr.op0_register() == Register::R8D
            && instr.op1_kind() == OpKind::Immediate32
            && instr.immediate32() == KEPT_SLIDERS
    })?;
    let mut after = calls(&code[keeps..]);
    let (take, drop) = (after.next()?, after.next()?);

    let calls: Vec<u32> = calls(&code).collect();
    let limits = |mnemonic, number: &[u8]| {
        single(calls.iter().filter_map(|&rva| {
            Some((rva, only_read(pe, &code_at(pe, rva), mnemonic, number)?))
        }))
    };
    let (percent, percent_max) = limits(Mnemonic::Minsd, &f64::from(DISCORD_MAX).to_le_bytes())?;
    let (_, max) = limits(Mnemonic::Movss, &DISCORD_MAX.to_le_bytes())?;
    let at = calls.iter().position(|&rva| rva == percent)?;
    let getter = |default: f32| {
        single(
            calls[at.saturating_sub(2)..at]
                .iter()
                .copied()
                .filter(|&rva| default_volume(pe, rva) == Some(default)),
        )
    };
    Some(Menu {
        sliders: calls[0],
        sliders_slot,
        take,
        drop,
        get_person: getter(PERSON_DEFAULT)?,
        get_stream: getter(STREAM_DEFAULT)?,
        percent_max,
        max,
        calls,
    })
}

/// How loud somebody is that nobody has changed, from two functions below the one that is asked.
fn default_volume(pe: &PeImage, getter: u32) -> Option<f32> {
    single(calls(&code_at(pe, getter)).filter_map(|thunk| {
        // add rcx, offset; jmp read
        let code = pe.slice_rva(thunk, 12)?;
        let [0x48, 0x81, 0xC1, _, _, _, _, 0xE9, jump @ ..] = code else {
            return None;
        };
        let read = (thunk + 12).wrapping_add_signed(i32::from_le_bytes(jump.try_into().ok()?));
        let load = code_at(pe, read)
            .into_iter()
            .take(4)
            .find(|instr| instr.code() == Code::Movss_xmm_xmmm32 && instr.is_ip_rel_memory_operand())?;
        let bits = pe.read_u32_rva(load.ip_rel_memory_address() as u32)?;
        Some(f32::from_bits(bits))
    }))
}

struct Setter {
    set: u32,
    /// Sends what is saved to the call.
    apply: u32,
}

fn solve_setters(pe: &PeImage) -> Option<[Setter; 2]> {
    let candidates = functions_reading(pe, 1.0 / CURVE);
    let find = |name: &[u8]| {
        let (set, apply, recorder) = single(candidates.iter().filter_map(|&rva| {
            let code = code_at(pe, rva);
            let named = code.iter().position(|instr| {
                rdata_lea(pe, instr).and_then(|rva| pe.slice_rva(rva, name.len())) == Some(name)
            })?;
            let has_length = code[named..]
                .iter()
                .take(2)
                .any(|instr| instr.op1_kind() == OpKind::Immediate32 && instr.immediate32() as usize == name.len());
            only_read(pe, &code, Mnemonic::Movss, &DISCORD_MAX.to_le_bytes())?;
            let apply = calls(&code[..named]).last()?;
            Some((rva, apply, next_call(&code[named..])?)).filter(|_| has_length)
        }))?;
        Some((Setter { set, apply }, recorder))
    };
    let (person, person_recorder) = find(PERSON_NAME)?;
    let (stream, stream_recorder) = find(STREAM_NAME)?;
    (person_recorder == stream_recorder).then_some([person, stream])
}

/// The functions with `movsd xmm1, [number]`.
fn functions_reading(pe: &PeImage, number: f64) -> FxHashSet<u32> {
    const MOVSD_XMM1: [u8; 4] = [0xF2, 0x0F, 0x10, 0x0D];
    let wanted = number.to_le_bytes();
    let finder = memmem::Finder::new(&MOVSD_XMM1);
    text_places(pe, MOVSD_XMM1.len(), |code| finder.find_iter(code).collect())
        .into_iter()
        .filter(|&site| {
            pe.read_u32_rva(site + 4).is_some_and(|distance| {
                let target = (site + 8).wrapping_add(distance);
                pe.rdata.contains_rva(target) && pe.slice_rva(target, 8) == Some(&wanted)
            })
        })
        .filter_map(|site| Some(pe.find_function(site)?.begin_rva))
        .collect()
}

/// Looks through all of Discord's code in parallel, for something `len` bytes long.
fn text_places(pe: &PeImage, len: usize, find: impl Fn(&[u8]) -> Vec<usize> + Sync) -> Vec<u32> {
    let text = pe.text_bytes();
    let text_rva = pe.text.virtual_address;
    (0..text.len().div_ceil(CHUNK))
        .into_par_iter()
        .flat_map_iter(|chunk| {
            let start = chunk * CHUNK;
            let end = (start + CHUNK + len - 1).min(text.len());
            find(&text[start..end])
                .into_iter()
                .map(move |at| text_rva + (start + at) as u32)
        })
        .collect()
}

struct Hover {
    queue: u32,
    drag_max: u32,
    keys_max: u32,
    fill_max: u32,
}

/// The slider that comes up over a stream or a person in a call.
fn solve_hover(pe: &PeImage, renders: &FxHashSet<u32>, menu: &Menu) -> Option<Hover> {
    let max = DISCORD_MAX.to_le_bytes();
    let fill_max = single(renders.iter().filter_map(|&rva| {
        let code = code_at(pe, rva);
        let shows_volume = [menu.get_person, menu.get_stream]
            .iter()
            .all(|&getter| calls(&code).any(|call| call == getter));
        only_read(pe, &code, Mnemonic::Divss, &max).filter(|_| shows_volume)
    }))?;
    let curves: Vec<u32> = functions_reading(pe, CURVE).into_iter().collect();
    let callers = find_direct_callers_batch(pe, &curves);
    single(callers.into_iter().filter_map(|(curve, callers)| {
        let ends_at_max = |mnemonic| {
            single(callers.iter().filter_map(|&rva| {
                let code = code_at(pe, rva);
                let max = only_read(pe, &code, mnemonic, &max)?;
                let at = code.iter().position(|instr| call_target(instr) == Some(curve))?;
                Some((max, next_call(&code[at + 1..])?))
            }))
        };
        let (drag_max, drag_queue) = ends_at_max(Mnemonic::Mulss)?;
        let (keys_max, queue) = ends_at_max(Mnemonic::Minss)?;
        (drag_queue == queue).then_some((queue, drag_max, keys_max))
    }))
    .map(|(queue, drag_max, keys_max)| Hover {
        queue,
        drag_max,
        keys_max,
        fill_max,
    })
}

/// What sends a person's volume and "source gain" to the media process. Both are methods of the
/// same trait, in the order of the requests they send.
fn solve_requests(pe: &PeImage) -> Option<(u32, u32)> {
    let (volume, gain) = (request_number(pe, SEND_VOLUME)?, request_number(pe, SEND_GAIN)?);
    let methods_apart = gain.checked_sub(volume)? as u32;
    let senders = functions_sending(pe, volume);
    let gain_senders = functions_sending(pe, gain);
    let rdata_rva = pe.rdata.virtual_address;
    single(senders.into_iter().flat_map(|sender| {
        let method = (pe.image_base + u64::from(sender)).to_le_bytes();
        memmem::find_iter(pe.rdata_bytes(), &method)
            .filter_map(|at| {
                let other = pe.read_u64_rva(rdata_rva + at as u32 + methods_apart * 8)?;
                let other = pe.va_to_rva(other)?;
                gain_senders.contains(&other).then_some((sender, other))
            })
            .collect::<Vec<_>>()
    }))
}

/// Discord lists its requests as name and number.
fn request_number(pe: &PeImage, name: &[u8]) -> Option<u64> {
    let rdata = pe.rdata_bytes();
    let rdata_rva = pe.rdata.virtual_address;
    single(memmem::find_iter(rdata, name).flat_map(|at| {
        let name_va = pe.image_base + u64::from(rdata_rva) + at as u64;
        let mut entry = [0; 16];
        entry[..8].copy_from_slice(&name_va.to_le_bytes());
        entry[8..].copy_from_slice(&(name.len() as u64).to_le_bytes());
        memmem::find_iter(rdata, &entry)
            .filter_map(|at| pe.read_u64_rva(rdata_rva + at as u32 + 16))
            .collect::<Vec<_>>()
    }))
    .filter(|&number| number < MAX_REQUESTS)
}

/// Functions that build request `number` out of a name and one float.
fn functions_sending(pe: &PeImage, number: u64) -> FxHashSet<u32> {
    let tag = (ENUM_NICHE | number).to_le_bytes();
    let finder = memmem::Finder::new(&tag);
    text_places(pe, tag.len(), |code| finder.find_iter(code).collect())
        .into_iter()
        .filter_map(|site| Some(pe.find_function(site)?.begin_rva))
        .filter(|&rva| {
            code_at(pe, rva).iter().take(16).any(|instr| {
                instr.mnemonic() == Mnemonic::Movaps
                    && instr.op0_kind() == OpKind::Register
                    && instr.op1_kind() == OpKind::Register
                    && instr.op1_register() == Register::XMM3
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use sunrise_abi::{
        OFF_ACCOUNT_CLIENT, OFF_ACCOUNT_COUNT, OFF_ACCOUNT_ID, OFF_APP_PENDING_UPDATES,
        RVA_APP_BORROW_DROP, RVA_APP_FINISH_UPDATE, RVA_FIRST_ACCOUNT,
    };

    #[test]
    fn a_single_missing_place_turns_all_of_it_off() {
        let mut table = LocatorTable::default();
        let account = [
            RVA_ACCOUNTS,
            RVA_FIRST_ACCOUNT,
            RVA_ACCOUNT_GENERATION,
            RVA_APP_FINISH_UPDATE,
            RVA_APP_BORROW_DROP,
        ];
        for key in RVA_KEYS.into_iter().chain(account) {
            table.rvas.insert(key.to_owned(), 0x1000);
        }
        for key in [
            OFF_ACCOUNT_CLIENT,
            OFF_ACCOUNT_COUNT,
            OFF_ACCOUNT_ID,
            OFF_APP_PENDING_UPDATES,
        ] {
            table.struct_offsets.insert(key.to_owned(), 8);
        }
        table.globals.insert(GLOBAL_VOLUME_SLIDERS.to_owned(), 0x1000);

        let caps = |table: &LocatorTable| resolved_caps(table, SunriseCaps::INVALIDATOR_PACING);
        assert_eq!(caps(&table), SunriseCaps::VOICE_VOLUME);
        for key in RVA_KEYS {
            let mut table = table.clone();
            table.rvas.remove(key);
            assert_eq!(caps(&table), SunriseCaps::empty(), "{key}");
        }
        table.globals.clear();
        assert_eq!(caps(&table), SunriseCaps::empty());
    }
}
