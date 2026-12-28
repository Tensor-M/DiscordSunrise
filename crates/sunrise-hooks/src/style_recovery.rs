use std::collections::BTreeMap;

use iced_x86::{Decoder, DecoderOptions, Mnemonic, OpKind, Register};
use rustc_hash::FxHashMap;
use sunrise_abi::StyleOffsetMap;

use crate::decode_helpers::{checked_rva_add, immediate_operand};
use crate::error::HooksError;
use crate::pe::PeImage;

const REQUIRED_STYLE_FIELD_SIZES: &[(&str, usize)] = &[
    ("text", 208),
    ("box_shadow", 24),
    ("aspect_ratio", 8),
    ("flex_grow", 8),
    ("flex_shrink", 8),
    ("opacity", 8),
    ("scrollbar_width", 8),
    ("border_widths", 32),
    ("corner_radii", 32),
    ("background", 72),
    ("padding", 32),
    ("gap", 16),
    ("inset", 32),
    ("size", 16),
    ("min_size", 16),
    ("max_size", 16),
    ("margin", 32),
    ("flex_basis", 8),
    ("grid_location", 16),
    ("border_color", 20),
    ("border_style", 4),
    ("grid_cols", 4),
    ("grid_rows", 4),
    ("overflow", 2),
    ("visibility", 1),
    ("allow_concurrent_scroll", 1),
    ("restrict_scroll_to_axis", 1),
    ("position", 1),
    ("flex_wrap", 1),
    ("display", 1),
    ("flex_direction", 1),
    ("align_items", 1),
    ("align_self", 1),
    ("align_content", 1),
    ("justify_content", 1),
    ("mouse_cursor", 1),
];

const REQUIRED_TEXT_FIELD_SIZES: &[(&str, usize)] = &[
    ("line_clamp", 16),
    ("text_overflow", 32),
    ("font_weight", 8),
    ("font_size", 8),
    ("strikethrough", 24),
    ("line_height", 8),
    ("font_family", 24),
    ("font_features", 8),
    ("font_fallbacks", 8),
    ("color", 20),
    ("background_color", 20),
    ("underline", 28),
    ("font_style", 1),
    ("white_space", 1),
    ("text_align", 1),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DivLayoutInfo {
    pub div_size: usize,
    pub interactivity_size: usize,
    pub div_children_offset: usize,
    pub div_children_tag_offset: usize,
    pub interactivity_style_ptr_offset: usize,
    pub drawable_div_inner_offset: usize,
    pub any_element_drop_rva: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RegState {
    is_self_ptr: bool,
    self_offset: i64,
    rdata_rva: Option<u32>,
    imm_u64: Option<u64>,
}

impl RegState {
    const fn unknown() -> Self {
        Self {
            is_self_ptr: false,
            self_offset: 0,
            rdata_rva: None,
            imm_u64: None,
        }
    }

    const fn self_at(offset: i64) -> Self {
        Self {
            is_self_ptr: true,
            self_offset: offset,
            rdata_rva: None,
            imm_u64: None,
        }
    }
}

fn reg_slot(reg: Register) -> Option<usize> {
    match reg {
        Register::RAX | Register::EAX | Register::AX | Register::AL => Some(0),
        Register::RCX | Register::ECX | Register::CX | Register::CL => Some(1),
        Register::RDX | Register::EDX | Register::DX | Register::DL => Some(2),
        Register::RBX | Register::EBX | Register::BX | Register::BL => Some(3),
        Register::RSP | Register::ESP | Register::SP | Register::SPL => Some(4),
        Register::RBP | Register::EBP | Register::BP | Register::BPL => Some(5),
        Register::RSI | Register::ESI | Register::SI | Register::SIL => Some(6),
        Register::RDI | Register::EDI | Register::DI | Register::DIL => Some(7),
        Register::R8 | Register::R8D | Register::R8W | Register::R8L => Some(8),
        Register::R9 | Register::R9D | Register::R9W | Register::R9L => Some(9),
        Register::R10 | Register::R10D | Register::R10W | Register::R10L => Some(10),
        Register::R11 | Register::R11D | Register::R11W | Register::R11L => Some(11),
        Register::R12 | Register::R12D | Register::R12W | Register::R12L => Some(12),
        Register::R13 | Register::R13D | Register::R13W | Register::R13L => Some(13),
        Register::R14 | Register::R14D | Register::R14W | Register::R14L => Some(14),
        Register::R15 | Register::R15D | Register::R15W | Register::R15L => Some(15),
        _ => None,
    }
}

fn apply_reg_state_instr(state: &mut [RegState; 16], instr: &iced_x86::Instruction) {
    match instr.mnemonic() {
        Mnemonic::Lea => {
            if let Some(dst) = reg_slot(instr.op0_register()) {
                if instr.op1_kind() == OpKind::Memory {
                    if instr.memory_base() == Register::RIP {
                        let target = instr.ip_rel_memory_address() as u32;
                        state[dst] = RegState {
                            is_self_ptr: false,
                            self_offset: 0,
                            rdata_rva: Some(target),
                            imm_u64: None,
                        };
                    } else if let Some(base) = reg_slot(instr.memory_base()) {
                        if state[base].is_self_ptr && instr.memory_index() == Register::None {
                            let disp = instr.memory_displacement64() as i64;
                            state[dst] = state[base]
                                .self_offset
                                .checked_add(disp)
                                .map_or(RegState::unknown(), RegState::self_at);
                        } else {
                            state[dst] = RegState::unknown();
                        }
                    } else {
                        state[dst] = RegState::unknown();
                    }
                }
            }
        }
        Mnemonic::Mov => {
            if instr.op0_kind() == OpKind::Register {
                if let Some(dst) = reg_slot(instr.op0_register()) {
                    match instr.op1_kind() {
                        OpKind::Register => {
                            if let Some(src) = reg_slot(instr.op1_register()) {
                                state[dst] = state[src];
                            } else {
                                state[dst] = RegState::unknown();
                            }
                        }
                        OpKind::Immediate8
                        | OpKind::Immediate16
                        | OpKind::Immediate32
                        | OpKind::Immediate32to64
                        | OpKind::Immediate64 => {
                            state[dst] = RegState {
                                is_self_ptr: false,
                                self_offset: 0,
                                rdata_rva: None,
                                imm_u64: immediate_operand(instr, 1),
                            };
                        }
                        _ => {
                            state[dst] = RegState::unknown();
                        }
                    }
                }
            }
        }
        Mnemonic::Add => {
            if instr.op0_kind() == OpKind::Register {
                if let Some(dst) = reg_slot(instr.op0_register()) {
                    if state[dst].is_self_ptr
                        && matches!(
                            instr.op1_kind(),
                            OpKind::Immediate8to64 | OpKind::Immediate32to64 | OpKind::Immediate32
                        )
                    {
                        state[dst] = immediate_operand(instr, 1)
                            .and_then(|delta| state[dst].self_offset.checked_add(delta as i64))
                            .map_or(RegState::unknown(), RegState::self_at);
                    }
                }
            }
        }
        Mnemonic::Xor => {
            if instr.op0_kind() == OpKind::Register
                && instr.op1_kind() == OpKind::Register
                && instr.op0_register() == instr.op1_register()
            {
                if let Some(dst) = reg_slot(instr.op0_register()) {
                    state[dst] = RegState {
                        is_self_ptr: false,
                        self_offset: 0,
                        rdata_rva: None,
                        imm_u64: Some(0),
                    };
                }
            }
        }
        _ => {}
    }
}

fn extract_debug_struct_fields(
    pe: &PeImage,
    debug_fmt_rva: u32,
    struct_size: usize,
    label: &str,
) -> Result<BTreeMap<String, usize>, HooksError> {
    let func = pe
        .find_function(debug_fmt_rva)
        .ok_or_else(|| HooksError::StyleRecovery(format!("{label} not in .pdata")))?;
    let code = pe
        .function_bytes(func)
        .ok_or_else(|| HooksError::StyleRecovery(format!("failed to read {label}")))?;

    let mut decoder = Decoder::with_ip(64, code, func.begin_rva as u64, DecoderOptions::NONE);
    let mut instrs = Vec::with_capacity(code.len() / 3);
    while decoder.can_decode() {
        instrs.push(decoder.decode());
    }

    let mut call_counts: FxHashMap<u32, usize> = FxHashMap::default();
    for instr in &instrs {
        if instr.mnemonic() == Mnemonic::Call && instr.op0_kind() == OpKind::NearBranch64 {
            let target = instr.near_branch64() as u32;
            *call_counts.entry(target).or_insert(0) += 1;
        }
    }
    let debug_field_fn = call_counts
        .into_iter()
        .max_by_key(|&(_, count)| count)
        .filter(|&(_, count)| count >= 10)
        .map(|(rva, _)| rva)
        .ok_or_else(|| HooksError::StyleRecovery("DebugStruct::field callee not found".to_owned()))?;

    let mut self_reg_slot = 1usize;
    for instr in instrs.iter().take(24) {
        if instr.mnemonic() == Mnemonic::Mov
            && instr.op0_kind() == OpKind::Register
            && instr.op1_kind() == OpKind::Register
            && reg_slot(instr.op1_register()) == Some(1)
        {
            if let Some(dst) = reg_slot(instr.op0_register()) {
                if matches!(dst, 3 | 6 | 7 | 12..=15) {
                    self_reg_slot = dst;
                    break;
                }
            }
        }
    }

    let mut fields: BTreeMap<String, usize> = BTreeMap::new();
    let mut state = [RegState::unknown(); 16];
    state[self_reg_slot] = RegState::self_at(0);

    for (idx, instr) in instrs.iter().enumerate() {
        match instr.mnemonic() {
            Mnemonic::Call => {
                if instr.op0_kind() == OpKind::NearBranch64
                    && (instr.near_branch64() as u32) == debug_field_fn
                {
                    let name_rva = state[2].rdata_rva;
                    let name_len = state[8].imm_u64.map(|v| v as usize);
                    let mut field_off = if state[9].is_self_ptr && state[9].self_offset >= 0 {
                        Some(state[9].self_offset as usize)
                    } else {
                        None
                    };

                    if field_off == Some(0) {
                        if let Some(adj) = find_recent_self_add(&instrs, idx, self_reg_slot) {
                            field_off = Some(adj);
                        }
                    }

                    if let (Some(srva), Some(slen), Some(off)) = (name_rva, name_len, field_off) {
                        if slen > 0 && slen <= 64 && off < struct_size {
                            if let Some(raw_name) = pe.slice_rva(srva, slen) {
                                if let Ok(name) = std::str::from_utf8(raw_name) {
                                    if name
                                        .bytes()
                                        .all(|b| b.is_ascii_lowercase() || b == b'_' || b.is_ascii_digit())
                                    {
                                        fields.entry(name.to_owned()).or_insert(off);
                                    }
                                }
                            }
                        }
                    }
                }
                for volatile in [0usize, 1, 2, 8, 9, 10, 11] {
                    state[volatile] = RegState::unknown();
                }
                state[self_reg_slot] = RegState::self_at(0);
            }
            _ => apply_reg_state_instr(&mut state, instr),
        }
    }

    Ok(fields)
}

pub fn recover_style_offset_map(
    pe: &PeImage,
    style_debug_fmt_rva: u32,
    struct_size: usize,
    interactivity_style_ptr_offset: usize,
) -> Result<StyleOffsetMap, HooksError> {
    let fields = extract_debug_struct_fields(pe, style_debug_fmt_rva, struct_size, "StyleRefinement::fmt")?;
    let map = StyleOffsetMap {
        struct_size,
        interactivity_style_ptr_offset,
        fields,
        text_struct_size: 0,
        text_fields: BTreeMap::new(),
    };

    if !map.validate_bounds() {
        return Err(HooksError::StyleRecovery(
            "recovered StyleOffsetMap failed bounds invariant".to_owned(),
        ));
    }
    if !map.validate_non_overlapping(REQUIRED_STYLE_FIELD_SIZES) {
        return Err(HooksError::StyleRecovery(
            "recovered StyleOffsetMap failed non-overlapping field invariant".to_owned(),
        ));
    }
    for required in ["display", "position", "overflow", "padding", "margin", "size", "background"] {
        if !map.fields.contains_key(required) {
            return Err(HooksError::StyleRecovery(format!(
                "missing required StyleRefinement field: {required}"
            )));
        }
    }
    Ok(map)
}

pub fn recover_text_style_offset_map(
    pe: &PeImage,
    text_debug_fmt_rva: u32,
    style_map: &mut StyleOffsetMap,
) -> Result<(), HooksError> {
    let text_base = style_map.field("text").unwrap_or(0);
    let next_off = style_map
        .fields
        .values()
        .copied()
        .filter(|&off| off > text_base)
        .min()
        .unwrap_or(208);
    let text_struct_size = next_off.saturating_sub(text_base);
    if !(128..=512).contains(&text_struct_size) {
        return Err(HooksError::StyleRecovery(
            "unexpected TextStyleRefinement struct size".to_owned(),
        ));
    }
    let text_fields =
        extract_debug_struct_fields(pe, text_debug_fmt_rva, text_struct_size, "TextStyleRefinement::fmt")?;
    style_map.text_struct_size = text_struct_size;
    style_map.text_fields = text_fields;

    if !style_map.validate_text_bounds() {
        style_map.text_struct_size = 0;
        style_map.text_fields.clear();
        return Err(HooksError::StyleRecovery(
            "recovered TextStyleRefinement failed bounds invariant".to_owned(),
        ));
    }
    if !style_map.validate_text_non_overlapping(REQUIRED_TEXT_FIELD_SIZES) {
        style_map.text_struct_size = 0;
        style_map.text_fields.clear();
        return Err(HooksError::StyleRecovery(
            "recovered TextStyleRefinement failed non-overlapping field invariant".to_owned(),
        ));
    }
    for required in ["color", "font_size", "line_height", "font_weight", "font_family"] {
        if !style_map.text_fields.contains_key(required) {
            style_map.text_struct_size = 0;
            style_map.text_fields.clear();
            return Err(HooksError::StyleRecovery(format!(
                "missing required TextStyleRefinement field: {required}"
            )));
        }
    }
    Ok(())
}

fn find_recent_self_add(
    instrs: &[iced_x86::Instruction],
    call_idx: usize,
    self_reg_slot: usize,
) -> Option<usize> {
    let start = call_idx.saturating_sub(10);
    for instr in instrs[start..call_idx].iter().rev() {
        if instr.mnemonic() == Mnemonic::Call {
            break;
        }
        if instr.mnemonic() == Mnemonic::Add
            && instr.op0_kind() == OpKind::Register
            && reg_slot(instr.op0_register()) == Some(self_reg_slot)
            && matches!(
                instr.op1_kind(),
                OpKind::Immediate8to64 | OpKind::Immediate32to64 | OpKind::Immediate32
            )
        {
            let imm = instr.immediate(1) as i64;
            if imm > 0 && imm < 4096 {
                return Some(imm as usize);
            }
        }
    }
    None
}

pub fn recover_div_layout(
    pe: &PeImage,
    div_new_rva: u32,
    div_into_any_rva: u32,
    tracking_alloc_rva: u32,
    tracking_dealloc_rva: u32,
    div_styled_setter_rva: Option<u32>,
) -> Result<DivLayoutInfo, HooksError> {
    let interactivity_size = extract_alloc_size_in_fn(pe, div_new_rva, tracking_alloc_rva)
        .ok_or_else(|| HooksError::StyleRecovery("failed to recover interactivity_size".to_owned()))?;

    let mut div_size = 136usize;
    let mut div_children_offset = None;
    let mut div_children_tag_offset = None;
    let mut any_element_drop_rva = None;
    let mut drawable_div_size = None;

    if let Some(into_any_fn) = pe.find_function(div_into_any_rva) {
        if let Some(into_bytes) = pe.function_bytes(into_any_fn) {
            let mut dec = Decoder::with_ip(64, into_bytes, into_any_fn.begin_rva as u64, DecoderOptions::NONE);
            let mut callees = Vec::new();
            let rdata_start = pe.rdata.virtual_address;
            let rdata_end = rdata_start.saturating_add(pe.rdata.virtual_size);
            while dec.can_decode() {
                let instr = dec.decode();
                if instr.mnemonic() == Mnemonic::Call && instr.op0_kind() == OpKind::NearBranch64 {
                    callees.push(instr.near_branch64() as u32);
                } else if instr.mnemonic() == Mnemonic::Lea && instr.is_ip_rel_memory_operand() {
                    let vt = instr.ip_rel_memory_address() as u32;
                    if vt >= rdata_start && vt < rdata_end {
                        let sz = checked_rva_add(vt, 0x08)
                            .and_then(|rva| pe.read_u64_rva(rva))
                            .unwrap_or(0);
                        let align = checked_rva_add(vt, 0x10)
                            .and_then(|rva| pe.read_u64_rva(rva))
                            .unwrap_or(0);
                        if (192..=512).contains(&sz) && align == 8 {
                            drawable_div_size = Some(sz as usize);
                        }
                    }
                }
            }
            for callee in callees {
                if let Some((data_off, tag_off, dealloc_sz, elem_drop_rva)) =
                    inspect_div_drop_callee(pe, callee, tracking_dealloc_rva)
                {
                    if dealloc_sz == interactivity_size {
                        div_children_offset = Some(data_off);
                        div_children_tag_offset = Some(tag_off);
                        div_size = tag_off + 8;
                        any_element_drop_rva = elem_drop_rva;
                        break;
                    }
                }
            }
        }
    }

    let interactivity_style_ptr_offset = div_styled_setter_rva
        .and_then(|rva| extract_interactivity_style_offset(pe, rva))
        .ok_or_else(|| {
            HooksError::StyleRecovery("failed to recover interactivity_style_ptr_offset".to_owned())
        })?;

    let div_children_offset = div_children_offset
        .ok_or_else(|| HooksError::StyleRecovery("failed to recover div_children offset".to_owned()))?;
    let div_children_tag_offset = div_children_tag_offset.unwrap_or(div_children_offset + 64);

    if div_children_offset >= div_size || div_children_tag_offset >= div_size {
        return Err(HooksError::StyleRecovery(
            "div_children offset exceeds div_size".to_owned(),
        ));
    }

    let drawable_div_inner_offset = drawable_div_size
        .and_then(|total| total.checked_sub(div_size))
        .filter(|&off| (64..=256).contains(&off))
        .unwrap_or(div_size);

    Ok(DivLayoutInfo {
        div_size,
        interactivity_size,
        div_children_offset,
        div_children_tag_offset,
        interactivity_style_ptr_offset,
        drawable_div_inner_offset,
        any_element_drop_rva,
    })
}

pub fn extract_alloc_size_in_fn(pe: &PeImage, fn_rva: u32, alloc_rva: u32) -> Option<usize> {
    let func = pe.find_function(fn_rva)?;
    let code = pe.function_bytes(func)?;
    let mut dec = Decoder::with_ip(64, code, func.begin_rva as u64, DecoderOptions::NONE);
    let mut last_rcx_imm: Option<u64> = None;
    while dec.can_decode() {
        let instr = dec.decode();
        if instr.mnemonic() == Mnemonic::Mov
            && instr.op0_kind() == OpKind::Register
            && reg_slot(instr.op0_register()) == Some(1)
            && matches!(
                instr.op1_kind(),
                OpKind::Immediate32 | OpKind::Immediate32to64 | OpKind::Immediate64
            )
        {
            last_rcx_imm = Some(instr.immediate(1));
        } else if instr.mnemonic() == Mnemonic::Call && instr.op0_kind() == OpKind::NearBranch64 {
            if (instr.near_branch64() as u32) == alloc_rva {
                if let Some(sz) = last_rcx_imm {
                    if sz >= 16 && sz <= 65_536 {
                        return Some(sz as usize);
                    }
                }
            }
            last_rcx_imm = None;
        }
    }
    None
}

fn is_any_element_drop_fn(pe: &PeImage, fn_rva: u32, tracking_dealloc_rva: u32) -> bool {
    let Some(func) = pe.find_function(fn_rva) else {
        return false;
    };
    if !(120..=320).contains(&func.len()) {
        return false;
    }
    let Some(code) = pe.function_bytes(func) else {
        return false;
    };
    let dec = Decoder::with_ip(64, code, func.begin_rva as u64, DecoderOptions::NONE);
    let mut saw_stride_32 = false;
    let mut saw_arena_dealloc = false;
    let mut saw_test_rdx = false;
    let mut last_rdx_imm: Option<u64> = None;
    for (idx, instr) in dec.into_iter().enumerate() {
        if idx < 12
            && instr.mnemonic() == Mnemonic::Test
            && instr.op0_kind() == OpKind::Register
            && instr.op1_kind() == OpKind::Register
            && reg_slot(instr.op0_register()) == Some(2)
            && reg_slot(instr.op1_register()) == Some(2)
        {
            saw_test_rdx = true;
        }
        match instr.mnemonic() {
            Mnemonic::Add => {
                if instr.op0_kind() == OpKind::Register
                    && matches!(
                        instr.op1_kind(),
                        OpKind::Immediate8 | OpKind::Immediate8to64 | OpKind::Immediate32
                    )
                    && instr.immediate(1) == 0x20
                {
                    saw_stride_32 = true;
                }
            }
            Mnemonic::Mov => {
                if instr.op0_kind() == OpKind::Register
                    && reg_slot(instr.op0_register()) == Some(2)
                    && matches!(
                        instr.op1_kind(),
                        OpKind::Immediate8
                            | OpKind::Immediate8to64
                            | OpKind::Immediate32
                            | OpKind::Immediate32to64
                    )
                {
                    last_rdx_imm = Some(instr.immediate(1));
                }
            }
            Mnemonic::Call => {
                if instr.op0_kind() == OpKind::NearBranch64
                    && (instr.near_branch64() as u32) == tracking_dealloc_rva
                    && last_rdx_imm == Some(0x70)
                {
                    saw_arena_dealloc = true;
                }
            }
            _ => {}
        }
    }
    saw_test_rdx && saw_stride_32 && saw_arena_dealloc
}

pub(crate) fn inspect_div_drop_callee(
    pe: &PeImage,
    fn_rva: u32,
    tracking_dealloc_rva: u32,
) -> Option<(usize, usize, usize, Option<u32>)> {
    let func = pe.find_function(fn_rva)?;
    if func.len() < 120 || func.len() > 2048 {
        return None;
    }
    let code = pe.function_bytes(func)?;
    let mut dec = Decoder::with_ip(64, code, func.begin_rva as u64, DecoderOptions::NONE);
    let mut tag_off: Option<usize> = None;
    let mut data_off: Option<usize> = None;
    let mut dealloc_size: Option<usize> = None;
    let mut elem_drop_rva: Option<u32> = None;
    let mut last_rdx_imm: Option<u64> = None;
    let mut last_tag_reg: Option<usize> = None;

    while dec.can_decode() {
        let instr = dec.decode();
        match instr.mnemonic() {
            Mnemonic::Mov => {
                if instr.op0_kind() == OpKind::Register && instr.op1_kind() == OpKind::Memory {
                    let disp = instr.memory_displacement64() as usize;
                    if disp >= 0x40 && disp < 0x100 && (disp % 8 == 0) {
                        if let Some(dst) = reg_slot(instr.op0_register()) {
                            if tag_off.is_none() {
                                last_tag_reg = Some(dst);
                                tag_off = Some(disp);
                            }
                        }
                    }
                } else if instr.op0_kind() == OpKind::Register
                    && reg_slot(instr.op0_register()) == Some(2)
                    && matches!(
                        instr.op1_kind(),
                        OpKind::Immediate32 | OpKind::Immediate32to64 | OpKind::Immediate64
                    )
                {
                    last_rdx_imm = Some(instr.immediate(1));
                }
            }
            Mnemonic::Cmp => {
                if instr.op0_kind() == OpKind::Register
                    && reg_slot(instr.op0_register()) == last_tag_reg
                    && matches!(instr.op1_kind(), OpKind::Immediate8 | OpKind::Immediate8to64)
                    && instr.immediate(1) == 2
                {
                } else if tag_off.is_some() && data_off.is_none() && last_tag_reg.is_some() {
                    if instr.op0_kind() == OpKind::Register
                        && reg_slot(instr.op0_register()) == last_tag_reg
                    {
                        tag_off = None;
                        last_tag_reg = None;
                    }
                }
            }
            Mnemonic::Movups | Mnemonic::Movdqu => {
                if let Some(tag) = tag_off {
                    if data_off.is_none() && instr.op1_kind() == OpKind::Memory {
                        let disp = instr.memory_displacement64() as usize;
                        if disp >= 0x10 && disp < tag {
                            data_off = Some(disp);
                        }
                    }
                }
            }
            Mnemonic::Call => {
                if instr.op0_kind() == OpKind::NearBranch64 {
                    let callee = instr.near_branch64() as u32;
                    if callee == tracking_dealloc_rva {
                        if let Some(sz) = last_rdx_imm {
                            if (1000..=2048).contains(&sz) {
                                dealloc_size = Some(sz as usize);
                            }
                        }
                    } else if elem_drop_rva.is_none()
                        && is_any_element_drop_fn(pe, callee, tracking_dealloc_rva)
                    {
                        elem_drop_rva = Some(callee);
                    }
                }
            }
            _ => {}
        }
    }
    Some((data_off?, tag_off?, dealloc_size?, elem_drop_rva))
}

pub fn extract_interactivity_style_offset(pe: &PeImage, fn_rva: u32) -> Option<usize> {
    let func = pe.find_function(fn_rva)?;
    let code = pe.function_bytes(func)?;
    let mut dec = Decoder::with_ip(64, code, func.begin_rva as u64, DecoderOptions::NONE);
    let mut saw_div_interactivity_load = false;
    while dec.can_decode() {
        let instr = dec.decode();
        if instr.mnemonic() == Mnemonic::Mov
            && instr.op0_kind() == OpKind::Register
            && instr.op1_kind() == OpKind::Memory
        {
            let disp = instr.memory_displacement64() as usize;
            if disp == 8 {
                saw_div_interactivity_load = true;
            } else if saw_div_interactivity_load && (0x300..0x500).contains(&disp) && (disp % 8 == 0)
            {
                return Some(disp);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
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

    fn decode_one(bytes: &[u8]) -> iced_x86::Instruction {
        let mut dec = Decoder::with_ip(64, bytes, 0x1000, DecoderOptions::NONE);
        dec.decode()
    }

    #[test]
    fn reg_state_lea_and_add_overflow_reset_to_unknown() {
        // lea r9, [rbx + 0x10]
        let lea_pos = decode_one(&[0x4C, 0x8D, 0x4B, 0x10]);
        // lea r9, [rbx - 0x10]
        let lea_neg = decode_one(&[0x4C, 0x8D, 0x4B, 0xF0]);
        // add r9, 0x10
        let add_pos = decode_one(&[0x49, 0x83, 0xC1, 0x10]);
        // add r9, -0x10
        let add_neg = decode_one(&[0x49, 0x83, 0xC1, 0xF0]);

        let mut state = [RegState::unknown(); 16];
        state[3] = RegState::self_at(i64::MAX - 4);
        apply_reg_state_instr(&mut state, &lea_pos);
        assert_eq!(state[9], RegState::unknown());

        state[3] = RegState::self_at(i64::MIN + 4);
        apply_reg_state_instr(&mut state, &lea_neg);
        assert_eq!(state[9], RegState::unknown());

        state[9] = RegState::self_at(i64::MAX - 4);
        apply_reg_state_instr(&mut state, &add_pos);
        assert_eq!(state[9], RegState::unknown());

        state[9] = RegState::self_at(i64::MIN + 4);
        apply_reg_state_instr(&mut state, &add_neg);
        assert_eq!(state[9], RegState::unknown());

        // Non-overflowing lea and add still track self_offset accurately.
        state[3] = RegState::self_at(0x20);
        apply_reg_state_instr(&mut state, &lea_pos);
        assert_eq!(state[9], RegState::self_at(0x30));
        apply_reg_state_instr(&mut state, &add_pos);
        assert_eq!(state[9], RegState::self_at(0x40));
    }

    #[test]
    fn recover_div_layout_skips_overflowing_vtable_rvas() {
        let mut text = vec![0x90u8; 0x200];
        let alloc_rva = 0x1180u32;

        // div_new at 0x1000: mov ecx, 0x400; call alloc_rva; ret
        text[0x00..0x05].copy_from_slice(&[0xB9, 0x00, 0x04, 0x00, 0x00]);
        let call_rel = (alloc_rva as i64 - 0x100Ai64) as i32;
        text[0x05] = 0xE8;
        text[0x06..0x0A].copy_from_slice(&call_rel.to_le_bytes());
        text[0x0A] = 0xC3;

        // div_into_any at 0x1040: lea rax, [rip + disp] targeting vt = u32::MAX - 4; ret
        // Next RIP = 0x1047, target = u32::MAX - 4 -> disp = (u32::MAX - 4) - 0x1047 = -0x104C
        let lea_disp = ((u32::MAX - 4) as i64 - 0x1047i64) as i32;
        text[0x40..0x43].copy_from_slice(&[0x48, 0x8D, 0x05]);
        text[0x43..0x47].copy_from_slice(&lea_disp.to_le_bytes());
        text[0x47] = 0xC3;

        let pe = build_pe(
            0x1000,
            &text,
            u32::MAX - 4,
            &[0u8; 0x20],
            &[(0x1000, 0x1020), (0x1040, 0x1060)],
        );

        let res = recover_div_layout(&pe, 0x1000, 0x1040, alloc_rva, 0x1190, None);
        assert!(res.is_err());
    }

    #[test]
    fn inspect_div_drop_callee_handles_missing_tag_off_without_panicking() {
        // Function of length 0x90 (144 bytes, within 120..=2048):
        // movups xmm0, [rcx + 0x20] before any tag_off load, followed by ret.
        let mut text = vec![0x90u8; 0x100];
        text[0x00..0x04].copy_from_slice(&[0x0F, 0x10, 0x41, 0x20]);
        text[0x04] = 0xC3;

        let pe = build_pe(0x1000, &text, 0x3000, &[], &[(0x1000, 0x1090)]);
        assert_eq!(inspect_div_drop_callee(&pe, 0x1000, 0x1200), None);
    }
}
