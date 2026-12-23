//! Finds the functions that draw avatars with the dot that shows whether someone is online.

use iced_x86::{Instruction, Mnemonic, OpKind, Register};
use rustc_hash::FxHashSet;
use sunrise_abi::{
    AVATAR_COLORS_DOT, AVATAR_COLORS_HAS_DOT, AVATAR_COLORS_SIZE, AvatarLayout,
    GLOBAL_PERSON_PICTURE, GPUI_AVATAR, LocatorTable, NODE_AVATAR, PERSON_PICTURE_SIZE,
    PERSON_PICTURE_USER, PICTURE_TO_LOAD, RVA_AVATAR_AS_NODE, RVA_AVATAR_GPUI, RVA_AVATAR_NATIVE,
};

use crate::chat_commands::{call_target, decode, rdata_lea, single};
use crate::node_render::TextUsers;
use crate::pe::PeImage;
use crate::solver::find_direct_callers_batch;

const GPUI_TEXTS: [&[u8]; 2] = [b"{}-status-morph", b"{}-status-pulse"];
const NODE_TEXTS: [&[u8]; 4] = [b"mh-av-hole", b"mh-av-glyph", b"mh-av-dots", b"mh-av-pulse"];
const NATIVE_TEXT: &[u8] = b"a non-empty srcset";
const GPUI_TYPE_TEXT: &[u8] = b"mana_gpui::components::avatar::Avatar";

/// Stands for the tables that [`picture_tables`] finds. Not a text in Discord.
pub(crate) const PICTURE_TABLE: &[u8] = b"a table for something that is as large as a person's picture";
/// What counts the owners is in front of the picture.
const RC_HEADER: usize = 0x10;

pub(crate) fn texts() -> impl Iterator<Item = &'static [u8]> {
    GPUI_TEXTS.into_iter().chain(NODE_TEXTS).chain([NATIVE_TEXT, GPUI_TYPE_TEXT])
}

pub(crate) fn insert_avatars(pe: &PeImage, texts: &TextUsers, table: &mut LocatorTable) {
    let fields = |layout: AvatarLayout| {
        [
            layout.picture,
            layout.name,
            layout.size,
            layout.status,
            layout.is_on_phone,
            layout.is_in_vr,
            layout.is_typing,
        ]
    };
    let color = |layout: AvatarLayout| [layout.has_dot_color, layout.dot_color];

    let gpui = single(texts.functions_with_all(&GPUI_TEXTS).into_iter()).filter(|&rva| {
        let used = [&fields(GPUI_AVATAR)[..], &color(GPUI_AVATAR)].concat();
        uses_all(pe, rva, &used)
    });
    let as_node = single(texts.functions_with_all(&NODE_TEXTS).into_iter()).filter(|&rva| {
        let colors = [AVATAR_COLORS_HAS_DOT, AVATAR_COLORS_DOT];
        uses_all(pe, rva, &[&fields(NODE_AVATAR)[..], &colors].concat())
    });
    let native = solve_native(pe, texts);
    if let Some(table_of_picture) = solve_person_picture(pe, texts) {
        table.globals.insert(GLOBAL_PERSON_PICTURE.to_owned(), table_of_picture.into());
    }
    for (key, found) in [
        (RVA_AVATAR_GPUI, gpui),
        (RVA_AVATAR_AS_NODE, as_node),
        (RVA_AVATAR_NATIVE, native),
    ] {
        if let Some(rva) = found {
            table.rvas.insert(key.to_owned(), rva.into());
        }
    }
}

/// Turns an avatar of Discord's UI layer into one of GPUI. A function in between does that, and
/// one that it calls takes over all that the description says.
fn solve_native(pe: &PeImage, texts: &TextUsers) -> Option<u32> {
    let makes_avatar = texts.functions(GPUI_TYPE_TEXT);
    let callees = |rva: u32| -> FxHashSet<u32> {
        let code = pe.find_function(rva).map(|f| decode(pe, f)).unwrap_or_default();
        code.iter().filter_map(call_target).collect()
    };
    let taken_over = [
        NODE_AVATAR.size,
        NODE_AVATAR.status,
        NODE_AVATAR.is_on_phone,
        NODE_AVATAR.has_dot_color,
        NODE_AVATAR.dot_color,
        GPUI_AVATAR.has_dot_color,
        GPUI_AVATAR.dot_color,
        GPUI_AVATAR.is_on_phone,
    ];
    single(texts.functions(NATIVE_TEXT).into_iter().filter(|&rva| {
        callees(rva).into_iter().any(|between| {
            let called = callees(between);
            called.iter().any(|rva| makes_avatar.contains(rva))
                && called.iter().any(|&rva| uses_all(pe, rva, &taken_over))
                && uses_all(pe, between, &[AVATAR_COLORS_SIZE])
        })
    }))
}

/// Tables of functions for something of that size. The first function drops it, the next three are
/// size, alignment and what it can do, where the last two are the same.
pub(crate) fn picture_tables(pe: &PeImage) -> Vec<u32> {
    const SIZE: u64 = (PERSON_PICTURE_SIZE - RC_HEADER) as u64;
    const ALIGN: u64 = 8;
    let words: Vec<u64> = pe
        .rdata_bytes()
        .chunks_exact(8)
        .map(|word| u64::from_le_bytes(word.try_into().unwrap()))
        .collect();
    let is_table = |table: &[u64]| {
        table[1] == SIZE && table[2] == ALIGN && table[4] == table[5] && pe.va_to_rva(table[4]).is_some()
    };
    let tables = words.windows(6).enumerate().filter(|(_, table)| is_table(table));
    tables.map(|(at, _)| pe.rdata.virtual_address + 8 * at as u32).collect()
}

/// A person's picture is made from the ID and what the store knows. Everyone who wants one calls
/// the same function, and that calls the one that puts all of it on the heap.
fn solve_person_picture(pe: &PeImage, texts: &TextUsers) -> Option<u32> {
    const ID_OFFSET: u64 = (PERSON_PICTURE_USER - RC_HEADER) as u64;
    let has_number = |code: &[Instruction], number: usize| {
        code.iter().any(|instr| {
            let op = instr.op_count().saturating_sub(1);
            instr.mnemonic() == Mnemonic::Mov
                && matches!(
                    instr.op_kind(op),
                    OpKind::Immediate32 | OpKind::Immediate32to64 | OpKind::Immediate64
                )
                && instr.immediate(op) == number as u64
        })
    };
    let callers = |rva: u32| -> FxHashSet<u32> {
        let sites = find_direct_callers_batch(pe, &[rva]).remove(&rva).unwrap_or_default();
        sites.iter().filter_map(|&site| Some(pe.find_function(site)?.begin_rva)).collect()
    };
    single(texts.sites(PICTURE_TABLE).iter().filter_map(|&(site, f)| {
        let code = decode(pe, f);
        if !has_number(&code, PERSON_PICTURE_SIZE) || !has_number(&code, PICTURE_TO_LOAD) {
            return None;
        }
        let makes_picture = single(callers(f.begin_rva).into_iter())?;
        let gets_person = callers(makes_picture)
            .into_iter()
            .any(|rva| keeps_third_argument_at(pe, rva, ID_OFFSET));
        let table = code.iter().find(|instr| instr.ip() as u32 == site)?;
        gets_person.then(|| rdata_lea(pe, table)).flatten()
    }))
}

fn keeps_third_argument_at(pe: &PeImage, rva: u32, offset: u64) -> bool {
    let code = pe.find_function(rva).map(|f| decode(pe, f)).unwrap_or_default();
    let kept_in = code.iter().find(|instr| {
        instr.mnemonic() == Mnemonic::Mov
            && instr.op0_kind() == OpKind::Register
            && instr.op1_kind() == OpKind::Register
            && instr.op1_register() == Register::R8
    });
    kept_in.is_some_and(|kept| {
        code.iter().any(|instr| {
            instr.mnemonic() == Mnemonic::Mov
                && instr.op0_kind() == OpKind::Memory
                && instr.memory_displacement64() == offset
                && instr.op1_register() == kept.op0_register()
        })
    })
}

/// Whether the function has instructions for all of these places in something it was given.
fn uses_all(pe: &PeImage, rva: u32, offsets: &[usize]) -> bool {
    let Some(f) = pe.find_function(rva) else {
        return false;
    };
    let used: FxHashSet<u64> = decode(pe, f)
        .iter()
        .filter(|instr| has_memory_of_others(instr))
        .map(Instruction::memory_displacement64)
        .collect();
    offsets.iter().all(|&offset| used.contains(&(offset as u64)))
}

fn has_memory_of_others(instr: &Instruction) -> bool {
    (0..instr.op_count()).any(|op| instr.op_kind(op) == OpKind::Memory)
        && !matches!(
            instr.memory_base(),
            Register::None | Register::RIP | Register::RSP | Register::RBP
        )
}
