use iced_x86::{Instruction, Mnemonic, OpKind, Register};
use memchr::memmem;
use rayon::prelude::*;
use rustc_hash::FxHashSet;
use sunrise_abi::{
    LocatorTable, OFF_HTTP_CLIENT, OFF_MENU_EXPRESSION, OFF_MENU_MESSAGE, RVA_CREATE_EMOJI, RVA_CREATE_STICKER,
    RVA_MENU_ITEM_NEW, RVA_MENU_ITEM_WITH_ICON, RVA_MENU_ITEM_WITH_ID, RVA_MESSAGE_MENU_ITEMS,
    RVA_PICKER_EMOJI_CHOSEN, RVA_PICKER_ITEM_NEW, RVA_PICKER_MENU, RVA_PICKER_STICKER_CHOSEN,
    RVA_RUNTIME_ENTER, RVA_RUNTIME_LEAVE,
};

use crate::account_actions::code_at;
use crate::chat_commands::{call_target, decode, rdata_lea, single};
use crate::chat_reply::functions_with_texts;
use crate::pe::PeImage;
use crate::solver::{TextXrefIndex, find_direct_callers_batch};

const SAVE_AUDIO: &[u8] = b"save-voice-message-audio";
const VIDEO_STATS: &[u8] = b"video-stats-for-nerds";
const PICKER_UNFAVORITE: &[u8] = b"UNFAVORITE_EMOJI";
const PICKER_COPY_LINK: &[u8] = b"COPY_EMOJI_IMAGE_LINK";
const EMOJIS_ROUTE: &[u8] = b"\x08/guilds/\xC0\x07/emojis\0";
const STICKERS_ROUTE: &[u8] = b"\x08/guilds/\xC0\x09/stickers\0";
const RUNTIME_MAX_DEPTH: &[u8] = b"reached max `enter` depth";
const RUNTIME_WRONG_ORDER: &[u8] = b"`EnterGuard` values dropped out of order.";
const CREATE_EMOJI_BODY: &[u8] = b"CreateEmoji";

const ITEM_SIZE: u64 = 0x220;
const ITEM_PROPS_SIZE: u64 = 0x1F0;
const ITEM_NEW_START: [u8; 14] = [
    0x48, 0x89, 0xC8, 0xB1, 0xFF, 0x88, 0x88, 0xA8, 0x00, 0x00, 0x00, 0x0F, 0x10, 0x02,
];
const NO_EXPRESSION: u64 = -2i64 as u64;
const MAX_MENU_PROPS: u64 = 0x400;

const PICKER_IS_STICKER_OFF: u64 = 0x60;
const PICKER_ID_OFF: u64 = 0x18;
const PICKER_ITEM_SIZE: u64 = 0x4B0;
const PICKER_ICON_OFF: u64 = 0x496;
const CHOSEN_COPY_LINK: [u8; 8] = *b"copy-ima";
const CHOSEN_COPY_ID: [u8; 8] = *b"devmode-";
/// Where the functions behind the picker's menus keep the texts they copy.
const CHOSEN_EMOJI_OFFS: [u64; 4] = [0x18, 0x30, 0x48, 0x60];
const CHOSEN_STICKER_OFFS: [u64; 4] = [0, 0x18, 0x30, 0x48];

const BOX_EMOJI_START: [u8; 13] = [
    0x4C, 0x89, 0x00, 0x48, 0x89, 0x48, 0x08, 0x48, 0x89, 0x50, 0x10, 0xC6, 0x80,
];
const BOX_EMOJI_CALL: [u8; 5] = [0x00, 0x48, 0x89, 0xC1, 0xE8];
const EMOJI_HASH_OFF: u64 = 0x48;
const EMOJI_BODY_OFFS: [u64; 2] = [0x18, 0x40];
const STICKER_FORM_OFFS: [u64; 13] = [
    0x10, 0x18, 0x28, 0x30, 0x40, 0x48, 0x58, 0x60, 0x70, 0x78, 0x88, 0x90, 0xA0,
];
const NO_RUNTIME: u64 = 2;
const MAX_BEFORE_THREAD_STATE: usize = 12;
const MAX_BEFORE_CALL: usize = 200;
const CHUNK: usize = 4 * 1024 * 1024;

pub(crate) fn add_expression_locators(
    pe: &PeImage,
    xref_index: &TextXrefIndex,
    table: &mut LocatorTable,
) {
    let [audio, stats, unfavorite, copy_link, emojis, stickers, body, max_depth, wrong_order] = functions_with_texts(
        pe,
        xref_index,
        [
            SAVE_AUDIO,
            VIDEO_STATS,
            PICKER_UNFAVORITE,
            PICKER_COPY_LINK,
            EMOJIS_ROUTE,
            STICKERS_ROUTE,
            CREATE_EMOJI_BODY,
            RUNTIME_MAX_DEPTH,
            RUNTIME_WRONG_ORDER,
        ],
    );
    if let Some(picker) = solve_picker(pe, unfavorite.intersection(&copy_link)) {
        for (key, rva) in [
            (RVA_PICKER_MENU, picker.items),
            (RVA_PICKER_ITEM_NEW, picker.item_new),
            (RVA_PICKER_EMOJI_CHOSEN, picker.emoji_chosen),
            (RVA_PICKER_STICKER_CHOSEN, picker.sticker_chosen),
        ] {
            table.rvas.insert(key.to_owned(), rva.into());
        }
    }
    if let Some(menu) =
        single(audio.intersection(&stats).copied()).and_then(|items| solve_menu(pe, items))
    {
        for (key, rva) in [
            (RVA_MESSAGE_MENU_ITEMS, menu.items),
            (RVA_MENU_ITEM_NEW, menu.item_new),
            (RVA_MENU_ITEM_WITH_ID, menu.with_id),
            (RVA_MENU_ITEM_WITH_ICON, menu.with_icon),
        ] {
            table.rvas.insert(key.to_owned(), rva.into());
        }
        table.struct_offsets.insert(OFF_MENU_EXPRESSION.to_owned(), menu.expression_off);
        if let Some(message_off) = menu.message_off {
            table.struct_offsets.insert(OFF_MENU_MESSAGE.to_owned(), message_off);
        }
    }
    if let Some(create) = solve_create(pe, xref_index, &emojis, &stickers, &body) {
        table.rvas.insert(RVA_CREATE_EMOJI.to_owned(), create.emoji.into());
        table.rvas.insert(RVA_CREATE_STICKER.to_owned(), create.sticker.into());
        table.struct_offsets.insert(OFF_HTTP_CLIENT.to_owned(), create.http_off);
    }
    if let Some((enter, leave)) = solve_runtime(pe, xref_index, &max_depth, &wrong_order) {
        table.rvas.insert(RVA_RUNTIME_ENTER.to_owned(), enter.into());
        table.rvas.insert(RVA_RUNTIME_LEAVE.to_owned(), leave.into());
    }
}

struct Menu {
    items: u32,
    item_new: u32,
    with_id: u32,
    with_icon: u32,
    expression_off: usize,
    message_off: Option<usize>,
}

fn solve_menu(pe: &PeImage, items: u32) -> Option<Menu> {
    let code = code_at(pe, items);
    let at = code.iter().position(|instr| {
        rdata_lea(pe, instr).and_then(|text| pe.slice_rva(text, SAVE_AUDIO.len()))
            == Some(SAVE_AUDIO)
    })?;
    let build = code[..at].iter().rev().find_map(call_target)?;
    let mut after = code[at..].iter().filter_map(call_target);
    let (with_id, with_icon) = (after.next()?, after.next()?);
    let is_item_list = code[at..].iter().take(40).any(|instr| {
        instr.mnemonic() == Mnemonic::Imul
            && instr.op_count() == 3
            && instr.immediate(2) == ITEM_SIZE
    });
    let item = code_at(pe, build).iter().rev().find_map(call_target)?;
    let item_new = solve_item_new(pe, &code_at(pe, item))?;
    let sets_icon = decode(pe, pe.find_function(with_icon)?).iter().any(|instr| {
        instr.mnemonic() == Mnemonic::Mov
            && instr.op0_kind() == OpKind::Memory
            && instr.op1_register() == Register::R8W
    });
    (is_item_list && sets_icon).then_some(Menu {
        items,
        item_new,
        with_id,
        with_icon,
        expression_off: solve_expression(&code)?,
        message_off: solve_message(&code),
    })
}

fn solve_item_new(pe: &PeImage, item: &[Instruction]) -> Option<u32> {
    let new = item.iter().find_map(call_target)?;
    let copies_props = item.iter().any(|instr| {
        instr.mnemonic() == Mnemonic::Mov
            && instr.op0_register() == Register::R8D
            && instr.op1_kind() == OpKind::Immediate32
            && instr.immediate(1) == ITEM_PROPS_SIZE
    });
    let stored: Vec<(u64, bool)> = item
        .iter()
        .filter(|instr| {
            instr.mnemonic() == Mnemonic::Mov
                && instr.op0_kind() == OpKind::Memory
                && instr.memory_base() == Register::RSI
        })
        .map(|instr| (instr.memory_displacement64(), instr.op1_kind() == OpKind::Register))
        .collect();
    let is_action = stored == [(8, false), (0x10, true), (0x18, true), (0, false)];
    let starts = pe.slice_rva(new, ITEM_NEW_START.len()) == Some(&ITEM_NEW_START[..]);
    (copies_props && is_action && starts).then_some(new)
}

fn solve_expression(code: &[Instruction]) -> Option<usize> {
    let off = single(code.windows(2).filter_map(|pair| {
        let (test, load) = (&pair[0], &pair[1]);
        let is_test = test.mnemonic() == Mnemonic::Cmp
            && test.op0_kind() == OpKind::Memory
            && test.memory_size().size() == 8
            && test.op1_kind() != OpKind::Register
            && test.immediate(1) == NO_EXPRESSION;
        let is_kept = load.mnemonic() == Mnemonic::Lea
            && load.memory_base() == test.memory_base()
            && load.memory_displacement64() == test.memory_displacement64();
        (is_test && is_kept).then(|| test.memory_displacement64())
    }))?;
    (off > 0 && off < MAX_MENU_PROPS).then_some(off as usize)
}

fn solve_message(code: &[Instruction]) -> Option<usize> {
    let is_load = |instr: &Instruction| {
        instr.mnemonic() == Mnemonic::Mov
            && instr.op0_kind() == OpKind::Register
            && instr.op1_kind() == OpKind::Memory
            && instr.memory_size().size() == 8
    };
    let props_slots: FxHashSet<u64> = code
        .iter()
        .filter(|instr| {
            instr.mnemonic() == Mnemonic::Mov
                && instr.op0_kind() == OpKind::Memory
                && instr.memory_base() == Register::RBP
                && instr.op1_kind() == OpKind::Register
                && instr.op1_register() == Register::RDX
        })
        .map(Instruction::memory_displacement64)
        .collect();
    let props: FxHashSet<Register> = code
        .iter()
        .filter(|instr| {
            is_load(instr)
                && instr.memory_base() == Register::RBP
                && props_slots.contains(&instr.memory_displacement64())
        })
        .map(Instruction::op0_register)
        .collect();
    let off = code.windows(4).find_map(|four| {
        let [message, kept, channel, also_kept] = four else {
            return None;
        };
        let is_pair = is_load(message)
            && is_load(channel)
            && props.contains(&message.memory_base())
            && channel.memory_base() == message.memory_base()
            && channel.memory_displacement64().checked_add(8) == Some(message.memory_displacement64())
            && [(kept, message), (also_kept, channel)].iter().all(|(store, load)| {
                store.mnemonic() == Mnemonic::Mov
                    && store.op0_kind() == OpKind::Memory
                    && store.memory_base() == Register::RBP
                    && store.op1_kind() == OpKind::Register
                    && store.op1_register() == load.op0_register()
            });
        is_pair.then(|| message.memory_displacement64())
    })?;
    (off > 0 && off < MAX_MENU_PROPS).then_some(off as usize)
}

struct Picker {
    items: u32,
    item_new: u32,
    emoji_chosen: u32,
    sticker_chosen: u32,
}

fn solve_picker<'a>(pe: &PeImage, menus: impl Iterator<Item = &'a u32>) -> Option<Picker> {
    let (items, item_new) =
        single(menus.filter_map(|&menu| Some((menu, solve_picker_menu(&code_at(pe, menu), pe)?))))?;
    let chosen: FxHashSet<u32> = find_in_text(pe, &CHOSEN_COPY_LINK)
        .into_iter()
        .filter_map(|site| Some(pe.find_function(site)?.begin_rva))
        .collect();
    let chosen: Vec<(u32, Vec<u64>)> = chosen
        .into_iter()
        .map(|rva| (rva, code_at(pe, rva)))
        .filter(|(_, code)| {
            let copy_id = u64::from_le_bytes(CHOSEN_COPY_ID);
            code.iter().any(|instr| {
                instr.op1_kind() == OpKind::Immediate64 && instr.immediate64() == copy_id
            })
        })
        .map(|(rva, code)| (rva, missing_text_offs(&code)))
        .collect();
    let find = |offs: [u64; 4]| {
        single(chosen.iter().filter(|(_, found)| *found == offs).map(|(rva, _)| *rva))
    };
    Some(Picker {
        items,
        item_new,
        emoji_chosen: find(CHOSEN_EMOJI_OFFS)?,
        sticker_chosen: find(CHOSEN_STICKER_OFFS)?,
    })
}

fn solve_picker_menu(code: &[Instruction], pe: &PeImage) -> Option<u32> {
    let reads = |off: u64, size: usize| {
        code.iter().any(|instr| {
            instr.memory_displacement64() == off
                && instr.memory_size().size() == size
                && matches!(instr.memory_base(), Register::RDX | Register::RDI)
        })
    };
    let at = code.iter().rposition(|instr| {
        rdata_lea(pe, instr).and_then(|text| pe.slice_rva(text, PICKER_COPY_LINK.len()))
            == Some(PICKER_COPY_LINK)
    })?;
    let item_new = code[at..].iter().filter_map(call_target).nth(1)?;
    let sets_icon = code[at..].iter().any(|instr| {
        instr.mnemonic() == Mnemonic::Mov
            && instr.memory_displacement64() == PICKER_ICON_OFF
            && instr.op1_kind() == OpKind::Immediate16
    });
    let is_item_list = code[at..].iter().any(|instr| {
        instr.mnemonic() == Mnemonic::Imul
            && instr.op_count() == 3
            && instr.immediate(2) == PICKER_ITEM_SIZE
    });
    let is_known =
        sets_icon && is_item_list && reads(PICKER_IS_STICKER_OFF, 1) && reads(PICKER_ID_OFF, 8);
    is_known.then_some(item_new)
}

fn missing_text_offs(code: &[Instruction]) -> Vec<u64> {
    let mut offs: Vec<u64> = code
        .iter()
        .filter(|instr| {
            instr.mnemonic() == Mnemonic::Cmp
                && instr.memory_base() == Register::RDI
                && instr.memory_size().size() == 8
                && instr.op1_kind() != OpKind::Register
                && instr.immediate(1) == u64::MAX
        })
        .map(Instruction::memory_displacement64)
        .collect();
    offs.sort_unstable();
    offs
}

fn find_in_text(pe: &PeImage, bytes: &[u8]) -> Vec<u32> {
    let text = pe.text_bytes();
    (0..text.len().div_ceil(CHUNK))
        .into_par_iter()
        .flat_map_iter(|chunk| {
            let start = chunk * CHUNK;
            let end = (start + CHUNK + bytes.len() - 1).min(text.len());
            memmem::find_iter(&text[start..end], bytes)
                .map(move |at| pe.text.virtual_address + (start + at) as u32)
                .collect::<Vec<_>>()
        })
        .collect()
}

/// What tokio's `Handle::enter` calls, and what drops the guard that it returns.
fn solve_runtime(
    pe: &PeImage,
    xref_index: &TextXrefIndex,
    max_depth: &FxHashSet<u32>,
    wrong_order: &FxHashSet<u32>,
) -> Option<(u32, u32)> {
    let set = single(max_depth.iter().copied())?;
    let put_back = single(wrong_order.iter().copied())?;
    let callers = find_direct_callers_batch(pe, xref_index, &[set, put_back]);
    let only = |of: u32, is_it: fn(&[Instruction]) -> bool| {
        let fits = |rva: &&u32| is_it(&code_at(pe, **rva));
        single(callers.get(&of)?.iter().filter(fits).copied())
    };
    let enter = only(set, |code| {
        let first = |instr: &Instruction| instr.segment_prefix() == Register::GS;
        code.iter().take(MAX_BEFORE_THREAD_STATE).any(first)
    })?;
    let leave = only(put_back, |code| {
        code.iter().any(|instr| {
            instr.mnemonic() == Mnemonic::Cmp
                && instr.op0_kind() == OpKind::Memory
                && instr.memory_displacement64() == 0
                && instr.op1_kind() != OpKind::Register
                && instr.immediate(1) == NO_RUNTIME
        })
    })?;
    Some((enter, leave))
}

struct Create {
    emoji: u32,
    sticker: u32,
    http_off: usize,
}

fn solve_create(
    pe: &PeImage,
    xref_index: &TextXrefIndex,
    emojis: &FxHashSet<u32>,
    stickers: &FxHashSet<u32>,
    body: &FxHashSet<u32>,
) -> Option<Create> {
    let emoji = solve_create_emoji(pe, emojis, body)?;
    let sticker = single(
        stickers
            .iter()
            .copied()
            .filter(|&rva| takes_sticker_form(&code_at(pe, rva))),
    )?;
    let callers = find_direct_callers_batch(pe, xref_index, &[emoji, sticker]);
    let http_off = single(callers.values().flatten().filter_map(|&caller| {
        let code = code_at(pe, caller);
        let is_create = |rva: u32| rva == emoji || rva == sticker;
        let call = code.iter().position(|instr| call_target(instr).is_some_and(is_create))?;
        code[call.saturating_sub(MAX_BEFORE_CALL)..call]
            .windows(2)
            .rev()
            .find_map(client_field)
    }))?;
    Some(Create { emoji, sticker, http_off })
}

fn solve_create_emoji(
    pe: &PeImage,
    emojis: &FxHashSet<u32>,
    body: &FxHashSet<u32>,
) -> Option<u32> {
    let text = pe.text_bytes();
    single(find_in_text(pe, &BOX_EMOJI_START).into_iter().filter_map(|site| {
        let at = (site - pe.text.virtual_address) as usize;
        let state_end = at + BOX_EMOJI_START.len() + 4;
        let call_end = state_end + BOX_EMOJI_CALL.len();
        if text.get(state_end..call_end)? != BOX_EMOJI_CALL {
            return None;
        }
        let next = pe.text.virtual_address + call_end as u32 + 4;
        let call = i32::from_le_bytes(text.get(call_end..call_end + 4)?.try_into().ok()?);
        let run = code_at(pe, next.wrapping_add_signed(call))
            .iter()
            .filter_map(|instr| rdata_lea(pe, instr))
            .find_map(|vtable| pe.va_to_rva(pe.read_u64_rva(vtable + 24)?))?;
        (emojis.contains(&run) && sends_emoji(pe, run, body))
            .then(|| pe.find_function(site).map(|f| f.begin_rva))
            .flatten()
    }))
}

fn sends_emoji(pe: &PeImage, run: u32, body: &FxHashSet<u32>) -> bool {
    let code = code_at(pe, run);
    let has_hash = code.iter().any(|instr| {
        instr.mnemonic() == Mnemonic::Cmp
            && instr.op0_kind() == OpKind::Memory
            && instr.memory_displacement64() == EMOJI_HASH_OFF
            && instr.op1_kind() != OpKind::Register
            && instr.immediate(1) == u64::MAX
    });
    let writes_body = code.iter().filter_map(call_target).any(|rva| {
        body.contains(&rva) && {
            let code = code_at(pe, rva);
            EMOJI_BODY_OFFS.iter().all(|&off| {
                code.iter().any(|instr| {
                    let is_read = matches!(instr.mnemonic(), Mnemonic::Mov | Mnemonic::Lea);
                    is_read
                        && instr.op1_kind() == OpKind::Memory
                        && instr.memory_displacement64() == off
                        && !matches!(instr.memory_base(), Register::RBP | Register::RSP)
                })
            })
        }
    });
    has_hash && writes_body
}

fn takes_sticker_form(code: &[Instruction]) -> bool {
    let mut offs: Vec<u64> = code
        .iter()
        .filter(|instr| instr.op1_kind() == OpKind::Memory && instr.memory_base() == Register::R8)
        .map(Instruction::memory_displacement64)
        .collect();
    offs.sort_unstable();
    offs == STICKER_FORM_OFFS
}

fn client_field(pair: &[Instruction]) -> Option<usize> {
    let (off, add) = (&pair[0], &pair[1]);
    let is_field = off.mnemonic() == Mnemonic::Mov
        && off.op0_register() == Register::ECX
        && off.op1_kind() == OpKind::Immediate32
        && add.mnemonic() == Mnemonic::Add
        && add.op0_register() == Register::RCX
        && add.op1_kind() == OpKind::Memory;
    is_field.then(|| off.immediate32() as usize)
}
