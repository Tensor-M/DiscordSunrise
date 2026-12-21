use std::collections::BTreeMap;

use iced_x86::{Decoder, DecoderOptions, Mnemonic, OpKind, Register};
use rustc_hash::FxHashMap;
use sunrise_abi::StyleOffsetMap;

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
                                state[dst] = RegState::self_at(state[base].self_offset + disp);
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
                                    imm_u64: Some(instr.immediate(1)),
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
                            let delta = instr.immediate(1) as i64;
                            state[dst].self_offset += delta;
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
                        let sz = pe.read_u64_rva(vt + 0x08).unwrap_or(0);
                        let align = pe.read_u64_rva(vt + 0x10).unwrap_or(0);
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
                if tag_off.is_some() && data_off.is_none() && instr.op1_kind() == OpKind::Memory {
                    let disp = instr.memory_displacement64() as usize;
                    if disp >= 0x10 && disp < tag_off.unwrap() {
                        data_off = Some(disp);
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
