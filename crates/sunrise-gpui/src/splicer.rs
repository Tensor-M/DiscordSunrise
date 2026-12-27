use parking_lot::RwLock;
use std::alloc::{Layout, alloc_zeroed, dealloc};
use std::cell::Cell;
use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicPtr, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use sunrise_abi::{
    AlignValue, ColorValue, DisplayValue, Edges, FlexDir, GLOBAL_TRACKING_LIVE_BYTES, HandlerId,
    JustifyValue, LengthValue, LocatorTable, NodeId, OFF_DIV_CHILDREN, OFF_DIV_SIZE,
    OFF_INTERACTIVITY_SIZE, OFF_MANA_CHECKBOX_DESC_SIZE, OFF_MANA_RADIO_DESC_SIZE,
    OFF_MANA_SWITCH_DESC_SIZE, OFF_STYLE_SIZE, OverflowValue, RVA_ANY_ELEMENT_DROP,
    RVA_GPUI_DIV_INTO_ANY, RVA_GPUI_DIV_NEW, RVA_GPUI_STYLE_DEFAULT, OFF_INTERACTIVITY_HITBOX,
    RVA_DIV_SET_LABEL, RVA_DIV_SET_TOOLTIP,
    RVA_LEY_PROGRESS_BAR, RVA_LEY_SPINNER, RVA_LEY_TOOLTIP, RVA_MANA_CHECKBOX, RVA_MANA_ICON,
    RVA_MANA_RADIO, RVA_MANA_SWITCH, RVA_TRACKING_ALLOC, RVA_TRACKING_DEALLOC, StyleProps,
    SunriseCaps, TaffyPatch, UiNode, VisualStylePatch, WidgetType,
};

static GLOBAL_MATERIALIZER: OnceLock<Arc<VNodeMaterializer>> = OnceLock::new();
static ORIG_LEYLINE_MENU_COPY: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static LEYLINE_MENU_ACTIVE: AtomicBool = AtomicBool::new(false);

use crate::error::GpuiError;
use crate::seams::{
    INTERACTIVITY_STYLE_PTR_OFFSET, MAX_STYLE_REFINEMENT_SIZE, ManaThemeTokens,
    STYLE_REFINEMENT_SIZE, StyleExtraPatch, StyleRefinementPatcher, encode_gpui_length,
};
use crate::settings_shell::{
    PhoenixSharedString24, intern_static_str, make_element_id_name_40,
    make_counted_shared_string_24, make_phoenix_shared_string_24,
};
use crate::zoom::zoomed;

pub const PHOENIX_DIV_SIZE: usize = 136;
pub const MAX_PHOENIX_DIV_SIZE: usize = 512;
pub const PHOENIX_SVG_SIZE: usize = 0x5A8;
const BLOCK_MOUSE: u8 = 1;
const BLOCK_MOUSE_EXCEPT_SCROLL: u8 = 2;
pub const PHOENIX_INTERACTIVITY_SIZE: usize = 1272;
pub const PHOENIX_ANY_ELEMENT_SIZE: usize = 32;
pub const PHOENIX_DIV_CHILDREN_DEFAULT_OFFSET: usize = 64;
pub const PHOENIX_DIV_CHILDREN_TAG_OFFSET: usize = 128;
pub const PHOENIX_DIV_CHILDREN_INLINE_CAP: usize = 2;
pub const LEYLINE_MENU_DESCRIPTOR_SIZE: usize = 176;
pub const VALID_DIV_CHILDREN_OFFSETS: &[usize] = &[16, 32, 48, 64, 128];
pub const PHOENIX_GPUI_SVG_NEW_RVA: u32 = 0x0CFD_52A0;
pub const PHOENIX_GPUI_SVG_INTO_ANY_RVA: u32 = 0x0B52_6590;
pub const PHOENIX_MANA_ICON_INTO_ANY_RVA: u32 = 0x0798_16D9;
pub const PHOENIX_MANA_ICON_INTO_ANY_PROLOGUE: [u8; 16] = [
    0x56, 0x57, 0x48, 0x81, 0xEC, 0x08, 0x02, 0x00, 0x00, 0x48, 0x89, 0xCE, 0xF3, 0x0F, 0x10, 0x84,
];
pub const SVG_STYLE_PTR_OFFSET: usize = 0x448;
pub const SVG_PATH_OFFSET: usize = 0x550;
pub const PHOENIX_IMAGE_SIZE: usize = 0x568;
pub const STYLE_FONT_WEIGHT_OFFSET: usize = 0x30;
pub const STYLE_FONT_SIZE_OFFSET: usize = 0x38;
pub const STYLE_LINE_HEIGHT_OFFSET: usize = 0x58;
pub const STYLE_TEXT_COLOR_OFFSET: usize = 0x88;
pub const STYLE_FLEX_GROW_OFFSET: usize = 0xF0;
pub const STYLE_FLEX_SHRINK_OFFSET: usize = 0xF8;
pub const STYLE_OPACITY_OFFSET: usize = 0x100;
pub const STYLE_BORDER_WIDTHS_OFFSET: usize = 0x110;
pub const STYLE_CORNER_RADII_OFFSET: usize = 0x130;
pub const STYLE_BACKGROUND_OFFSET: usize = 0x150;
pub const STYLE_PADDING_OFFSET: usize = 0x198;
pub const STYLE_PADDING_TOP_OFFSET: usize = 0x198;
pub const STYLE_PADDING_BOTTOM_OFFSET: usize = 0x1A8;
pub const STYLE_GAP_OFFSET: usize = 0x1B8;
pub const STYLE_INSET_OFFSET: usize = 0x1C8;
pub const STYLE_WIDTH_OFFSET: usize = 0x1E8;
pub const STYLE_HEIGHT_OFFSET: usize = 0x1F0;
pub const STYLE_MIN_WIDTH_OFFSET: usize = 0x1F8;
pub const STYLE_MIN_HEIGHT_OFFSET: usize = 0x200;
pub const STYLE_MAX_WIDTH_OFFSET: usize = 0x208;
pub const STYLE_MARGIN_OFFSET: usize = 0x218;
pub const STYLE_FLEX_BASIS_OFFSET: usize = 0x238;
pub const STYLE_BORDER_COLOR_OFFSET: usize = 0x250;
pub const STYLE_OVERFLOW_OFFSET: usize = 0x270;
pub const STYLE_POSITION_OFFSET: usize = 0x275;
pub const STYLE_FLEX_WRAP_OFFSET: usize = 0x276;
pub const STYLE_DISPLAY_OFFSET: usize = 0x277;
pub const STYLE_FLEX_DIR_OFFSET: usize = 0x278;
pub const STYLE_ALIGN_ITEMS_OFFSET: usize = 0x279;
pub const STYLE_JUSTIFY_CONTENT_OFFSET: usize = 0x27C;
pub const STYLE_MOUSE_CURSOR_OFFSET: usize = 0x27D;
pub const CURSOR_STYLE_IBEAM: u8 = 1;
pub const CURSOR_STYLE_POINTING_HAND: u8 = 5;
pub const JUSTIFY_CONTENT_START: u8 = 0;
pub const JUSTIFY_CONTENT_END: u8 = 1;
pub const JUSTIFY_CONTENT_CENTER: u8 = 4;
pub const JUSTIFY_CONTENT_SPACE_BETWEEN: u8 = 6;
pub const ALIGN_ITEMS_START: u8 = 0;
pub const ALIGN_ITEMS_CENTER: u8 = 4;
pub const ALIGN_ITEMS_STRETCH: u8 = 6;

#[repr(C, align(8))]
struct AlignedDivBuf([u8; PHOENIX_DIV_SIZE]);

#[repr(C, align(8))]
struct AlignedStyleBuf([u8; STYLE_REFINEMENT_SIZE]);

unsafe fn div_interactivity_ptr(div_buf: &mut [u8; PHOENIX_DIV_SIZE]) -> Option<*mut u8> {
    let inter_ptr = unsafe { std::ptr::read_unaligned(div_buf.as_ptr().add(8) as *const *mut u8) };
    (inter_ptr as usize >= 0x10000).then_some(inter_ptr)
}

pub unsafe fn div_style_ptr(
    host: &dyn PhoenixHostOps,
    div_buf: &mut [u8; PHOENIX_DIV_SIZE],
) -> Option<*mut u8> {
    let inter_ptr = unsafe { div_interactivity_ptr(div_buf)? };
    let style_ptr =
        unsafe { *(inter_ptr.add(host.interactivity_style_ptr_offset()) as *const *mut u8) };
    if (style_ptr as usize) < 0x10000 {
        return None;
    }
    Some(style_ptr)
}

pub unsafe fn div_style_slice_mut<'a>(
    host: &dyn PhoenixHostOps,
    div_buf: &'a mut [u8; PHOENIX_DIV_SIZE],
) -> Option<&'a mut [u8]> {
    let style_ptr = unsafe { div_style_ptr(host, div_buf)? };
    let size = host
        .style_size()
        .clamp(STYLE_REFINEMENT_SIZE, MAX_STYLE_REFINEMENT_SIZE);
    Some(unsafe { std::slice::from_raw_parts_mut(style_ptr, size) })
}

pub fn patch_div_style_with(
    host: &dyn PhoenixHostOps,
    div_buf: &mut [u8; PHOENIX_DIV_SIZE],
    patcher: &StyleRefinementPatcher,
    tokens: &ManaThemeTokens,
    taffy: &TaffyPatch,
    visual: &VisualStylePatch,
    extra: Option<&StyleExtraPatch>,
) -> bool {
    let Some(style_slice) = (unsafe { div_style_slice_mut(host, div_buf) }) else {
        return false;
    };
    let result = if let Some(ex) = extra {
        patcher.patch_buffer_extended(style_slice, taffy, visual, ex, tokens, true)
    } else {
        patcher.patch_buffer(style_slice, taffy, visual, tokens, true)
    };
    result.map(|writes| writes > 0).unwrap_or(false)
}

pub unsafe fn style_set_bg_rgba(style_ptr: *mut u8, rgba: [u8; 4]) {
    let hsla = crate::seams::srgba_to_hsla(rgba);
    unsafe {
        *(style_ptr.add(STYLE_BACKGROUND_OFFSET) as *mut u32) = 0u32;
        *(style_ptr.add(STYLE_BACKGROUND_OFFSET + 4) as *mut u32) = 0u32;
        std::ptr::write_unaligned(
            style_ptr.add(STYLE_BACKGROUND_OFFSET + 8) as *mut [f32; 4],
            hsla,
        );
        std::ptr::write_bytes(style_ptr.add(STYLE_BACKGROUND_OFFSET + 24), 0, 48);
    }
}

pub unsafe fn style_set_border(style_ptr: *mut u8, width_px: f32, rgba: [u8; 4]) {
    let len_bits = (width_px.to_bits() as u64) << 32;
    let hsla = crate::seams::srgba_to_hsla(rgba);
    unsafe {
        for i in 0..4usize {
            *(style_ptr.add(STYLE_BORDER_WIDTHS_OFFSET + i * 8) as *mut u64) = len_bits;
        }
        *(style_ptr.add(STYLE_BORDER_COLOR_OFFSET) as *mut u32) = 1u32;
        std::ptr::write_unaligned(
            style_ptr.add(STYLE_BORDER_COLOR_OFFSET + 4) as *mut [f32; 4],
            hsla,
        );
    }
}

pub unsafe fn style_set_border_edges(style_ptr: *mut u8, edges_px: [f32; 4], rgba: [u8; 4]) {
    let hsla = crate::seams::srgba_to_hsla(rgba);
    unsafe {
        for (i, w) in edges_px.iter().enumerate() {
            if *w > 0.0 {
                let len_bits = (w.to_bits() as u64) << 32;
                *(style_ptr.add(STYLE_BORDER_WIDTHS_OFFSET + i * 8) as *mut u64) = len_bits;
            }
        }
        *(style_ptr.add(STYLE_BORDER_COLOR_OFFSET) as *mut u32) = 1u32;
        std::ptr::write_unaligned(
            style_ptr.add(STYLE_BORDER_COLOR_OFFSET + 4) as *mut [f32; 4],
            hsla,
        );
    }
}

pub unsafe fn style_set_radius(style_ptr: *mut u8, radius_px: f32) {
    let len_bits = (radius_px.to_bits() as u64) << 32;
    unsafe {
        for i in 0..4usize {
            *(style_ptr.add(STYLE_CORNER_RADII_OFFSET + i * 8) as *mut u64) = len_bits;
        }
    }
}

pub unsafe fn style_set_padding(style_ptr: *mut u8, top: f32, right: f32, bottom: f32, left: f32) {
    let vals = [top, right, bottom, left];
    unsafe {
        for (i, v) in vals.iter().enumerate() {
            *(style_ptr.add(STYLE_PADDING_OFFSET + i * 8) as *mut u64) = (v.to_bits() as u64) << 32;
        }
    }
}

pub unsafe fn style_set_margin(style_ptr: *mut u8, top: f32, right: f32, bottom: f32, left: f32) {
    let vals = [top, right, bottom, left];
    unsafe {
        for (i, v) in vals.iter().enumerate() {
            *(style_ptr.add(STYLE_MARGIN_OFFSET + i * 8) as *mut u64) = (v.to_bits() as u64) << 32;
        }
    }
}

pub unsafe fn style_set_gap(style_ptr: *mut u8, gap_x: f32, gap_y: f32) {
    unsafe {
        *(style_ptr.add(STYLE_GAP_OFFSET) as *mut u64) = (gap_x.to_bits() as u64) << 32;
        *(style_ptr.add(STYLE_GAP_OFFSET + 8) as *mut u64) = (gap_y.to_bits() as u64) << 32;
    }
}

pub unsafe fn style_set_size_px(style_ptr: *mut u8, w: Option<f32>, h: Option<f32>) {
    unsafe {
        if let Some(wv) = w {
            *(style_ptr.add(STYLE_WIDTH_OFFSET) as *mut u64) = (wv.to_bits() as u64) << 32;
        }
        if let Some(hv) = h {
            *(style_ptr.add(STYLE_HEIGHT_OFFSET) as *mut u64) = (hv.to_bits() as u64) << 32;
        }
    }
}

pub unsafe fn style_set_w_full(style_ptr: *mut u8) {
    unsafe {
        *(style_ptr.add(STYLE_WIDTH_OFFSET) as *mut u64) = 0x3F80_0000_0000_0002u64;
    }
}

pub unsafe fn style_set_min_size_px(style_ptr: *mut u8, min_w: Option<f32>, min_h: Option<f32>) {
    unsafe {
        if let Some(w) = min_w {
            *(style_ptr.add(STYLE_MIN_WIDTH_OFFSET) as *mut u64) = (w.to_bits() as u64) << 32;
        }
        if let Some(h) = min_h {
            *(style_ptr.add(STYLE_MIN_HEIGHT_OFFSET) as *mut u64) = (h.to_bits() as u64) << 32;
        }
    }
}

pub unsafe fn style_clear_max_width(style_ptr: *mut u8) {
    unsafe {
        *(style_ptr.add(STYLE_MAX_WIDTH_OFFSET) as *mut u64) = 0x0000_0000_FFFF_FFFEu64;
    }
}

pub unsafe fn style_set_max_size_px(style_ptr: *mut u8, max_w: Option<f32>, max_h: Option<f32>) {
    unsafe {
        if let Some(w) = max_w {
            *(style_ptr.add(STYLE_MAX_WIDTH_OFFSET) as *mut u64) = (w.to_bits() as u64) << 32;
        }
        if let Some(h) = max_h {
            *(style_ptr.add(STYLE_MAX_WIDTH_OFFSET + 8) as *mut u64) = (h.to_bits() as u64) << 32;
        }
    }
}

pub unsafe fn style_set_overflow_hidden(style_ptr: *mut u8, hide_x: bool, hide_y: bool) {
    unsafe {
        if hide_x {
            *style_ptr.add(STYLE_OVERFLOW_OFFSET) = 2u8;
        }
        if hide_y {
            *style_ptr.add(STYLE_OVERFLOW_OFFSET + 1) = 2u8;
        }
    }
}

pub unsafe fn style_set_flex(
    style_ptr: *mut u8,
    dir: u8,
    align_items: Option<u8>,
    justify_content: Option<u8>,
) {
    unsafe {
        *style_ptr.add(STYLE_DISPLAY_OFFSET) = 1u8;
        *style_ptr.add(STYLE_FLEX_DIR_OFFSET) = dir;
        if let Some(ai) = align_items {
            *style_ptr.add(STYLE_ALIGN_ITEMS_OFFSET) = ai;
        }
        if let Some(jc) = justify_content {
            *style_ptr.add(STYLE_JUSTIFY_CONTENT_OFFSET) = jc;
        }
    }
}

pub unsafe fn style_set_flex_grow_shrink_basis(
    style_ptr: *mut u8,
    grow: Option<f32>,
    shrink: Option<f32>,
    basis_px: Option<f32>,
) {
    unsafe {
        if let Some(g) = grow {
            *(style_ptr.add(STYLE_FLEX_GROW_OFFSET) as *mut u32) = 1u32;
            *(style_ptr.add(STYLE_FLEX_GROW_OFFSET + 4) as *mut u32) = g.to_bits();
        }
        if let Some(s) = shrink {
            *(style_ptr.add(STYLE_FLEX_SHRINK_OFFSET) as *mut u32) = 1u32;
            *(style_ptr.add(STYLE_FLEX_SHRINK_OFFSET + 4) as *mut u32) = s.to_bits();
        }
        if let Some(b) = basis_px {
            *(style_ptr.add(STYLE_FLEX_BASIS_OFFSET) as *mut u64) = (b.to_bits() as u64) << 32;
        }
    }
}

pub unsafe fn style_set_flex_wrap(style_ptr: *mut u8, wrap: bool) {
    unsafe {
        *style_ptr.add(STYLE_FLEX_WRAP_OFFSET) = if wrap { 1u8 } else { 0u8 };
    }
}

pub unsafe fn style_set_text(
    style_ptr: *mut u8,
    size_px: f32,
    weight: f32,
    rgba: [u8; 4],
    line_height_px: Option<f32>,
) {
    let hsla = crate::seams::srgba_to_hsla(rgba);
    unsafe {
        *(style_ptr.add(STYLE_FONT_SIZE_OFFSET) as *mut u64) = (size_px.to_bits() as u64) << 32;
        *(style_ptr.add(STYLE_FONT_WEIGHT_OFFSET) as *mut u32) = 1u32;
        *(style_ptr.add(STYLE_FONT_WEIGHT_OFFSET + 4) as *mut u32) = weight.to_bits();
        *(style_ptr.add(STYLE_TEXT_COLOR_OFFSET) as *mut u32) = 1u32;
        std::ptr::write_unaligned(
            style_ptr.add(STYLE_TEXT_COLOR_OFFSET + 4) as *mut [f32; 4],
            hsla,
        );
        if let Some(lh) = line_height_px {
            *(style_ptr.add(STYLE_LINE_HEIGHT_OFFSET) as *mut u64) = (lh.to_bits() as u64) << 32;
        }
    }
}

pub unsafe fn style_set_cursor_pointer(style_ptr: *mut u8) {
    unsafe {
        *style_ptr.add(STYLE_MOUSE_CURSOR_OFFSET) = CURSOR_STYLE_POINTING_HAND;
    }
}

pub unsafe fn style_set_absolute_inset(
    style_ptr: *mut u8,
    top: Option<f32>,
    right: Option<f32>,
    bottom: Option<f32>,
    left: Option<f32>,
) {
    unsafe {
        *style_ptr.add(STYLE_POSITION_OFFSET) = 1u8;
        let edges = [top, right, bottom, left];
        for (i, val) in edges.iter().enumerate() {
            if let Some(v) = val {
                *(style_ptr.add(STYLE_INSET_OFFSET + i * 8) as *mut u64) =
                    (v.to_bits() as u64) << 32;
            }
        }
    }
}

pub unsafe fn style_set_relative(style_ptr: *mut u8) {
    unsafe {
        *style_ptr.add(STYLE_POSITION_OFFSET) = 0u8;
    }
}

pub fn build_styled_text_div(
    host: &dyn PhoenixHostOps,
    text: &str,
    size_px: f32,
    weight: f32,
    rgba: [u8; 4],
    line_height_px: Option<f32>,
) -> Option<PhoenixAnyElement> {
    let mut div_buf = [0u8; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut div_buf);
    if let Some(style_ptr) = unsafe { div_style_ptr(host, &mut div_buf) } {
        unsafe {
            style_set_text(style_ptr, size_px, weight, rgba, line_height_px);
            style_set_min_size_px(style_ptr, Some(0.0), None);
        }
    }
    if let Some(text_elem) = host.gpui_shared_string_into_any(text) {
        if push_child_into_phoenix_div(host, &mut div_buf, text_elem).is_err() {
            host.release_any_element(text_elem);
        }
    } else {
        host.gpui_div_set_text(&mut div_buf, text);
    }
    let any = host.gpui_div_into_any(&mut div_buf);
    if any.is_valid() { Some(any) } else { None }
}

pub fn build_wrapped_text_div(
    host: &dyn PhoenixHostOps,
    text: &str,
    size_px: f32,
    weight: f32,
    rgba: [u8; 4],
    line_height_px: Option<f32>,
) -> Option<PhoenixAnyElement> {
    let mut div_buf = [0u8; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut div_buf);
    if let Some(style_ptr) = unsafe { div_style_ptr(host, &mut div_buf) } {
        unsafe {
            style_set_text(style_ptr, size_px, weight, rgba, line_height_px);
            style_set_w_full(style_ptr);
            style_set_min_size_px(style_ptr, Some(0.0), None);
            style_set_flex_grow_shrink_basis(style_ptr, None, Some(1.0), None);
        }
    }
    if let Some(text_elem) = host.gpui_shared_string_into_any(text) {
        if push_child_into_phoenix_div(host, &mut div_buf, text_elem).is_err() {
            host.release_any_element(text_elem);
        }
    } else {
        host.gpui_div_set_text(&mut div_buf, text);
    }
    let any = host.gpui_div_into_any(&mut div_buf);
    if any.is_valid() { Some(any) } else { None }
}

pub type FnGpuiDivNew = unsafe extern "C" fn(*mut u8) -> *mut u8;
pub type FnGpuiDivIntoAny = unsafe extern "C" fn(*mut u8, *mut u8) -> *mut u8;
pub type FnGpuiStyleDefault = unsafe extern "C" fn(*mut u8) -> *mut u8;
pub type FnGpuiSvgNew = unsafe extern "C" fn(*mut u8) -> *mut u8;
pub type FnGpuiSvgIntoAny = unsafe extern "C" fn(*mut PhoenixAnyElement, *mut u8) -> *mut PhoenixAnyElement;
pub type FnGpuiImageNew =
    unsafe extern "C" fn(image: *mut u8, source: *mut PhoenixImageSource) -> *mut u8;
pub type FnGpuiImageIntoAny =
    unsafe extern "C" fn(*mut PhoenixAnyElement, *mut u8) -> *mut PhoenixAnyElement;

pub type FnManaScaleFade =
    unsafe extern "C" fn(*mut PhoenixAnyElement, *const ManaScaleFade) -> *mut PhoenixAnyElement;

/// How small Discord's dialogs start.
const DIALOG_START_SCALE: f32 = 0.9;

#[repr(C)]
pub struct ManaScaleFade {
    child: PhoenixAnyElement,
    origin: [u64; 2],
    from_opacity: f32,
    to_opacity: f32,
    /// No name.
    name: [u64; 3],
    id: [u8; 40],
    progress: f32,
    from_scale: f32,
    _rest: [u32; 3],
    is_reduced: u8,
    takes_input: [u8; 2],
    _last: u8,
}

const _: () = assert!(std::mem::size_of::<ManaScaleFade>() == 0x90);
const _: () = assert!(std::mem::offset_of!(ManaScaleFade, id) == 0x50);
const _: () = assert!(std::mem::offset_of!(ManaScaleFade, progress) == 0x78);
const _: () = assert!(std::mem::offset_of!(ManaScaleFade, is_reduced) == 0x8C);

#[repr(C)]
pub struct PhoenixImageSource {
    kind: u64,
    path: PhoenixSharedString24,
}

impl PhoenixImageSource {
    fn embedded(path: &str) -> Self {
        Self {
            kind: 2,
            path: make_counted_shared_string_24(path),
        }
    }
}
pub type FnManaIconIntoAny = unsafe extern "C" fn(
    *mut PhoenixAnyElement,
    *const u8,
    usize,
    u16,
    f32,
    u8,
    *mut c_void,
) -> *mut PhoenixAnyElement;
pub const PHOENIX_SHARED_STRING_INTO_ANY_RVA: u32 = 0x0CE9_DFE0;

pub type FnTrackingAlloc = unsafe extern "C" fn(usize, usize) -> *mut u8;
pub type FnTrackingDealloc = unsafe extern "C" fn(*mut u8, usize, usize);
pub type FnLeylineMenuCopy = unsafe extern "C" fn(*mut u8, *const u8) -> *mut u8;
pub type FnDivSetIdStr = unsafe extern "C" fn(*mut u8, *mut u8, *const u8, usize) -> *mut u8;
pub type FnDivSetText =
    unsafe extern "C" fn(*mut u8, *mut u8, *const PhoenixSharedString24) -> *mut u8;
pub type FnSharedStringIntoAny =
    unsafe extern "C" fn(*mut PhoenixAnyElement, *const PhoenixSharedString24) -> *mut PhoenixAnyElement;
pub type FnManaText = unsafe extern "C" fn(
    *mut PhoenixAnyElement,
    *const c_void,
    *const c_void,
    *const PhoenixSharedString24,
) -> *mut PhoenixAnyElement;
pub type FnManaSwitch = unsafe extern "C" fn(
    *mut PhoenixAnyElement,
    *const ManaSwitchDesc48,
    *mut c_void,
    *mut c_void,
) -> *mut PhoenixAnyElement;
pub type FnManaCheckbox = unsafe extern "C" fn(
    *mut PhoenixAnyElement,
    *const ManaCheckboxDesc48,
    *mut c_void,
    *mut c_void,
) -> *mut PhoenixAnyElement;
pub type FnManaRadio = unsafe extern "C" fn(
    *mut PhoenixAnyElement,
    *const ManaRadioDesc88,
    *mut c_void,
    *mut c_void,
) -> *mut PhoenixAnyElement;
pub type FnAnyElementDrop = unsafe extern "C" fn(*mut PhoenixAnyElement, usize);
pub type FnDivSetLabel =
    unsafe extern "C" fn(*mut u8, *mut u8, *const PhoenixSharedString24) -> *mut u8;
pub type FnDivSetTooltip = unsafe extern "C" fn(
    *mut u8,
    *mut u8,
    *const PhoenixSharedString24,
    *const TooltipOptions264,
) -> *mut u8;

const TOOLTIP_DEFAULTS: [(usize, u8); 5] =
    [(0x38, 2), (0x40, 0xFF), (0x58, 0xFF), (0x81, 1), (0xA8, 2)];

#[repr(C, align(8))]
pub struct TooltipOptions264([u8; 264]);

impl Default for TooltipOptions264 {
    fn default() -> Self {
        let mut options = [0; 264];
        for (off, value) in TOOLTIP_DEFAULTS {
            options[off] = value;
        }
        Self(options)
    }
}

#[repr(C, align(8))]
#[derive(Debug, Clone, Copy)]
pub struct ManaSwitchDesc48 {
    pub element_id: [u8; 40],
    pub variant: u8,
    pub checked: u8,
    pub disabled: u8,
    pub skip_animation: u8,
    pub pad: [u8; 4],
}

const _: () = assert!(std::mem::size_of::<ManaSwitchDesc48>() == 0x30);

#[repr(C, align(8))]
#[derive(Debug, Clone, Copy)]
pub struct ManaCheckboxDesc48 {
    pub element_id: [u8; 40],
    pub checked: u8,
    pub disabled: u8,
    pub has_border: u8,
    pub pad: [u8; 5],
}

const _: () = assert!(std::mem::size_of::<ManaCheckboxDesc48>() == 0x30);

#[repr(C, align(8))]
#[derive(Debug, Clone, Copy)]
pub struct ManaRadioDesc88 {
    pub custom_colors_flag: u8,
    pub custom_colors: [u8; 31],
    pub element_id: [u8; 40],
    pub size_px: f32,
    pub inner_size_px: f32,
    pub reserve_u32: u32,
    pub checked: u8,
    pub disabled: u8,
    pub pad: [u8; 2],
}

const _: () = assert!(std::mem::size_of::<ManaRadioDesc88>() == 0x58);

#[derive(Debug, Clone, Copy, Default)]
pub struct TierAComponentFns {
    pub div_set_label: Option<FnDivSetLabel>,
    pub div_set_tooltip: Option<FnDivSetTooltip>,
    pub div_hitbox_off: Option<usize>,
    pub any_element_drop: Option<FnAnyElementDrop>,
    pub mana_switch: Option<FnManaSwitch>,
    pub mana_checkbox: Option<FnManaCheckbox>,
    pub mana_radio: Option<FnManaRadio>,
    pub caps: SunriseCaps,
    pub style_size: usize,
    pub switch_desc_size: usize,
    pub checkbox_desc_size: usize,
    pub radio_desc_size: usize,
    pub progress_bar_present: bool,
    pub spinner_present: bool,
    pub tooltip_present: bool,
    pub mana_icon_present: bool,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct NativeComponentFns {
    pub div_set_id_str: Option<FnDivSetIdStr>,
    pub div_set_text: Option<FnDivSetText>,
    pub shared_string_into_any: Option<FnSharedStringIntoAny>,
    pub mana_text: Option<FnManaText>,
    pub mana_switch: Option<FnManaSwitch>,
    pub mana_icon_into_any: Option<FnManaIconIntoAny>,
    pub gpui_svg_new: Option<FnGpuiSvgNew>,
    pub gpui_svg_into_any: Option<FnGpuiSvgIntoAny>,
    pub gpui_image_new: Option<FnGpuiImageNew>,
    pub gpui_image_into_any: Option<FnGpuiImageIntoAny>,
    pub mana_scale_fade: Option<FnManaScaleFade>,
}

thread_local! {
    static IN_DEFERRED_DRAW: Cell<bool> = const { Cell::new(false) };
}

pub fn is_in_deferred_draw() -> bool {
    IN_DEFERRED_DRAW.with(Cell::get)
}

pub struct DeferredDrawGuard {
    previous: bool,
}

impl DeferredDrawGuard {
    pub fn try_enter() -> Option<Self> {
        IN_DEFERRED_DRAW.with(|flag| {
            if flag.get() {
                None
            } else {
                flag.set(true);
                Some(Self { previous: false })
            }
        })
    }
}

impl Drop for DeferredDrawGuard {
    fn drop(&mut self) {
        IN_DEFERRED_DRAW.with(|flag| flag.set(self.previous));
    }
}

#[repr(C, align(8))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PhoenixAnyElement {
    pub arena_token: usize,
    pub element_ptr: usize,
    pub vtable_ptr: usize,
    pub reserved: usize,
}

const _: () = assert!(std::mem::size_of::<PhoenixAnyElement>() == PHOENIX_ANY_ELEMENT_SIZE);

impl PhoenixAnyElement {
    pub const fn empty() -> Self {
        Self {
            arena_token: 0,
            element_ptr: 0,
            vtable_ptr: 0,
            reserved: 0,
        }
    }

    pub fn is_valid(&self) -> bool {
        self.arena_token != 0 && self.element_ptr != 0 && self.vtable_ptr != 0
    }
}

/// `Option<Vec<_>>::None` as Phoenix's compiler lays it out, in the capacity word.
const RUST_VEC_NONE_NICHE: u64 = 0x8000_0000_0000_0000;

/// One entry of GPUI's `box_shadow` list.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PhoenixBoxShadow {
    pub color: [f32; 4],
    pub offset: [f32; 2],
    pub blur_radius: f32,
    pub spread_radius: f32,
    pub inset: u32,
}

const _: () = assert!(std::mem::size_of::<PhoenixBoxShadow>() == 36);

pub trait PhoenixHostOps: Send + Sync {
    fn tracking_alloc(&self, size: usize, align: usize) -> *mut u8;
    fn tracking_dealloc(&self, ptr: *mut u8, size: usize, align: usize);
    fn read_live_bytes(&self) -> i64;
    fn gpui_div_new(&self, out_div: &mut [u8; PHOENIX_DIV_SIZE]);
    fn gpui_div_into_any(
        &self,
        div_buf: &mut [u8; PHOENIX_DIV_SIZE],
    ) -> PhoenixAnyElement;
    fn gpui_style_default(&self, out_style: &mut [u8; STYLE_REFINEMENT_SIZE]);
    fn gpui_div_set_id_str(&self, div_buf: &mut [u8; PHOENIX_DIV_SIZE], id: &str) {
        let _ = (div_buf, id);
    }
    fn gpui_div_set_text(&self, div_buf: &mut [u8; PHOENIX_DIV_SIZE], text: &str) {
        let _ = (div_buf, text);
    }
    fn gpui_shared_string_into_any(&self, text: &str) -> Option<PhoenixAnyElement> {
        let _ = text;
        None
    }

    fn mana_icon_into_any(
        &self,
        id: &str,
        icon_id: u16,
        size_px: f32,
        active: bool,
        app: *mut c_void,
    ) -> Option<PhoenixAnyElement> {
        let _ = (id, icon_id, size_px, active, app);
        None
    }
    fn gpui_svg_into_any(
        &self,
        asset_path: &str,
        size: LengthValue,
        hsla: [f32; 4],
    ) -> Option<PhoenixAnyElement> {
        let _ = (asset_path, size, hsla);
        None
    }
    fn gpui_picture_into_any(
        &self,
        path: &str,
        size_px: f32,
        radius_px: f32,
    ) -> Option<PhoenixAnyElement> {
        let _ = (path, size_px, radius_px);
        None
    }
    /// None leaves `child` with the caller.
    fn mana_scale_fade_into_any(
        &self,
        child: PhoenixAnyElement,
        progress: f32,
    ) -> Option<PhoenixAnyElement> {
        let _ = (child, progress);
        None
    }
    /// Sets the shadows of a new div that has none yet.
    fn gpui_div_set_box_shadow(
        &self,
        _div_buf: &mut [u8; PHOENIX_DIV_SIZE],
        _style_offset: usize,
        _shadows: &[PhoenixBoxShadow],
    ) {
    }

    fn gpui_div_set_tooltip(&self, div_buf: &mut [u8; PHOENIX_DIV_SIZE], text: &str) {
        let _ = (div_buf, text);
    }
    fn gpui_div_block_mouse(&self, div_buf: &mut [u8; PHOENIX_DIV_SIZE], blocks_scroll: bool) {
        let _ = (div_buf, blocks_scroll);
    }
    fn mana_switch_into_any(
        &self,
        id: &str,
        checked: bool,
        disabled: bool,
        variant: u8,
        skip_animation: bool,
        window: *mut c_void,
        app: *mut c_void,
    ) -> Option<PhoenixAnyElement> {
        let _ = (id, checked, disabled, variant, skip_animation, window, app);
        None
    }
    fn mana_checkbox_into_any(
        &self,
        id: &str,
        checked: bool,
        disabled: bool,
        has_border: bool,
        window: *mut c_void,
        app: *mut c_void,
    ) -> Option<PhoenixAnyElement> {
        let _ = (id, checked, disabled, has_border, window, app);
        None
    }
    fn mana_radio_into_any(
        &self,
        id: Option<&str>,
        checked: bool,
        disabled: bool,
        size_px: f32,
        inner_size_px: f32,
        window: *mut c_void,
        app: *mut c_void,
    ) -> Option<PhoenixAnyElement> {
        let _ = (id, checked, disabled, size_px, inner_size_px, window, app);
        None
    }
    fn style_size(&self) -> usize {
        STYLE_REFINEMENT_SIZE
    }
    fn tier_a_caps(&self) -> SunriseCaps {
        SunriseCaps::empty()
    }
    fn div_children_offset(&self) -> usize;
    fn interactivity_style_ptr_offset(&self) -> usize;
    fn release_any_element(&self, elem: PhoenixAnyElement);
}

pub struct LivePhoenixHostOps {
    div_new: FnGpuiDivNew,
    div_into_any: FnGpuiDivIntoAny,
    style_default: FnGpuiStyleDefault,
    alloc_fn: FnTrackingAlloc,
    dealloc_fn: FnTrackingDealloc,
    live_bytes_ptr: *const AtomicI64,
    div_children_offset: usize,
    interactivity_style_ptr_offset: usize,
    native_components: NativeComponentFns,
    tier_a: TierAComponentFns,
}

unsafe impl Send for LivePhoenixHostOps {}
unsafe impl Sync for LivePhoenixHostOps {}

fn resolve_tier_a_fn<F: Copy>(module_base: usize, locators: &LocatorTable, key: &str) -> Option<F> {
    let rva = locators.rva(key)?;
    if rva == 0 {
        return None;
    }
    let ptr = module_base.wrapping_add(rva as usize) as *const ();
    Some(unsafe { std::mem::transmute_copy::<*const (), F>(&ptr) })
}

impl LivePhoenixHostOps {
    pub fn resolve(module_base: usize, locators: &LocatorTable) -> Result<Self, GpuiError> {
        if module_base == 0 {
            return Err(GpuiError::MissingLocator("null module base".to_owned()));
        }
        let style_ptr_off = if locators.style_map.interactivity_style_ptr_offset > 0 {
            locators.style_map.interactivity_style_ptr_offset
        } else {
            INTERACTIVITY_STYLE_PTR_OFFSET
        };
        let div_size = locators.offset(OFF_DIV_SIZE).unwrap_or(PHOENIX_DIV_SIZE);
        let inter_size = locators
            .offset(OFF_INTERACTIVITY_SIZE)
            .unwrap_or(PHOENIX_INTERACTIVITY_SIZE);
        if div_size != PHOENIX_DIV_SIZE
            || inter_size < style_ptr_off + 8
            || inter_size > 8192
        {
            return Err(GpuiError::MissingLocator(format!(
                "unexpected Div({div_size})/Interactivity({inter_size}) sizes"
            )));
        }
        let style_size = locators
            .offset(OFF_STYLE_SIZE)
            .unwrap_or(STYLE_REFINEMENT_SIZE);
        if style_size != STYLE_REFINEMENT_SIZE {
            return Err(GpuiError::MissingLocator(format!(
                "unexpected StyleRefinement size {style_size}"
            )));
        }
        let div_children_offset = locators
            .offset(OFF_DIV_CHILDREN)
            .ok_or_else(|| GpuiError::MissingLocator(OFF_DIV_CHILDREN.to_owned()))?;
        if !VALID_DIV_CHILDREN_OFFSETS.contains(&div_children_offset) {
            return Err(GpuiError::MissingLocator(format!(
                "div_children offset {div_children_offset} failed invariant check"
            )));
        }

        let rva_div_new = locators
            .rva(RVA_GPUI_DIV_NEW)
            .ok_or_else(|| GpuiError::MissingLocator(RVA_GPUI_DIV_NEW.to_owned()))?;
        let rva_into_any = locators
            .rva(RVA_GPUI_DIV_INTO_ANY)
            .ok_or_else(|| GpuiError::MissingLocator(RVA_GPUI_DIV_INTO_ANY.to_owned()))?;
        let rva_style_def = locators
            .rva(RVA_GPUI_STYLE_DEFAULT)
            .ok_or_else(|| GpuiError::MissingLocator(RVA_GPUI_STYLE_DEFAULT.to_owned()))?;
        let rva_alloc = locators
            .rva(RVA_TRACKING_ALLOC)
            .ok_or_else(|| GpuiError::MissingLocator(RVA_TRACKING_ALLOC.to_owned()))?;
        let rva_dealloc = locators
            .rva(RVA_TRACKING_DEALLOC)
            .ok_or_else(|| GpuiError::MissingLocator(RVA_TRACKING_DEALLOC.to_owned()))?;
        let live_global = locators
            .global(GLOBAL_TRACKING_LIVE_BYTES)
            .unwrap_or(0);

        let tier_a = TierAComponentFns {
            div_set_label: resolve_tier_a_fn(module_base, locators, RVA_DIV_SET_LABEL),
            div_set_tooltip: resolve_tier_a_fn(module_base, locators, RVA_DIV_SET_TOOLTIP),
            div_hitbox_off: locators.offset(OFF_INTERACTIVITY_HITBOX),
            any_element_drop: resolve_tier_a_fn(module_base, locators, RVA_ANY_ELEMENT_DROP),
            mana_switch: resolve_tier_a_fn(module_base, locators, RVA_MANA_SWITCH),
            mana_checkbox: resolve_tier_a_fn(module_base, locators, RVA_MANA_CHECKBOX),
            mana_radio: resolve_tier_a_fn(module_base, locators, RVA_MANA_RADIO),
            caps: locators.caps(),
            style_size,
            switch_desc_size: locators.offset(OFF_MANA_SWITCH_DESC_SIZE).unwrap_or(0x30),
            checkbox_desc_size: locators.offset(OFF_MANA_CHECKBOX_DESC_SIZE).unwrap_or(0x30),
            radio_desc_size: locators.offset(OFF_MANA_RADIO_DESC_SIZE).unwrap_or(0x58),
            progress_bar_present: locators.rva(RVA_LEY_PROGRESS_BAR).is_some(),
            spinner_present: locators.rva(RVA_LEY_SPINNER).is_some(),
            tooltip_present: locators.rva(RVA_LEY_TOOLTIP).is_some(),
            mana_icon_present: locators.rva(RVA_MANA_ICON).is_some(),
        };

        unsafe {
            Ok(Self {
                div_new: std::mem::transmute((module_base + rva_div_new as usize) as *const ()),
                div_into_any: std::mem::transmute(
                    (module_base + rva_into_any as usize) as *const (),
                ),
                style_default: std::mem::transmute(
                    (module_base + rva_style_def as usize) as *const (),
                ),
                alloc_fn: std::mem::transmute((module_base + rva_alloc as usize) as *const ()),
                dealloc_fn: std::mem::transmute((module_base + rva_dealloc as usize) as *const ()),
                live_bytes_ptr: if live_global != 0 {
                    (module_base + live_global as usize) as *const AtomicI64
                } else {
                    std::ptr::null()
                },
                div_children_offset,
                interactivity_style_ptr_offset: style_ptr_off,
                native_components: NativeComponentFns::default(),
                tier_a,
            })
        }
    }

    pub fn with_native_components(mut self, fns: NativeComponentFns) -> Self {
        self.native_components = fns;
        if self.tier_a.mana_switch.is_none() && fns.mana_switch.is_some() {
            self.tier_a.mana_switch = fns.mana_switch;
        }
        self
    }

    pub fn with_tier_a_components(mut self, fns: TierAComponentFns) -> Self {
        self.tier_a = fns;
        self
    }

    pub fn with_fn_wrapper<E>(
        mut self,
        wrap: impl Fn(usize) -> Result<usize, E>,
    ) -> Result<Self, E> {
        unsafe {
            self.div_new = std::mem::transmute::<usize, FnGpuiDivNew>(wrap(self.div_new as usize)?);
            self.div_into_any =
                std::mem::transmute::<usize, FnGpuiDivIntoAny>(wrap(self.div_into_any as usize)?);
            self.style_default = std::mem::transmute::<usize, FnGpuiStyleDefault>(wrap(
                self.style_default as usize,
            )?);
            self.alloc_fn =
                std::mem::transmute::<usize, FnTrackingAlloc>(wrap(self.alloc_fn as usize)?);
            self.dealloc_fn =
                std::mem::transmute::<usize, FnTrackingDealloc>(wrap(self.dealloc_fn as usize)?);
            self.native_components.div_set_id_str = self
                .native_components
                .div_set_id_str
                .and_then(|f| wrap(f as usize).ok())
                .map(|va| std::mem::transmute::<usize, FnDivSetIdStr>(va));
            self.native_components.div_set_text = self
                .native_components
                .div_set_text
                .and_then(|f| wrap(f as usize).ok())
                .map(|va| std::mem::transmute::<usize, FnDivSetText>(va));
            self.native_components.shared_string_into_any = self
                .native_components
                .shared_string_into_any
                .and_then(|f| wrap(f as usize).ok())
                .map(|va| std::mem::transmute::<usize, FnSharedStringIntoAny>(va));
            self.native_components.mana_text = self
                .native_components
                .mana_text
                .and_then(|f| wrap(f as usize).ok())
                .map(|va| std::mem::transmute::<usize, FnManaText>(va));
            self.native_components.mana_switch = self
                .native_components
                .mana_switch
                .and_then(|f| wrap(f as usize).ok())
                .map(|va| std::mem::transmute::<usize, FnManaSwitch>(va));
            self.native_components.mana_icon_into_any = self
                .native_components
                .mana_icon_into_any
                .and_then(|f| wrap(f as usize).ok())
                .map(|va| std::mem::transmute::<usize, FnManaIconIntoAny>(va));
            self.native_components.gpui_svg_new = self
                .native_components
                .gpui_svg_new
                .and_then(|f| wrap(f as usize).ok())
                .map(|va| std::mem::transmute::<usize, FnGpuiSvgNew>(va));
            self.native_components.gpui_svg_into_any = self
                .native_components
                .gpui_svg_into_any
                .and_then(|f| wrap(f as usize).ok())
                .map(|va| std::mem::transmute::<usize, FnGpuiSvgIntoAny>(va));
            self.native_components.gpui_image_new = self
                .native_components
                .gpui_image_new
                .and_then(|f| wrap(f as usize).ok())
                .map(|va| std::mem::transmute::<usize, FnGpuiImageNew>(va));
            self.native_components.gpui_image_into_any = self
                .native_components
                .gpui_image_into_any
                .and_then(|f| wrap(f as usize).ok())
                .map(|va| std::mem::transmute::<usize, FnGpuiImageIntoAny>(va));
            self.native_components.mana_scale_fade = self
                .native_components
                .mana_scale_fade
                .and_then(|f| wrap(f as usize).ok())
                .map(|va| std::mem::transmute::<usize, FnManaScaleFade>(va));
            self.tier_a.div_set_label = self
                .tier_a
                .div_set_label
                .and_then(|f| wrap(f as usize).ok())
                .map(|va| std::mem::transmute::<usize, FnDivSetLabel>(va));
            self.tier_a.div_set_tooltip = self
                .tier_a
                .div_set_tooltip
                .and_then(|f| wrap(f as usize).ok())
                .map(|va| std::mem::transmute::<usize, FnDivSetTooltip>(va));
            self.tier_a.any_element_drop = self
                .tier_a
                .any_element_drop
                .and_then(|f| wrap(f as usize).ok())
                .map(|va| std::mem::transmute::<usize, FnAnyElementDrop>(va));
            self.tier_a.mana_switch = self
                .tier_a
                .mana_switch
                .and_then(|f| wrap(f as usize).ok())
                .map(|va| std::mem::transmute::<usize, FnManaSwitch>(va));
            self.tier_a.mana_checkbox = self
                .tier_a
                .mana_checkbox
                .and_then(|f| wrap(f as usize).ok())
                .map(|va| std::mem::transmute::<usize, FnManaCheckbox>(va));
            self.tier_a.mana_radio = self
                .tier_a
                .mana_radio
                .and_then(|f| wrap(f as usize).ok())
                .map(|va| std::mem::transmute::<usize, FnManaRadio>(va));
        }
        Ok(self)
    }
}

impl PhoenixHostOps for LivePhoenixHostOps {
    fn tracking_alloc(&self, size: usize, align: usize) -> *mut u8 {
        unsafe { (self.alloc_fn)(size, align) }
    }

    fn tracking_dealloc(&self, ptr: *mut u8, size: usize, align: usize) {
        if !ptr.is_null() {
            unsafe { (self.dealloc_fn)(ptr, size, align) };
        }
    }

    fn read_live_bytes(&self) -> i64 {
        if self.live_bytes_ptr.is_null() {
            return 0;
        }
        unsafe { (*self.live_bytes_ptr).load(Ordering::Acquire) }
    }

    fn gpui_div_new(&self, out_div: &mut [u8; PHOENIX_DIV_SIZE]) {
        let mut aligned = AlignedDivBuf([0u8; PHOENIX_DIV_SIZE]);
        unsafe {
            (self.div_new)(aligned.0.as_mut_ptr());
        }
        *out_div = aligned.0;
    }

    fn gpui_div_into_any(&self, div_buf: &mut [u8; PHOENIX_DIV_SIZE]) -> PhoenixAnyElement {
        let mut aligned = AlignedDivBuf(*div_buf);
        let mut out = PhoenixAnyElement::empty();
        unsafe {
            (self.div_into_any)(
                &mut out as *mut PhoenixAnyElement as *mut u8,
                aligned.0.as_mut_ptr(),
            );
        }
        *div_buf = aligned.0;
        out
    }

    fn gpui_style_default(&self, out_style: &mut [u8; STYLE_REFINEMENT_SIZE]) {
        let mut aligned = AlignedStyleBuf([0u8; STYLE_REFINEMENT_SIZE]);
        unsafe {
            (self.style_default)(aligned.0.as_mut_ptr());
        }
        *out_style = aligned.0;
    }

    fn gpui_div_set_id_str(&self, div_buf: &mut [u8; PHOENIX_DIV_SIZE], id: &str) {
        if let Some(set_id) = self.native_components.div_set_id_str {
            let static_id = intern_static_str(id);
            let mut in_div = AlignedDivBuf(*div_buf);
            let mut out_div = AlignedDivBuf([0u8; PHOENIX_DIV_SIZE]);
            unsafe {
                set_id(
                    out_div.0.as_mut_ptr(),
                    in_div.0.as_mut_ptr(),
                    static_id.as_ptr(),
                    static_id.len(),
                );
            }
            *div_buf = out_div.0;
        }
    }

    fn gpui_div_set_text(&self, div_buf: &mut [u8; PHOENIX_DIV_SIZE], text: &str) {
        if let Some(set_text) = self.native_components.div_set_text {
            let ss = make_counted_shared_string_24(text);
            let mut in_div = AlignedDivBuf(*div_buf);
            let mut out_div = AlignedDivBuf([0u8; PHOENIX_DIV_SIZE]);
            unsafe {
                set_text(out_div.0.as_mut_ptr(), in_div.0.as_mut_ptr(), &ss);
            }
            *div_buf = out_div.0;
        }
    }

    fn gpui_shared_string_into_any(&self, text: &str) -> Option<PhoenixAnyElement> {
        let into_any = self.native_components.shared_string_into_any?;
        let ss = make_counted_shared_string_24(text);
        let mut out = PhoenixAnyElement::empty();
        unsafe {
            into_any(&mut out, &ss);
        }
        if out.is_valid() {
            Some(out)
        } else {
            None
        }
    }

    fn mana_icon_into_any(
        &self,
        id: &str,
        icon_id: u16,
        size_px: f32,
        active: bool,
        app: *mut c_void,
    ) -> Option<PhoenixAnyElement> {
        let builder = self.native_components.mana_icon_into_any?;
        if (app as usize) < 0x10000 {
            return None;
        }
        let id_static = intern_static_str(id);
        let mut out = PhoenixAnyElement::empty();
        unsafe {
            builder(
                &mut out,
                id_static.as_ptr(),
                id_static.len(),
                icon_id,
                zoomed(size_px),
                if active { 1u8 } else { 0u8 },
                app,
            );
        }
        if out.is_valid() {
            Some(out)
        } else {
            None
        }
    }

    fn gpui_svg_into_any(
        &self,
        asset_path: &str,
        size: LengthValue,
        hsla: [f32; 4],
    ) -> Option<PhoenixAnyElement> {
        let (Some(svg_new), Some(svg_into_any)) = (
            self.native_components.gpui_svg_new,
            self.native_components.gpui_svg_into_any,
        ) else {
            return None;
        };
        #[repr(C, align(8))]
        struct AlignedSvgBuf([u8; PHOENIX_SVG_SIZE]);
        let mut buf = AlignedSvgBuf([0u8; PHOENIX_SVG_SIZE]);
        unsafe {
            svg_new(buf.0.as_mut_ptr());
            let path_ss = make_phoenix_shared_string_24(asset_path);
            std::ptr::copy_nonoverlapping(
                path_ss.0.as_ptr(),
                buf.0.as_mut_ptr().add(SVG_PATH_OFFSET),
                24,
            );
            let style_ptr = *(buf.0.as_ptr().add(SVG_STYLE_PTR_OFFSET) as *const *mut u8);
            if (style_ptr as usize) >= 0x10000 {
                let len_bits = encode_gpui_length(size);
                *(style_ptr.add(STYLE_WIDTH_OFFSET) as *mut u64) = len_bits;
                *(style_ptr.add(STYLE_HEIGHT_OFFSET) as *mut u64) = len_bits;
                style_set_margin(style_ptr, 0.0, 0.0, 0.0, 0.0);
                style_set_flex_grow_shrink_basis(style_ptr, None, Some(0.0), None);
                *(style_ptr.add(STYLE_TEXT_COLOR_OFFSET) as *mut u32) = 1u32;
                let color_dst = style_ptr.add(STYLE_TEXT_COLOR_OFFSET + 4) as *mut [f32; 4];
                std::ptr::write_unaligned(color_dst, hsla);
            }
            let mut out = PhoenixAnyElement::empty();
            svg_into_any(&mut out, buf.0.as_mut_ptr());
            if out.is_valid() {
                Some(out)
            } else {
                None
            }
        }
    }

    fn gpui_picture_into_any(
        &self,
        path: &str,
        size_px: f32,
        radius_px: f32,
    ) -> Option<PhoenixAnyElement> {
        let image_new = self.native_components.gpui_image_new?;
        let image_into_any = self.native_components.gpui_image_into_any?;
        #[repr(C, align(16))]
        struct ImageBuf([u8; PHOENIX_IMAGE_SIZE]);
        let mut image = ImageBuf([0; PHOENIX_IMAGE_SIZE]);
        let mut source = ManuallyDrop::new(PhoenixImageSource::embedded(path));
        let mut out = PhoenixAnyElement::empty();
        unsafe {
            image_new(image.0.as_mut_ptr(), &mut *source);
            let style: *mut u8 = *image.0.as_ptr().add(SVG_STYLE_PTR_OFFSET).cast();
            if (style as usize) >= 0x10000 {
                let size_px = zoomed(size_px);
                style_set_size_px(style, Some(size_px), Some(size_px));
                style_set_flex_grow_shrink_basis(style, None, Some(0.0), None);
                style_set_radius(style, zoomed(radius_px));
            }
            image_into_any(&mut out, image.0.as_mut_ptr());
        }
        out.is_valid().then_some(out)
    }

    fn mana_scale_fade_into_any(
        &self,
        child: PhoenixAnyElement,
        progress: f32,
    ) -> Option<PhoenixAnyElement> {
        let scale_fade = self.native_components.mana_scale_fade?;
        let props = ManaScaleFade {
            child,
            origin: [0; 2],
            from_opacity: 0.0,
            to_opacity: 1.0,
            name: [0xFF, 0, 0],
            id: make_element_id_name_40("sunrise-pop"),
            progress,
            from_scale: DIALOG_START_SCALE,
            _rest: [0; 3],
            is_reduced: 0,
            takes_input: [1; 2],
            _last: 0,
        };
        let mut out = PhoenixAnyElement::empty();
        unsafe { scale_fade(&mut out, &props) };
        out.is_valid().then_some(out)
    }

    fn gpui_div_set_box_shadow(
        &self,
        div_buf: &mut [u8; PHOENIX_DIV_SIZE],
        style_offset: usize,
        shadows: &[PhoenixBoxShadow],
    ) {
        if shadows.is_empty() || style_offset % 8 != 0 || style_offset + 24 > self.style_size() {
            return;
        }
        let Some(style) = (unsafe { div_style_slice_mut(self, div_buf) }) else {
            return;
        };
        let field = unsafe { style.as_mut_ptr().add(style_offset) as *mut u64 };
        if unsafe { *field } != RUST_VEC_NONE_NICHE {
            return;
        }
        let bytes = std::mem::size_of_val(shadows);
        let list = self.tracking_alloc(bytes, std::mem::align_of::<PhoenixBoxShadow>());
        if list.is_null() {
            return;
        }
        unsafe {
            std::ptr::copy_nonoverlapping(shadows.as_ptr() as *const u8, list, bytes);
            *field = shadows.len() as u64;
            *field.add(1) = list as u64;
            *field.add(2) = shadows.len() as u64;
        }
    }

    fn gpui_div_block_mouse(&self, div_buf: &mut [u8; PHOENIX_DIV_SIZE], blocks_scroll: bool) {
        let Some(hitbox_off) = self.tier_a.div_hitbox_off else {
            return;
        };
        let behavior = if blocks_scroll {
            BLOCK_MOUSE
        } else {
            BLOCK_MOUSE_EXCEPT_SCROLL
        };
        if let Some(interactivity) = unsafe { div_interactivity_ptr(div_buf) } {
            unsafe { *interactivity.add(hitbox_off) = behavior };
        }
    }

    fn gpui_div_set_tooltip(&self, div_buf: &mut [u8; PHOENIX_DIV_SIZE], text: &str) {
        if text.is_empty() {
            return;
        }
        if let Some(set_label) = self.tier_a.div_set_label {
            let ss = make_counted_shared_string_24(text);
            let mut in_div = AlignedDivBuf(*div_buf);
            let mut out_div = AlignedDivBuf([0u8; PHOENIX_DIV_SIZE]);
            unsafe {
                set_label(out_div.0.as_mut_ptr(), in_div.0.as_mut_ptr(), &ss);
            }
            *div_buf = out_div.0;
        }
        if let Some(set_tooltip) = self.tier_a.div_set_tooltip {
            let ss = make_counted_shared_string_24(text);
            let options = TooltipOptions264::default();
            let mut in_div = AlignedDivBuf(*div_buf);
            let mut out_div = AlignedDivBuf([0u8; PHOENIX_DIV_SIZE]);
            unsafe {
                set_tooltip(
                    out_div.0.as_mut_ptr(),
                    in_div.0.as_mut_ptr(),
                    &ss,
                    &options,
                );
            }
            *div_buf = out_div.0;
        }
    }

    fn mana_switch_into_any(
        &self,
        id: &str,
        checked: bool,
        disabled: bool,
        variant: u8,
        skip_animation: bool,
        window: *mut c_void,
        app: *mut c_void,
    ) -> Option<PhoenixAnyElement> {
        if !self.tier_a.caps.contains(SunriseCaps::MANA_SWITCH)
            || self.tier_a.switch_desc_size != std::mem::size_of::<ManaSwitchDesc48>()
        {
            return None;
        }
        let ctor = self.tier_a.mana_switch.or(self.native_components.mana_switch)?;
        if (window as usize) < 0x10000 || (app as usize) < 0x10000 {
            return None;
        }
        let desc = ManaSwitchDesc48 {
            element_id: make_element_id_name_40(id),
            variant,
            checked: if checked { 1 } else { 0 },
            disabled: if disabled { 1 } else { 0 },
            skip_animation: if skip_animation { 1 } else { 0 },
            pad: [0u8; 4],
        };
        let mut out = PhoenixAnyElement::empty();
        unsafe {
            ctor(&mut out, &desc, window, app);
        }
        if out.is_valid() { Some(out) } else { None }
    }

    fn mana_checkbox_into_any(
        &self,
        id: &str,
        checked: bool,
        disabled: bool,
        has_border: bool,
        window: *mut c_void,
        app: *mut c_void,
    ) -> Option<PhoenixAnyElement> {
        if !self.tier_a.caps.contains(SunriseCaps::MANA_CHECKBOX)
            || self.tier_a.checkbox_desc_size != std::mem::size_of::<ManaCheckboxDesc48>()
        {
            return None;
        }
        let ctor = self.tier_a.mana_checkbox?;
        if (window as usize) < 0x10000 || (app as usize) < 0x10000 {
            return None;
        }
        let desc = ManaCheckboxDesc48 {
            element_id: make_element_id_name_40(id),
            checked: if checked { 1 } else { 0 },
            disabled: if disabled { 1 } else { 0 },
            has_border: if has_border { 1 } else { 0 },
            pad: [0u8; 5],
        };
        let mut out = PhoenixAnyElement::empty();
        unsafe {
            ctor(&mut out, &desc, window, app);
        }
        if out.is_valid() { Some(out) } else { None }
    }

    fn mana_radio_into_any(
        &self,
        id: Option<&str>,
        checked: bool,
        disabled: bool,
        size_px: f32,
        inner_size_px: f32,
        window: *mut c_void,
        app: *mut c_void,
    ) -> Option<PhoenixAnyElement> {
        if !self.tier_a.caps.contains(SunriseCaps::MANA_RADIO)
            || self.tier_a.radio_desc_size != std::mem::size_of::<ManaRadioDesc88>()
        {
            return None;
        }
        let ctor = self.tier_a.mana_radio?;
        if (window as usize) < 0x10000 || (app as usize) < 0x10000 {
            return None;
        }
        let element_id = match id {
            Some(name) if !name.is_empty() => make_element_id_name_40(name),
            _ => {
                let mut empty = [0u8; 40];
                empty[0] = 0xFF;
                empty
            }
        };
        let desc = ManaRadioDesc88 {
            custom_colors_flag: 0,
            custom_colors: [0u8; 31],
            element_id,
            size_px: zoomed(size_px),
            inner_size_px: zoomed(inner_size_px),
            reserve_u32: 0,
            checked: if checked { 1 } else { 0 },
            disabled: if disabled { 1 } else { 0 },
            pad: [0u8; 2],
        };
        let mut out = PhoenixAnyElement::empty();
        unsafe {
            ctor(&mut out, &desc, window, app);
        }
        if out.is_valid() { Some(out) } else { None }
    }

    fn style_size(&self) -> usize {
        self.tier_a.style_size.max(STYLE_REFINEMENT_SIZE)
    }

    fn tier_a_caps(&self) -> SunriseCaps {
        self.tier_a.caps
    }

    fn div_children_offset(&self) -> usize {
        self.div_children_offset
    }

    fn interactivity_style_ptr_offset(&self) -> usize {
        self.interactivity_style_ptr_offset
    }

    fn release_any_element(&self, mut elem: PhoenixAnyElement) {
        if !self.tier_a.caps.contains(SunriseCaps::ANY_ELEMENT_DROP) {
            return;
        }
        let Some(drop_fn) = self.tier_a.any_element_drop else {
            return;
        };
        if elem.element_ptr < 0x10000 || elem.vtable_ptr < 0x10000 {
            return;
        }
        unsafe {
            drop_fn(&mut elem as *mut PhoenixAnyElement, 1);
        }
    }
}

pub struct SimulatedPhoenixHostOps {
    live_bytes: AtomicI64,
    div_vtable_sentinel: AtomicUsize,
    div_children_offset: usize,
    simulate_tier_a: AtomicBool,
    released_count: AtomicUsize,
    recorded_svgs: RwLock<Vec<(String, LengthValue, [f32; 4])>>,
    recorded_pictures: RwLock<Vec<(String, f32)>>,
    recorded_mana_icons: RwLock<Vec<(String, u16, f32, bool)>>,
    recorded_texts: RwLock<Vec<String>>,
    recorded_ids: RwLock<Vec<String>>,
    recorded_tooltips: RwLock<Vec<String>>,
    recorded_switches: RwLock<Vec<(String, bool, bool, u8, bool)>>,
    recorded_checkboxes: RwLock<Vec<(String, bool, bool, bool)>>,
    recorded_radios: RwLock<Vec<(Option<String>, bool, bool)>>,
}

impl Default for SimulatedPhoenixHostOps {
    fn default() -> Self {
        Self::new(PHOENIX_DIV_CHILDREN_DEFAULT_OFFSET)
    }
}

impl SimulatedPhoenixHostOps {
    pub fn new(div_children_offset: usize) -> Self {
        Self {
            live_bytes: AtomicI64::new(0),
            div_vtable_sentinel: AtomicUsize::new(0x157f_7b980),
            div_children_offset,
            simulate_tier_a: AtomicBool::new(false),
            released_count: AtomicUsize::new(0),
            recorded_svgs: RwLock::new(Vec::new()),
            recorded_pictures: RwLock::new(Vec::new()),
            recorded_mana_icons: RwLock::new(Vec::new()),
            recorded_texts: RwLock::new(Vec::new()),
            recorded_ids: RwLock::new(Vec::new()),
            recorded_tooltips: RwLock::new(Vec::new()),
            recorded_switches: RwLock::new(Vec::new()),
            recorded_checkboxes: RwLock::new(Vec::new()),
            recorded_radios: RwLock::new(Vec::new()),
        }
    }

    pub fn set_simulate_tier_a(&self, enabled: bool) {
        self.simulate_tier_a.store(enabled, Ordering::Release);
    }

    pub fn released_count(&self) -> usize {
        self.released_count.load(Ordering::Relaxed)
    }

    pub fn recorded_tooltips(&self) -> Vec<String> {
        self.recorded_tooltips.read().clone()
    }

    pub fn recorded_switches(&self) -> Vec<(String, bool, bool, u8, bool)> {
        self.recorded_switches.read().clone()
    }

    pub fn recorded_checkboxes(&self) -> Vec<(String, bool, bool, bool)> {
        self.recorded_checkboxes.read().clone()
    }

    pub fn recorded_radios(&self) -> Vec<(Option<String>, bool, bool)> {
        self.recorded_radios.read().clone()
    }

    pub fn phoenix_div_vtable_addr(&self) -> usize {
        self.div_vtable_sentinel.load(Ordering::Relaxed)
    }

    pub fn recorded_svgs(&self) -> Vec<(String, LengthValue, [f32; 4])> {
        self.recorded_svgs.read().clone()
    }

    pub fn recorded_pictures(&self) -> Vec<(String, f32)> {
        self.recorded_pictures.read().clone()
    }

    pub fn clear_recorded_svgs(&self) {
        self.recorded_svgs.write().clear();
    }

    pub fn recorded_mana_icons(&self) -> Vec<(String, u16, f32, bool)> {
        self.recorded_mana_icons.read().clone()
    }

    pub fn clear_recorded_mana_icons(&self) {
        self.recorded_mana_icons.write().clear();
    }

    pub fn recorded_texts(&self) -> Vec<String> {
        self.recorded_texts.read().clone()
    }

    pub fn clear_recorded_texts(&self) {
        self.recorded_texts.write().clear();
    }

    pub fn recorded_ids(&self) -> Vec<String> {
        self.recorded_ids.read().clone()
    }

    pub fn clear_recorded_ids(&self) {
        self.recorded_ids.write().clear();
    }
}

impl PhoenixHostOps for SimulatedPhoenixHostOps {
    fn tracking_alloc(&self, size: usize, align: usize) -> *mut u8 {
        let layout = Layout::from_size_align(size.max(1), align.max(8)).expect("valid layout");
        let ptr = unsafe { alloc_zeroed(layout) };
        if !ptr.is_null() {
            self.live_bytes.fetch_add(size as i64, Ordering::AcqRel);
        }
        ptr
    }

    fn tracking_dealloc(&self, ptr: *mut u8, size: usize, align: usize) {
        if ptr.is_null() {
            return;
        }
        let layout = Layout::from_size_align(size.max(1), align.max(8)).expect("valid layout");
        unsafe { dealloc(ptr, layout) };
        self.live_bytes.fetch_sub(size as i64, Ordering::AcqRel);
    }

    fn read_live_bytes(&self) -> i64 {
        self.live_bytes.load(Ordering::Acquire)
    }

    fn gpui_div_new(&self, out_div: &mut [u8; PHOENIX_DIV_SIZE]) {
        out_div.fill(0);
        let inter_ptr = self.tracking_alloc(PHOENIX_INTERACTIVITY_SIZE, 8);
        let style_ptr = self.tracking_alloc(STYLE_REFINEMENT_SIZE, 8);
        unsafe {
            let style_slice = std::slice::from_raw_parts_mut(style_ptr, STYLE_REFINEMENT_SIZE);
            let mut def = [0u8; STYLE_REFINEMENT_SIZE];
            self.gpui_style_default(&mut def);
            style_slice.copy_from_slice(&def);
            *(inter_ptr.add(INTERACTIVITY_STYLE_PTR_OFFSET) as *mut usize) = style_ptr as usize;
            std::ptr::write_unaligned(out_div.as_mut_ptr().add(8) as *mut usize, inter_ptr as usize);
        }
    }

    fn gpui_div_into_any(&self, div_buf: &mut [u8; PHOENIX_DIV_SIZE]) -> PhoenixAnyElement {
        let boxed = self.tracking_alloc(PHOENIX_DIV_SIZE, 8);
        unsafe {
            std::ptr::copy_nonoverlapping(div_buf.as_ptr(), boxed, PHOENIX_DIV_SIZE);
        }
        PhoenixAnyElement {
            arena_token: 1,
            element_ptr: boxed as usize,
            vtable_ptr: self.div_vtable_sentinel.load(Ordering::Relaxed),
            reserved: 0,
        }
    }

    fn gpui_style_default(&self, out_style: &mut [u8; STYLE_REFINEMENT_SIZE]) {
        out_style.fill(0);
        out_style[340..344].copy_from_slice(&2u32.to_le_bytes());
        out_style[624] = 0xFF;
        out_style[625] = 0xFF;
        out_style[626] = 2;
        out_style[629] = 2;
        out_style[631] = 0xFF;
        out_style[632] = 0xFF;
        out_style[637] = 0xFF;
    }

    fn gpui_div_set_id_str(&self, _div_buf: &mut [u8; PHOENIX_DIV_SIZE], id: &str) {
        self.recorded_ids.write().push(id.to_owned());
    }

    fn gpui_shared_string_into_any(&self, text: &str) -> Option<PhoenixAnyElement> {
        self.recorded_texts.write().push(text.to_owned());
        let mut div_buf = [0u8; PHOENIX_DIV_SIZE];
        self.gpui_div_new(&mut div_buf);
        Some(self.gpui_div_into_any(&mut div_buf))
    }

    fn mana_icon_into_any(
        &self,
        id: &str,
        icon_id: u16,
        size_px: f32,
        active: bool,
        app: *mut c_void,
    ) -> Option<PhoenixAnyElement> {
        if (app as usize) < 0x10000 {
            return None;
        }
        self.recorded_mana_icons
            .write()
            .push((id.to_owned(), icon_id, size_px, active));
        let mut div_buf = [0u8; PHOENIX_DIV_SIZE];
        self.gpui_div_new(&mut div_buf);
        Some(self.gpui_div_into_any(&mut div_buf))
    }

    fn gpui_svg_into_any(
        &self,
        asset_path: &str,
        size: LengthValue,
        hsla: [f32; 4],
    ) -> Option<PhoenixAnyElement> {
        self.recorded_svgs
            .write()
            .push((asset_path.to_owned(), size, hsla));
        let mut div_buf = [0u8; PHOENIX_DIV_SIZE];
        self.gpui_div_new(&mut div_buf);
        Some(self.gpui_div_into_any(&mut div_buf))
    }

    fn gpui_picture_into_any(
        &self,
        path: &str,
        size_px: f32,
        _radius_px: f32,
    ) -> Option<PhoenixAnyElement> {
        if !self.simulate_tier_a.load(Ordering::Relaxed) {
            return None;
        }
        self.recorded_pictures
            .write()
            .push((path.to_owned(), size_px));
        let mut div_buf = [0u8; PHOENIX_DIV_SIZE];
        self.gpui_div_new(&mut div_buf);
        Some(self.gpui_div_into_any(&mut div_buf))
    }

    fn gpui_div_set_tooltip(&self, _div_buf: &mut [u8; PHOENIX_DIV_SIZE], text: &str) {
        if !text.is_empty() {
            self.recorded_tooltips.write().push(text.to_owned());
        }
    }

    fn mana_switch_into_any(
        &self,
        id: &str,
        checked: bool,
        disabled: bool,
        variant: u8,
        skip_animation: bool,
        window: *mut c_void,
        app: *mut c_void,
    ) -> Option<PhoenixAnyElement> {
        if !self.simulate_tier_a.load(Ordering::Acquire)
            || (window as usize) < 0x10000
            || (app as usize) < 0x10000
        {
            return None;
        }
        self.recorded_switches.write().push((
            id.to_owned(),
            checked,
            disabled,
            variant,
            skip_animation,
        ));
        let mut div_buf = [0u8; PHOENIX_DIV_SIZE];
        self.gpui_div_new(&mut div_buf);
        Some(self.gpui_div_into_any(&mut div_buf))
    }

    fn mana_checkbox_into_any(
        &self,
        id: &str,
        checked: bool,
        disabled: bool,
        has_border: bool,
        window: *mut c_void,
        app: *mut c_void,
    ) -> Option<PhoenixAnyElement> {
        if !self.simulate_tier_a.load(Ordering::Acquire)
            || (window as usize) < 0x10000
            || (app as usize) < 0x10000
        {
            return None;
        }
        self.recorded_checkboxes
            .write()
            .push((id.to_owned(), checked, disabled, has_border));
        let mut div_buf = [0u8; PHOENIX_DIV_SIZE];
        self.gpui_div_new(&mut div_buf);
        Some(self.gpui_div_into_any(&mut div_buf))
    }

    fn mana_radio_into_any(
        &self,
        id: Option<&str>,
        checked: bool,
        disabled: bool,
        _size_px: f32,
        _inner_size_px: f32,
        window: *mut c_void,
        app: *mut c_void,
    ) -> Option<PhoenixAnyElement> {
        if !self.simulate_tier_a.load(Ordering::Acquire)
            || (window as usize) < 0x10000
            || (app as usize) < 0x10000
        {
            return None;
        }
        self.recorded_radios
            .write()
            .push((id.map(str::to_owned), checked, disabled));
        let mut div_buf = [0u8; PHOENIX_DIV_SIZE];
        self.gpui_div_new(&mut div_buf);
        Some(self.gpui_div_into_any(&mut div_buf))
    }

    fn tier_a_caps(&self) -> SunriseCaps {
        if self.simulate_tier_a.load(Ordering::Acquire) {
            SunriseCaps::tier_components()
        } else {
            SunriseCaps::empty()
        }
    }

    fn div_children_offset(&self) -> usize {
        self.div_children_offset
    }

    fn interactivity_style_ptr_offset(&self) -> usize {
        INTERACTIVITY_STYLE_PTR_OFFSET
    }

    fn release_any_element(&self, elem: PhoenixAnyElement) {
        if elem.element_ptr == 0 {
            return;
        }
        self.released_count.fetch_add(1, Ordering::Relaxed);
        let div_ptr = elem.element_ptr as *mut u8;
        unsafe {
            let tag = *(div_ptr.add(PHOENIX_DIV_CHILDREN_TAG_OFFSET) as *const usize);
            let children_base = div_ptr.add(self.div_children_offset);
            if tag <= PHOENIX_DIV_CHILDREN_INLINE_CAP {
                for i in 0..tag {
                    let child =
                        *(children_base.add(i * PHOENIX_ANY_ELEMENT_SIZE) as *const PhoenixAnyElement);
                    self.release_any_element(child);
                }
            } else {
                let spilled_ptr = *(children_base as *const *mut PhoenixAnyElement);
                let spilled_len = *(children_base.add(8) as *const usize);
                if !spilled_ptr.is_null() && spilled_len <= tag && tag <= 4096 {
                    for i in 0..spilled_len {
                        self.release_any_element(*spilled_ptr.add(i));
                    }
                    self.tracking_dealloc(
                        spilled_ptr as *mut u8,
                        tag * PHOENIX_ANY_ELEMENT_SIZE,
                        8,
                    );
                }
            }

            let inter_ptr = *(div_ptr.add(8) as *const *mut u8);
            if !inter_ptr.is_null() {
                let style_ptr =
                    *(inter_ptr.add(INTERACTIVITY_STYLE_PTR_OFFSET) as *const *mut u8);
                if !style_ptr.is_null() {
                    self.tracking_dealloc(style_ptr, STYLE_REFINEMENT_SIZE, 8);
                }
                self.tracking_dealloc(inter_ptr, PHOENIX_INTERACTIVITY_SIZE, 8);
            }
            self.tracking_dealloc(div_ptr, PHOENIX_DIV_SIZE, 8);
        }
    }
}

pub fn push_child_into_phoenix_div(
    host: &dyn PhoenixHostOps,
    div_buf: &mut [u8; PHOENIX_DIV_SIZE],
    child: PhoenixAnyElement,
) -> Result<(), GpuiError> {
    let off = host.div_children_offset();
    if off + PHOENIX_DIV_CHILDREN_INLINE_CAP * PHOENIX_ANY_ELEMENT_SIZE > PHOENIX_DIV_SIZE
        && off != 16
        && off != 32
        && off != 48
        && off != 64
    {
        return Err(GpuiError::MissingLocator(format!(
            "unsupported div_children offset {off}"
        )));
    }
    unsafe {
        let base = div_buf.as_mut_ptr().add(off);
        let tag_ptr = div_buf
            .as_mut_ptr()
            .add(PHOENIX_DIV_CHILDREN_TAG_OFFSET) as *mut usize;
        let tag = std::ptr::read_unaligned(tag_ptr);

        if tag < PHOENIX_DIV_CHILDREN_INLINE_CAP {
            let slot = base.add(tag * PHOENIX_ANY_ELEMENT_SIZE) as *mut PhoenixAnyElement;
            std::ptr::write_unaligned(slot, child);
            std::ptr::write_unaligned(tag_ptr, tag + 1);
            return Ok(());
        }

        if tag == PHOENIX_DIV_CHILDREN_INLINE_CAP {
            let new_cap = 4usize;
            let buf = host.tracking_alloc(new_cap * PHOENIX_ANY_ELEMENT_SIZE, 8)
                as *mut PhoenixAnyElement;
            if buf.is_null() {
                return Err(GpuiError::AllocatorUnavailable(
                    "tracking_alloc returned null on SmallVec spill".to_owned(),
                ));
            }
            let c0 = std::ptr::read_unaligned(base as *const PhoenixAnyElement);
            let c1 = std::ptr::read_unaligned(
                base.add(PHOENIX_ANY_ELEMENT_SIZE) as *const PhoenixAnyElement,
            );
            *buf.add(0) = c0;
            *buf.add(1) = c1;
            *buf.add(2) = child;
            std::ptr::write_unaligned(base as *mut *mut PhoenixAnyElement, buf);
            std::ptr::write_unaligned(base.add(8) as *mut usize, 3);
            std::ptr::write_unaligned(tag_ptr, new_cap);
            return Ok(());
        }

        let mut ptr = std::ptr::read_unaligned(base as *const *mut PhoenixAnyElement);
        let len = std::ptr::read_unaligned(base.add(8) as *const usize);
        let mut cap = tag;
        if ptr.is_null() || len > cap {
            return Err(GpuiError::Slot(format!(
                "corrupted spilled SmallVec state (ptr_null={}, len={len}, cap={cap})",
                ptr.is_null()
            )));
        }
        if len == cap {
            let next_cap = cap
                .checked_mul(2)
                .map(|c| c.max(4))
                .ok_or_else(|| {
                    GpuiError::AllocatorUnavailable("SmallVec capacity overflow".to_owned())
                })?;
            let next_bytes = next_cap
                .checked_mul(PHOENIX_ANY_ELEMENT_SIZE)
                .ok_or_else(|| {
                    GpuiError::AllocatorUnavailable("SmallVec byte-size overflow".to_owned())
                })?;
            let next_buf = host.tracking_alloc(next_bytes, 8) as *mut PhoenixAnyElement;
            if next_buf.is_null() {
                return Err(GpuiError::AllocatorUnavailable(
                    "tracking_alloc returned null on SmallVec grow".to_owned(),
                ));
            }
            std::ptr::copy_nonoverlapping(ptr, next_buf, len);
            host.tracking_dealloc(ptr as *mut u8, cap * PHOENIX_ANY_ELEMENT_SIZE, 8);
            ptr = next_buf;
            cap = next_cap;
            std::ptr::write_unaligned(base as *mut *mut PhoenixAnyElement, ptr);
            std::ptr::write_unaligned(tag_ptr, cap);
        }
        *ptr.add(len) = child;
        std::ptr::write_unaligned(base.add(8) as *mut usize, len + 1);
    }
    Ok(())
}

pub fn style_props_to_patches(props: &StyleProps, widget_type: &WidgetType) -> (TaffyPatch, VisualStylePatch) {
    let mut taffy = TaffyPatch::default();
    let mut visual = VisualStylePatch::default();

    taffy.display = Some(DisplayValue::Flex);
    taffy.flex_direction = props.direction.or(match widget_type {
        WidgetType::Row | WidgetType::Badge(_) | WidgetType::Button { .. } => Some(FlexDir::Row),
        WidgetType::Column | WidgetType::ScrollView | WidgetType::CodeBlock { .. } => {
            Some(FlexDir::Column)
        }
        _ => None,
    });

    if let Some(gap) = props.gap {
        taffy.gap_x = Some(LengthValue::Px(gap));
        taffy.gap_y = Some(LengthValue::Px(gap));
    }
    if let Some(pad) = props.padding {
        taffy.padding = Some([
            Some(LengthValue::Px(pad.top)),
            Some(LengthValue::Px(pad.right)),
            Some(LengthValue::Px(pad.bottom)),
            Some(LengthValue::Px(pad.left)),
        ]);
    }
    if let Some(margin) = props.margin {
        taffy.margin = Some([
            Some(LengthValue::Px(margin.top)),
            Some(LengthValue::Px(margin.right)),
            Some(LengthValue::Px(margin.bottom)),
            Some(LengthValue::Px(margin.left)),
        ]);
    }
    if let Some(w) = props.width {
        taffy.width = Some(LengthValue::Px(w));
    }
    if let Some(h) = props.height {
        taffy.height = Some(LengthValue::Px(h));
    }
    if let Some(mw) = props.min_width {
        taffy.min_width = Some(LengthValue::Px(mw));
    }
    if let Some(mh) = props.min_height {
        taffy.min_height = Some(LengthValue::Px(mh));
    }
    if let Some(mw) = props.max_width {
        taffy.max_width = Some(LengthValue::Px(mw));
    }
    if let Some(mh) = props.max_height {
        taffy.max_height = Some(LengthValue::Px(mh));
    }
    taffy.flex_grow = props.flex_grow;
    taffy.flex_shrink = props.flex_shrink;
    if let Some(ref ai) = props.align_items {
        taffy.align_items = match ai.to_ascii_lowercase().as_str() {
            "start" | "flex-start" => Some(AlignValue::Start),
            "end" | "flex-end" => Some(AlignValue::End),
            "center" => Some(AlignValue::Center),
            "stretch" => Some(AlignValue::Stretch),
            "baseline" => Some(AlignValue::Baseline),
            _ => None,
        };
    }
    if let Some(ref jc) = props.justify_content {
        taffy.justify_content = match jc.to_ascii_lowercase().as_str() {
            "start" | "flex-start" => Some(JustifyValue::Start),
            "end" | "flex-end" => Some(JustifyValue::End),
            "center" => Some(JustifyValue::Center),
            "space-between" | "between" => Some(JustifyValue::SpaceBetween),
            "space-around" | "around" => Some(JustifyValue::SpaceAround),
            "space-evenly" | "evenly" => Some(JustifyValue::SpaceEvenly),
            _ => None,
        };
    }
    if let Some(ref ov) = props.overflow {
        let ov_val = match ov.to_ascii_lowercase().as_str() {
            "hidden" => Some(OverflowValue::Hidden),
            "scroll" => Some(OverflowValue::Scroll),
            "clip" => Some(OverflowValue::Clip),
            "visible" => Some(OverflowValue::Visible),
            _ => None,
        };
        if ov_val.is_some() {
            taffy.overflow_x = ov_val;
            taffy.overflow_y = ov_val;
        }
    }
    if let Some(radius) = props.radius {
        visual.corner_radii = Some(Edges::all(radius));
    }
    if let Some(bw) = props.border_width {
        visual.border_widths = Some(Edges::all(bw));
    }
    visual.background = props.bg.clone();
    visual.text_color = props.fg.clone();
    visual.border_color = props.border_color.clone();
    visual.opacity = props.opacity;
    visual.font_size = props.font_size;
    visual.font_weight = props.font_weight;

    if matches!(widget_type, WidgetType::Badge(_)) && visual.background.is_none() {
        visual.background = Some(ColorValue::Token("badge_bg".to_owned()));
    }

    (taffy, visual)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextMenuItem {
    pub id: String,
    pub plugin_id: String,
    pub label: String,
    pub danger: bool,
    pub handler_id: HandlerId,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeSettingsSection {
    pub id: String,
    pub label: String,
    pub active_native: bool,
}

pub struct VNodeMaterializer {
    host: Arc<dyn PhoenixHostOps>,
    style_patcher: RwLock<StyleRefinementPatcher>,
    menu_items: RwLock<Vec<ContextMenuItem>>,
    settings_section: RwLock<NativeSettingsSection>,
    materialized_count: AtomicUsize,
}

impl VNodeMaterializer {
    pub fn new(host: Arc<dyn PhoenixHostOps>, style_patcher: StyleRefinementPatcher) -> Self {
        Self {
            host,
            style_patcher: RwLock::new(style_patcher),
            menu_items: RwLock::new(Vec::new()),
            settings_section: RwLock::new(NativeSettingsSection {
                id: "sunrise-settings".to_owned(),
                label: "Sunrise".to_owned(),
                active_native: false,
            }),
            materialized_count: AtomicUsize::new(0),
        }
    }

    pub fn host(&self) -> &Arc<dyn PhoenixHostOps> {
        &self.host
    }

    pub fn materialized_count(&self) -> usize {
        self.materialized_count.load(Ordering::Relaxed)
    }

    pub fn update_style_patcher(&self, patcher: StyleRefinementPatcher) {
        *self.style_patcher.write() = patcher;
    }

    pub fn register_context_menu_item(&self, item: ContextMenuItem) {
        let mut guard = self.menu_items.write();
        guard.retain(|existing| !(existing.plugin_id == item.plugin_id && existing.id == item.id));
        guard.push(item);
        LEYLINE_MENU_ACTIVE.store(!guard.is_empty(), Ordering::Release);
    }

    pub fn unregister_plugin_menu_items(&self, plugin_id: &str) {
        let mut guard = self.menu_items.write();
        guard.retain(|item| item.plugin_id != plugin_id);
        LEYLINE_MENU_ACTIVE.store(!guard.is_empty(), Ordering::Release);
    }

    pub fn context_menu_items(&self) -> Vec<ContextMenuItem> {
        self.menu_items.read().clone()
    }

    pub fn splice_leyline_menu_descriptor(
        &self,
        descriptor_buf: &mut [u8],
        caps: SunriseCaps,
    ) -> Result<usize, GpuiError> {
        if !caps.contains(SunriseCaps::LEYLINE_MENUS) {
            return Err(GpuiError::CapabilityDisabled("LEYLINE_MENUS".to_owned()));
        }
        if descriptor_buf.len() < LEYLINE_MENU_DESCRIPTOR_SIZE {
            return Err(GpuiError::Slot(
                "leyline menu descriptor shorter than 176 bytes".to_owned(),
            ));
        }
        let items = self.menu_items.read();
        Ok(items.len())
    }

    pub fn configure_native_settings_page(&self, caps: SunriseCaps) -> NativeSettingsSection {
        let mut section = self.settings_section.write();
        section.active_native =
            caps.contains(SunriseCaps::SETTINGS_PAGE) && caps.contains(SunriseCaps::NATIVE_DIV_SPLICE);
        section.clone()
    }

    pub fn materialize_tree(
        &self,
        nodes: &[UiNode],
        root_id: NodeId,
        tokens: &ManaThemeTokens,
    ) -> Result<PhoenixAnyElement, GpuiError> {
        self.materialize_tree_with_host(self.host.as_ref(), nodes, root_id, tokens)
    }

    pub fn materialize_tree_with_host(
        &self,
        host: &dyn PhoenixHostOps,
        nodes: &[UiNode],
        root_id: NodeId,
        tokens: &ManaThemeTokens,
    ) -> Result<PhoenixAnyElement, GpuiError> {
        self.materialize_tree_live(
            host,
            nodes,
            root_id,
            None,
            tokens,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    }

    /// `owner` is the plugin the tree comes from.
    pub fn materialize_tree_live(
        &self,
        host: &dyn PhoenixHostOps,
        nodes: &[UiNode],
        root_id: NodeId,
        owner: Option<&str>,
        tokens: &ManaThemeTokens,
        window: *mut c_void,
        app: *mut c_void,
    ) -> Result<PhoenixAnyElement, GpuiError> {
        let patcher = self.style_patcher.read();
        let (elem, count) = crate::ui_kit::materialize_vnode_tree(
            host, &patcher, tokens, nodes, root_id, owner, window, app,
        )?;
        self.materialized_count.fetch_add(count, Ordering::Relaxed);
        Ok(elem)
    }

    pub fn release_element(&self, elem: PhoenixAnyElement) {
        self.host.release_any_element(elem);
    }
}

pub fn register_global_materializer(materializer: Arc<VNodeMaterializer>) {
    let _ = GLOBAL_MATERIALIZER.set(materializer);
}

pub fn global_materializer() -> Option<Arc<VNodeMaterializer>> {
    GLOBAL_MATERIALIZER.get().cloned()
}

pub fn install_leyline_menu_orig_ptr(orig: *mut c_void) {
    if !orig.is_null() {
        ORIG_LEYLINE_MENU_COPY.store(orig, Ordering::Release);
    }
}

pub fn leyline_menu_hook_target() -> *const c_void {
    sunrise_leyline_menu_copy_detour as *const c_void
}

pub unsafe extern "C" fn sunrise_leyline_menu_copy_detour(
    out_any: *mut u8,
    desc_ptr: *const u8,
) -> *mut u8 {
    sunrise_abi::ffi_guard!(
        "sunrise_leyline_menu_copy_detour",
        {
            if LEYLINE_MENU_ACTIVE.load(Ordering::Relaxed) {
                if let Some(mat) = GLOBAL_MATERIALIZER.get() {
                    if !desc_ptr.is_null() {
                        let mut copy = [0u8; LEYLINE_MENU_DESCRIPTOR_SIZE];
                        unsafe {
                            std::ptr::copy_nonoverlapping(
                                desc_ptr,
                                copy.as_mut_ptr(),
                                LEYLINE_MENU_DESCRIPTOR_SIZE,
                            );
                        }
                        let _ = mat
                            .splice_leyline_menu_descriptor(&mut copy, SunriseCaps::LEYLINE_MENUS);
                    }
                }
            }
            let orig_raw = ORIG_LEYLINE_MENU_COPY.load(Ordering::Acquire);
            if !orig_raw.is_null() {
                let orig: FnLeylineMenuCopy = unsafe { std::mem::transmute(orig_raw) };
                return unsafe { orig(out_any, desc_ptr) };
            }
            out_any
        },
        fallback => {
            let orig_raw = ORIG_LEYLINE_MENU_COPY.load(Ordering::Acquire);
            if !orig_raw.is_null() {
                let orig: FnLeylineMenuCopy = unsafe { std::mem::transmute(orig_raw) };
                unsafe { orig(out_any, desc_ptr) }
            } else {
                out_any
            }
        },
    )
}

#[cfg(test)]
mod cfg_wrapper_tests {
    use super::*;

    const TEST_BASE: usize = 0x1_4000_0000;
    const RVA_DIV_NEW_VAL: u64 = 0x1000;
    const RVA_DIV_INTO_ANY_VAL: u64 = 0x2000;
    const RVA_STYLE_DEF_VAL: u64 = 0x3000;
    const RVA_ALLOC_VAL: u64 = 0x4000;
    const RVA_DEALLOC_VAL: u64 = 0x5000;
    const RVA_DIV_SET_LABEL_VAL: u64 = 0x6000;
    const RVA_MANA_CHECKBOX_VAL: u64 = 0x7000;
    const RVA_DIV_SET_TEXT_VAL: u64 = 0x8000;
    const RVA_MANA_TEXT_VAL: u64 = 0x9000;

    fn sample_live_host_ops() -> LivePhoenixHostOps {
        let mut locators = LocatorTable::default();
        locators
            .struct_offsets
            .insert(OFF_DIV_CHILDREN.to_owned(), PHOENIX_DIV_CHILDREN_DEFAULT_OFFSET);
        locators.rvas.insert(RVA_GPUI_DIV_NEW.to_owned(), RVA_DIV_NEW_VAL);
        locators
            .rvas
            .insert(RVA_GPUI_DIV_INTO_ANY.to_owned(), RVA_DIV_INTO_ANY_VAL);
        locators
            .rvas
            .insert(RVA_GPUI_STYLE_DEFAULT.to_owned(), RVA_STYLE_DEF_VAL);
        locators
            .rvas
            .insert(RVA_TRACKING_ALLOC.to_owned(), RVA_ALLOC_VAL);
        locators
            .rvas
            .insert(RVA_TRACKING_DEALLOC.to_owned(), RVA_DEALLOC_VAL);
        locators
            .rvas
            .insert(RVA_DIV_SET_LABEL.to_owned(), RVA_DIV_SET_LABEL_VAL);
        locators
            .rvas
            .insert(RVA_MANA_CHECKBOX.to_owned(), RVA_MANA_CHECKBOX_VAL);

        let native = NativeComponentFns {
            div_set_text: Some(unsafe {
                std::mem::transmute::<usize, FnDivSetText>(TEST_BASE + RVA_DIV_SET_TEXT_VAL as usize)
            }),
            mana_text: Some(unsafe {
                std::mem::transmute::<usize, FnManaText>(TEST_BASE + RVA_MANA_TEXT_VAL as usize)
            }),
            ..NativeComponentFns::default()
        };

        LivePhoenixHostOps::resolve(TEST_BASE, &locators)
            .expect("resolve sample host ops")
            .with_native_components(native)
    }

    #[test]
    fn with_fn_wrapper_fails_when_any_required_core_pointer_fails() {
        for failing_rva in [
            RVA_DIV_NEW_VAL,
            RVA_DIV_INTO_ANY_VAL,
            RVA_STYLE_DEF_VAL,
            RVA_ALLOC_VAL,
            RVA_DEALLOC_VAL,
        ] {
            let failing_va = TEST_BASE + failing_rva as usize;
            let result = sample_live_host_ops().with_fn_wrapper(|va| {
                if va == failing_va {
                    Err("cfg thunk allocation failed")
                } else {
                    Ok(va + 0x10_0000)
                }
            });
            assert!(
                result.is_err(),
                "expected Err when required core pointer {failing_va:#x} fails wrapping"
            );
        }
    }

    #[test]
    fn with_fn_wrapper_clears_failed_optional_pointers_and_wraps_succeeded_ones() {
        let fail_native = TEST_BASE + RVA_DIV_SET_TEXT_VAL as usize;
        let fail_tier_a = TEST_BASE + RVA_MANA_CHECKBOX_VAL as usize;
        let wrapped = sample_live_host_ops()
            .with_fn_wrapper(|va| {
                if va == fail_native || va == fail_tier_a {
                    Err("optional thunk failed")
                } else {
                    Ok(va + 0x20_0000)
                }
            })
            .expect("optional failures should not fail core host ops");

        assert_eq!(wrapped.div_new as usize, TEST_BASE + RVA_DIV_NEW_VAL as usize + 0x20_0000);
        assert_eq!(
            wrapped.div_into_any as usize,
            TEST_BASE + RVA_DIV_INTO_ANY_VAL as usize + 0x20_0000
        );
        assert_eq!(
            wrapped.style_default as usize,
            TEST_BASE + RVA_STYLE_DEF_VAL as usize + 0x20_0000
        );
        assert_eq!(wrapped.alloc_fn as usize, TEST_BASE + RVA_ALLOC_VAL as usize + 0x20_0000);
        assert_eq!(
            wrapped.dealloc_fn as usize,
            TEST_BASE + RVA_DEALLOC_VAL as usize + 0x20_0000
        );

        assert!(wrapped.native_components.div_set_text.is_none());
        assert_eq!(
            wrapped.native_components.mana_text.map(|f| f as usize),
            Some(TEST_BASE + RVA_MANA_TEXT_VAL as usize + 0x20_0000)
        );
        assert!(wrapped.tier_a.mana_checkbox.is_none());
        assert_eq!(
            wrapped.tier_a.div_set_label.map(|f| f as usize),
            Some(TEST_BASE + RVA_DIV_SET_LABEL_VAL as usize + 0x20_0000)
        );
    }
}
