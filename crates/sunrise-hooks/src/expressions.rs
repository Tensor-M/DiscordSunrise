use iced_x86::{Instruction, Mnemonic, OpKind, Register};
use memchr::memmem;
use rayon::prelude::*;
use rustc_hash::FxHashSet;
use sunrise_abi::{
    LocatorTable, OFF_HTTP_CLIENT, OFF_MENU_EXPRESSION, RVA_CREATE_EMOJI, RVA_CREATE_STICKER,
    RVA_MENU_ITEM_NEW, RVA_MENU_ITEM_WITH_ICON, RVA_MENU_ITEM_WITH_ID, RVA_MESSAGE_MENU_ITEMS,
    RVA_PICKER_EMOJI_CHOSEN, RVA_PICKER_ITEM_NEW, RVA_PICKER_MENU, RVA_PICKER_STICKER_CHOSEN,
    RVA_RUNTIME_ENTER, RVA_RUNTIME_LEAVE,
};

use crate::account_actions::code_at;
use crate::chat_commands::{call_target, decode, rdata_lea, single};
use crate::chat_reply::functions_with_texts;
use crate::decode_helpers::{
    checked_rva_add, checked_rva_add_usize, checked_rva_sub, immediate_operand,
};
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
            && immediate_operand(instr, 2) == Some(ITEM_SIZE)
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
            && immediate_operand(test, 1) == Some(NO_EXPRESSION);
        let is_kept = load.mnemonic() == Mnemonic::Lea
            && load.memory_base() == test.memory_base()
            && load.memory_displacement64() == test.memory_displacement64();
        (is_test && is_kept).then(|| test.memory_displacement64())
    }))?;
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
            && immediate_operand(instr, 2) == Some(PICKER_ITEM_SIZE)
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
                && instr.op0_kind() == OpKind::Memory
                && instr.memory_base() == Register::RDI
                && instr.memory_size().size() == 8
                && immediate_operand(instr, 1) == Some(u64::MAX)
        })
        .map(Instruction::memory_displacement64)
        .collect();
    offs.sort_unstable();
    offs
}

fn find_in_text(pe: &PeImage, bytes: &[u8]) -> Vec<u32> {
    if bytes.is_empty() {
        return Vec::new();
    }
    let text = pe.text_bytes();
    (0..text.len().div_ceil(CHUNK))
        .into_par_iter()
        .flat_map_iter(|chunk| {
            let start = chunk * CHUNK;
            let end = start
                .saturating_add(CHUNK)
                .saturating_add(bytes.len().saturating_sub(1))
                .min(text.len());
            memmem::find_iter(&text[start..end], bytes)
                .filter_map(move |at| {
                    start
                        .checked_add(at)
                        .and_then(|off| checked_rva_add_usize(pe.text.virtual_address, off))
                })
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
                && immediate_operand(instr, 1) == Some(NO_RUNTIME)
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
        let at = checked_rva_sub(site, pe.text.virtual_address)?;
        let state_end = at.checked_add(BOX_EMOJI_START.len())?.checked_add(4)?;
        let call_end = state_end.checked_add(BOX_EMOJI_CALL.len())?;
        if text.get(state_end..call_end)? != BOX_EMOJI_CALL {
            return None;
        }
        let call_disp_end = call_end.checked_add(4)?;
        let next = checked_rva_add_usize(pe.text.virtual_address, call_disp_end)?;
        let call = i32::from_le_bytes(text.get(call_end..call_disp_end)?.try_into().ok()?);
        let target = next.checked_add_signed(call)?;
        let run = code_at(pe, target)
            .iter()
            .filter_map(|instr| rdata_lea(pe, instr))
            .find_map(|vtable| {
                checked_rva_add(vtable, 24)
                    .and_then(|slot| pe.read_u64_rva(slot))
                    .and_then(|va| pe.va_to_rva(va))
            })?;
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
            && immediate_operand(instr, 1) == Some(u64::MAX)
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

#[cfg(test)]
mod tests {
    use iced_x86::{Decoder, DecoderOptions};

    use super::*;

    const E_LFANEW: usize = 0x80;
    const OPT_OFF: usize = E_LFANEW + 24;
    const OPT_SIZE: usize = 0xF0;
    const SEC_TABLE_OFF: usize = OPT_OFF + OPT_SIZE;

    struct SectionSpec<'a> {
        name: &'a [u8],
        virtual_size: u32,
        virtual_address: u32,
        raw_size: u32,
        raw_offset: u32,
    }

    fn write_u16(buf: &mut [u8], off: usize, val: u16) {
        buf[off..off + 2].copy_from_slice(&val.to_le_bytes());
    }

    fn write_u32(buf: &mut [u8], off: usize, val: u32) {
        buf[off..off + 4].copy_from_slice(&val.to_le_bytes());
    }

    fn write_u64(buf: &mut [u8], off: usize, val: u64) {
        buf[off..off + 8].copy_from_slice(&val.to_le_bytes());
    }

    fn build_pe(
        text_va: u32,
        text_bytes: &[u8],
        rdata_va: u32,
        rdata_bytes: &[u8],
        pdata_entries: &[(u32, u32)],
    ) -> PeImage {
        let text_raw = 0x400usize;
        let text_size = text_bytes.len().max(0x200);
        let rdata_raw = text_raw + text_size;
        let rdata_size = rdata_bytes.len().max(0x200);
        let data_raw = rdata_raw + rdata_size;
        let data_size = 0x200usize;
        let pdata_raw = data_raw + data_size;
        let pdata_size = (pdata_entries.len() * 12).max(0x200);
        let file_len = pdata_raw + pdata_size;

        let sections = [
            SectionSpec {
                name: b".text",
                virtual_size: text_size as u32,
                virtual_address: text_va,
                raw_size: text_size as u32,
                raw_offset: text_raw as u32,
            },
            SectionSpec {
                name: b".rdata",
                virtual_size: rdata_size as u32,
                virtual_address: rdata_va,
                raw_size: rdata_size as u32,
                raw_offset: rdata_raw as u32,
            },
            SectionSpec {
                name: b".data",
                virtual_size: data_size as u32,
                virtual_address: 0x5000,
                raw_size: data_size as u32,
                raw_offset: data_raw as u32,
            },
            SectionSpec {
                name: b".pdata",
                virtual_size: (pdata_entries.len() * 12) as u32,
                virtual_address: 0x6000,
                raw_size: pdata_size as u32,
                raw_offset: pdata_raw as u32,
            },
        ];

        let mut buf = vec![0u8; file_len];
        write_u16(&mut buf, 0, 0x5A4D);
        write_u32(&mut buf, 0x3C, E_LFANEW as u32);
        write_u32(&mut buf, E_LFANEW, 0x0000_4550);
        write_u16(&mut buf, E_LFANEW + 6, sections.len() as u16);
        write_u16(&mut buf, E_LFANEW + 20, OPT_SIZE as u16);
        write_u16(&mut buf, OPT_OFF, 0x020B);
        write_u32(&mut buf, OPT_OFF + 16, text_va);
        write_u64(&mut buf, OPT_OFF + 24, 0x0000_0001_4000_0000);
        write_u32(&mut buf, OPT_OFF + 56, 0xFFFF_FFFF);
        write_u32(&mut buf, OPT_OFF + 108, 16);

        for (idx, sec) in sections.iter().enumerate() {
            let off = SEC_TABLE_OFF + idx * 40;
            let copy_len = sec.name.len().min(8);
            buf[off..off + copy_len].copy_from_slice(&sec.name[..copy_len]);
            write_u32(&mut buf, off + 8, sec.virtual_size);
            write_u32(&mut buf, off + 12, sec.virtual_address);
            write_u32(&mut buf, off + 16, sec.raw_size);
            write_u32(&mut buf, off + 20, sec.raw_offset);
        }

        buf[text_raw..text_raw + text_bytes.len()].copy_from_slice(text_bytes);
        buf[rdata_raw..rdata_raw + rdata_bytes.len()].copy_from_slice(rdata_bytes);
        for (idx, &(begin, end)) in pdata_entries.iter().enumerate() {
            let off = pdata_raw + idx * 12;
            write_u32(&mut buf, off, begin);
            write_u32(&mut buf, off + 4, end);
            write_u32(&mut buf, off + 8, 0);
        }

        let file = tempfile::NamedTempFile::new().expect("create temp PE");
        std::fs::write(file.path(), &buf).expect("write temp PE");
        PeImage::open_readonly(file.path()).expect("parse synthetic PE")
    }

    fn decode_bytes(bytes: &[u8]) -> Vec<Instruction> {
        Decoder::with_ip(64, bytes, 0x1000, DecoderOptions::NONE)
            .into_iter()
            .collect()
    }

    #[test]
    fn missing_text_offs_ignores_cmp_reg_mem_without_panicking() {
        // cmp rax, qword ptr [rdi + 0x18]
        let adversarial = decode_bytes(&[0x48, 0x3B, 0x47, 0x18]);
        assert!(missing_text_offs(&adversarial).is_empty());

        // cmp rax, qword ptr [rdi + 0x18]; cmp qword ptr [rdi + 0x30], -1
        let mixed = decode_bytes(&[0x48, 0x3B, 0x47, 0x18, 0x48, 0x83, 0x7F, 0x30, 0xFF]);
        assert_eq!(missing_text_offs(&mixed), vec![0x30]);
    }

    #[test]
    fn solve_expression_ignores_cmp_reg_mem_without_panicking() {
        // cmp rax, qword ptr [rdi + 0x18]; lea rcx, [rdi + 0x18]
        let adversarial = decode_bytes(&[0x48, 0x3B, 0x47, 0x18, 0x48, 0x8D, 0x4F, 0x18]);
        assert_eq!(solve_expression(&adversarial), None);

        // cmp qword ptr [rdi + 0x18], -2; lea rcx, [rdi + 0x18]
        let valid = decode_bytes(&[0x48, 0x83, 0x7F, 0x18, 0xFE, 0x48, 0x8D, 0x4F, 0x18]);
        assert_eq!(solve_expression(&valid), Some(0x18));
    }

    #[test]
    fn solve_runtime_and_sends_emoji_ignore_cmp_reg_mem_without_panicking() {
        // Function 0x1000 (enter caller): mov rax, qword ptr gs:[0x58]; ret
        // Function 0x1020 (leave caller): cmp rax, qword ptr [rdi + 0x18]; cmp rax, qword ptr [rdi + 0x48]; ret
        let mut text = vec![0xCCu8; 0x80];
        let enter_fn = [0x65, 0x48, 0x8B, 0x04, 0x25, 0x58, 0x00, 0x00, 0x00, 0xC3];
        text[0x00..enter_fn.len()].copy_from_slice(&enter_fn);
        let adv_fn = [0x48, 0x3B, 0x47, 0x18, 0x48, 0x3B, 0x47, 0x48, 0xC3];
        text[0x20..0x20 + adv_fn.len()].copy_from_slice(&adv_fn);

        let pe = build_pe(
            0x1000,
            &text,
            0x3000,
            &[],
            &[(0x1000, 0x1010), (0x1020, 0x1030)],
        );

        let set_rva = 0x1040;
        let put_back_rva = 0x1050;
        let xref = TextXrefIndex::from_calls(vec![(set_rva, 0x1000), (put_back_rva, 0x1020)]);
        let max_depth = FxHashSet::from_iter([set_rva]);
        let wrong_order = FxHashSet::from_iter([put_back_rva]);
        assert_eq!(solve_runtime(&pe, &xref, &max_depth, &wrong_order), None);

        let body = FxHashSet::default();
        assert!(!sends_emoji(&pe, 0x1020, &body));
    }

    #[test]
    fn find_in_text_and_solve_create_emoji_skip_overflowing_rvas() {
        // Place pattern at offsets 0, 4, and 8 with .text VA = u32::MAX - 4.
        // Offsets 0 (u32::MAX - 4) and 4 (u32::MAX) fit; offset 8 overflows u32 and must be skipped.
        let mut text = vec![0u8; 0x40];
        let pat = b"AB";
        text[0..2].copy_from_slice(pat);
        text[4..6].copy_from_slice(pat);
        text[8..10].copy_from_slice(pat);
        let pe = build_pe(u32::MAX - 4, &text, 0x3000, &[], &[]);
        assert_eq!(find_in_text(&pe, pat), vec![u32::MAX - 4, u32::MAX]);

        // Craft BOX_EMOJI_START + 4 bytes + BOX_EMOJI_CALL + rel32 at .text VA = u32::MAX - 0x10
        // so `next = pe.text.virtual_address + call_end + 4` overflows u32 and is skipped.
        let mut emoji_text = vec![0u8; 0x40];
        emoji_text[0..BOX_EMOJI_START.len()].copy_from_slice(&BOX_EMOJI_START);
        let call_start = BOX_EMOJI_START.len() + 4;
        emoji_text[call_start..call_start + BOX_EMOJI_CALL.len()].copy_from_slice(&BOX_EMOJI_CALL);
        let pe_high = build_pe(u32::MAX - 0x10, &emoji_text, 0x3000, &[], &[]);
        assert_eq!(
            solve_create_emoji(&pe_high, &FxHashSet::default(), &FxHashSet::default()),
            None
        );

        // Craft a valid BOX_EMOJI_START/CALL that targets a function with `lea rax, [rip + disp]`
        // pointing at a vtable at u32::MAX - 8 in .rdata so `vtable + 24` overflows u32.
        let mut vt_text = vec![0u8; 0x80];
        vt_text[0..BOX_EMOJI_START.len()].copy_from_slice(&BOX_EMOJI_START);
        vt_text[call_start..call_start + BOX_EMOJI_CALL.len()].copy_from_slice(&BOX_EMOJI_CALL);
        let call_disp_off = call_start + BOX_EMOJI_CALL.len();
        let next_rva = 0x1000u32 + (call_disp_off as u32) + 4;
        let callee_rva = 0x1040u32;
        let rel = (callee_rva as i64 - next_rva as i64) as i32;
        vt_text[call_disp_off..call_disp_off + 4].copy_from_slice(&rel.to_le_bytes());
        // At 0x1040: lea rax, [rip + disp32] -> target = u32::MAX - 8
        // Instruction is 7 bytes (next RIP = 0x1047), disp = (u32::MAX - 8) - 0x1047 = -0x1050
        let lea_disp = ((u32::MAX - 8) as i64 - 0x1047i64) as i32;
        vt_text[0x40..0x43].copy_from_slice(&[0x48, 0x8D, 0x05]);
        vt_text[0x43..0x47].copy_from_slice(&lea_disp.to_le_bytes());
        vt_text[0x47] = 0xC3;
        let pe_vt = build_pe(
            0x1000,
            &vt_text,
            u32::MAX - 8,
            &[0u8; 0x20],
            &[(0x1000, 0x1030), (0x1040, 0x1048)],
        );
        assert_eq!(
            solve_create_emoji(&pe_vt, &FxHashSet::default(), &FxHashSet::default()),
            None
        );
    }
}
