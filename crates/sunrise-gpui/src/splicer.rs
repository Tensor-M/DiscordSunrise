use parking_lot::RwLock;
use rustc_hash::FxHashMap;
use std::alloc::{Layout, alloc_zeroed, dealloc};
use std::cell::Cell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicPtr, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use sunrise_abi::{
    ColorValue, DisplayValue, Edges, FlexDir, GLOBAL_TRACKING_LIVE_BYTES, HandlerId, LengthValue,
    LocatorTable, NodeId, OFF_DIV_CHILDREN, OFF_DIV_SIZE, OFF_INTERACTIVITY_SIZE,
    RVA_GPUI_DIV_INTO_ANY, RVA_GPUI_DIV_NEW, RVA_GPUI_STYLE_DEFAULT, RVA_TRACKING_ALLOC,
    RVA_TRACKING_DEALLOC, StyleProps, SunriseCaps, TaffyPatch, UiNode, VisualStylePatch,
    WidgetType,
};

static GLOBAL_MATERIALIZER: OnceLock<Arc<VNodeMaterializer>> = OnceLock::new();
static ORIG_LEYLINE_MENU_COPY: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static LEYLINE_MENU_ACTIVE: AtomicBool = AtomicBool::new(false);

use crate::error::GpuiError;
use crate::native_settings::{
    PhoenixSharedString24, intern_static_str, make_phoenix_shared_string_24,
};
use crate::seams::{
    INTERACTIVITY_STYLE_PTR_OFFSET, ManaThemeTokens, STYLE_REFINEMENT_SIZE, StyleRefinementPatcher,
};

pub const PHOENIX_DIV_SIZE: usize = 136;
pub const PHOENIX_SVG_SIZE: usize = 0x5A8;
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
pub const CURSOR_STYLE_POINTING_HAND: u8 = 5;
pub const JUSTIFY_CONTENT_START: u8 = 0;
pub const JUSTIFY_CONTENT_END: u8 = 1;
pub const JUSTIFY_CONTENT_CENTER: u8 = 4;
pub const JUSTIFY_CONTENT_SPACE_BETWEEN: u8 = 6;
pub const ALIGN_ITEMS_START: u8 = 0;
pub const ALIGN_ITEMS_CENTER: u8 = 4;
pub const ALIGN_ITEMS_STRETCH: u8 = 6;

pub unsafe fn div_style_ptr(
    host: &dyn PhoenixHostOps,
    div_buf: &mut [u8; PHOENIX_DIV_SIZE],
) -> Option<*mut u8> {
    let inter_ptr = unsafe { *(div_buf.as_ptr().add(8) as *const *mut u8) };
    if (inter_ptr as usize) < 0x10000 {
        return None;
    }
    let style_ptr =
        unsafe { *(inter_ptr.add(host.interactivity_style_ptr_offset()) as *const *mut u8) };
    if (style_ptr as usize) < 0x10000 {
        return None;
    }
    Some(style_ptr)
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
    *const ManaSwitchDesc56,
    *mut c_void,
    *mut c_void,
) -> *mut PhoenixAnyElement;

#[repr(C, align(8))]
#[derive(Debug, Clone, Copy)]
pub struct ManaSwitchDesc56 {
    pub element_id: [u8; 40],
    pub checked: u8,
    pub disabled: u8,
    pub variant: u8,
    pub flag: u8,
    pub extra_u32: u32,
    pub pad: [u8; 8],
}

const _: () = assert!(std::mem::size_of::<ManaSwitchDesc56>() == 0x38);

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
        size_px: f32,
        hsla: [f32; 4],
    ) -> Option<PhoenixAnyElement> {
        let _ = (asset_path, size_px, hsla);
        None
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
}

unsafe impl Send for LivePhoenixHostOps {}
unsafe impl Sync for LivePhoenixHostOps {}

impl LivePhoenixHostOps {
    pub fn resolve(module_base: usize, locators: &LocatorTable) -> Result<Self, GpuiError> {
        if module_base == 0 {
            return Err(GpuiError::MissingLocator("null module base".to_owned()));
        }
        let div_size = locators.offset(OFF_DIV_SIZE).unwrap_or(PHOENIX_DIV_SIZE);
        let inter_size = locators
            .offset(OFF_INTERACTIVITY_SIZE)
            .unwrap_or(PHOENIX_INTERACTIVITY_SIZE);
        if div_size != PHOENIX_DIV_SIZE || inter_size < INTERACTIVITY_STYLE_PTR_OFFSET + 8 {
            return Err(GpuiError::MissingLocator(format!(
                "unexpected Div({div_size})/Interactivity({inter_size}) sizes"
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

        let style_ptr_off = if locators.style_map.interactivity_style_ptr_offset > 0 {
            locators.style_map.interactivity_style_ptr_offset
        } else {
            INTERACTIVITY_STYLE_PTR_OFFSET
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
            })
        }
    }

    pub fn with_native_components(mut self, fns: NativeComponentFns) -> Self {
        self.native_components = fns;
        self
    }

    pub fn with_fn_wrapper(mut self, wrap: impl Fn(usize) -> usize) -> Self {
        unsafe {
            self.div_new = std::mem::transmute::<usize, FnGpuiDivNew>(wrap(self.div_new as usize));
            self.div_into_any =
                std::mem::transmute::<usize, FnGpuiDivIntoAny>(wrap(self.div_into_any as usize));
            self.style_default =
                std::mem::transmute::<usize, FnGpuiStyleDefault>(wrap(self.style_default as usize));
            self.alloc_fn =
                std::mem::transmute::<usize, FnTrackingAlloc>(wrap(self.alloc_fn as usize));
            self.dealloc_fn =
                std::mem::transmute::<usize, FnTrackingDealloc>(wrap(self.dealloc_fn as usize));
            if let Some(f) = self.native_components.div_set_id_str {
                self.native_components.div_set_id_str =
                    Some(std::mem::transmute::<usize, FnDivSetIdStr>(wrap(f as usize)));
            }
            if let Some(f) = self.native_components.div_set_text {
                self.native_components.div_set_text =
                    Some(std::mem::transmute::<usize, FnDivSetText>(wrap(f as usize)));
            }
            if let Some(f) = self.native_components.shared_string_into_any {
                self.native_components.shared_string_into_any =
                    Some(std::mem::transmute::<usize, FnSharedStringIntoAny>(wrap(f as usize)));
            }
            if let Some(f) = self.native_components.mana_text {
                self.native_components.mana_text =
                    Some(std::mem::transmute::<usize, FnManaText>(wrap(f as usize)));
            }
            if let Some(f) = self.native_components.mana_switch {
                self.native_components.mana_switch =
                    Some(std::mem::transmute::<usize, FnManaSwitch>(wrap(f as usize)));
            }
            if let Some(f) = self.native_components.mana_icon_into_any {
                self.native_components.mana_icon_into_any =
                    Some(std::mem::transmute::<usize, FnManaIconIntoAny>(wrap(f as usize)));
            }
            if let Some(f) = self.native_components.gpui_svg_new {
                self.native_components.gpui_svg_new =
                    Some(std::mem::transmute::<usize, FnGpuiSvgNew>(wrap(f as usize)));
            }
            if let Some(f) = self.native_components.gpui_svg_into_any {
                self.native_components.gpui_svg_into_any =
                    Some(std::mem::transmute::<usize, FnGpuiSvgIntoAny>(wrap(f as usize)));
            }
        }
        self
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
        unsafe {
            (self.div_new)(out_div.as_mut_ptr());
        }
    }

    fn gpui_div_into_any(&self, div_buf: &mut [u8; PHOENIX_DIV_SIZE]) -> PhoenixAnyElement {
        let mut out = PhoenixAnyElement::empty();
        unsafe {
            (self.div_into_any)(&mut out as *mut PhoenixAnyElement as *mut u8, div_buf.as_mut_ptr());
        }
        out
    }

    fn gpui_style_default(&self, out_style: &mut [u8; STYLE_REFINEMENT_SIZE]) {
        unsafe {
            (self.style_default)(out_style.as_mut_ptr());
        }
    }

    fn gpui_div_set_id_str(&self, div_buf: &mut [u8; PHOENIX_DIV_SIZE], id: &str) {
        if let Some(set_id) = self.native_components.div_set_id_str {
            let static_id = intern_static_str(id);
            let mut out_div = [0u8; PHOENIX_DIV_SIZE];
            unsafe {
                set_id(
                    out_div.as_mut_ptr(),
                    div_buf.as_mut_ptr(),
                    static_id.as_ptr(),
                    static_id.len(),
                );
            }
            *div_buf = out_div;
        }
    }

    fn gpui_div_set_text(&self, div_buf: &mut [u8; PHOENIX_DIV_SIZE], text: &str) {
        if let Some(set_text) = self.native_components.div_set_text {
            let ss = make_phoenix_shared_string_24(text);
            let mut out_div = [0u8; PHOENIX_DIV_SIZE];
            unsafe {
                set_text(out_div.as_mut_ptr(), div_buf.as_mut_ptr(), &ss);
            }
            *div_buf = out_div;
        }
    }

    fn gpui_shared_string_into_any(&self, text: &str) -> Option<PhoenixAnyElement> {
        let into_any = self.native_components.shared_string_into_any?;
        let ss = make_phoenix_shared_string_24(text);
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
                size_px,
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
        size_px: f32,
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
                let len_bits = (size_px.to_bits() as u64) << 32;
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

    fn div_children_offset(&self) -> usize {
        self.div_children_offset
    }

    fn interactivity_style_ptr_offset(&self) -> usize {
        self.interactivity_style_ptr_offset
    }

    fn release_any_element(&self, _elem: PhoenixAnyElement) {}
}

pub struct SimulatedPhoenixHostOps {
    live_bytes: AtomicI64,
    div_vtable_sentinel: AtomicUsize,
    div_children_offset: usize,
    recorded_svgs: RwLock<Vec<(String, f32, [f32; 4])>>,
    recorded_mana_icons: RwLock<Vec<(String, u16, f32, bool)>>,
    recorded_texts: RwLock<Vec<String>>,
    recorded_ids: RwLock<Vec<String>>,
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
            recorded_svgs: RwLock::new(Vec::new()),
            recorded_mana_icons: RwLock::new(Vec::new()),
            recorded_texts: RwLock::new(Vec::new()),
            recorded_ids: RwLock::new(Vec::new()),
        }
    }

    pub fn phoenix_div_vtable_addr(&self) -> usize {
        self.div_vtable_sentinel.load(Ordering::Relaxed)
    }

    pub fn recorded_svgs(&self) -> Vec<(String, f32, [f32; 4])> {
        self.recorded_svgs.read().clone()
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
            *(out_div.as_mut_ptr().add(8) as *mut usize) = inter_ptr as usize;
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
        size_px: f32,
        hsla: [f32; 4],
    ) -> Option<PhoenixAnyElement> {
        self.recorded_svgs
            .write()
            .push((asset_path.to_owned(), size_px, hsla));
        let mut div_buf = [0u8; PHOENIX_DIV_SIZE];
        self.gpui_div_new(&mut div_buf);
        Some(self.gpui_div_into_any(&mut div_buf))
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
                if !spilled_ptr.is_null() {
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
        let tag = *tag_ptr;

        if tag < PHOENIX_DIV_CHILDREN_INLINE_CAP {
            let slot = base.add(tag * PHOENIX_ANY_ELEMENT_SIZE) as *mut PhoenixAnyElement;
            *slot = child;
            *tag_ptr = tag + 1;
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
            let c0 = *(base as *const PhoenixAnyElement);
            let c1 = *(base.add(PHOENIX_ANY_ELEMENT_SIZE) as *const PhoenixAnyElement);
            *buf.add(0) = c0;
            *buf.add(1) = c1;
            *buf.add(2) = child;
            *(base as *mut *mut PhoenixAnyElement) = buf;
            *(base.add(8) as *mut usize) = 3;
            *tag_ptr = new_cap;
            return Ok(());
        }

        let mut ptr = *(base as *const *mut PhoenixAnyElement);
        let len = *(base.add(8) as *const usize);
        let mut cap = tag;
        if len >= cap {
            let next_cap = cap.saturating_mul(2).max(4);
            let next_buf = host.tracking_alloc(next_cap * PHOENIX_ANY_ELEMENT_SIZE, 8)
                as *mut PhoenixAnyElement;
            if next_buf.is_null() {
                return Err(GpuiError::AllocatorUnavailable(
                    "tracking_alloc returned null on SmallVec grow".to_owned(),
                ));
            }
            if !ptr.is_null() {
                std::ptr::copy_nonoverlapping(ptr, next_buf, len);
                host.tracking_dealloc(ptr as *mut u8, cap * PHOENIX_ANY_ELEMENT_SIZE, 8);
            }
            ptr = next_buf;
            cap = next_cap;
            *(base as *mut *mut PhoenixAnyElement) = ptr;
            *tag_ptr = cap;
        }
        *ptr.add(len) = child;
        *(base.add(8) as *mut usize) = len + 1;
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
        visual.background = Some(ColorValue::Rgba(88, 101, 242, 48));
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
        guard.retain(|existing| existing.id != item.id);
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
        let map: FxHashMap<NodeId, &UiNode> = nodes.iter().map(|n| (n.id, n)).collect();
        self.materialize_node_with_host(host, &map, root_id, tokens, 0)
    }

    fn materialize_node_with_host(
        &self,
        host: &dyn PhoenixHostOps,
        map: &FxHashMap<NodeId, &UiNode>,
        node_id: NodeId,
        tokens: &ManaThemeTokens,
        depth: usize,
    ) -> Result<PhoenixAnyElement, GpuiError> {
        if depth > 64 {
            return Err(GpuiError::Slot("VNode tree exceeded max depth 64".to_owned()));
        }
        let node = map
            .get(&node_id)
            .copied()
            .ok_or_else(|| GpuiError::Slot(format!("missing UiNode {node_id}")))?;

        let mut div_buf = [0u8; PHOENIX_DIV_SIZE];
        host.gpui_div_new(&mut div_buf);

        let vnode_id = if let Some(cid) = node.classes.iter().find(|c| c.starts_with("sunrise-")) {
            cid.clone()
        } else if let Some(handler) = node.on_click {
            format!("sunrise-click-{handler}")
        } else {
            format!("sunrise-vnode-{}", node.id)
        };
        host.gpui_div_set_id_str(&mut div_buf, &vnode_id);

        let (taffy, visual) = style_props_to_patches(&node.style, &node.widget_type);
        let inter_ptr = unsafe { *(div_buf.as_ptr().add(8) as *const *mut u8) };
        if !inter_ptr.is_null() {
            let style_ptr = unsafe {
                *(inter_ptr.add(host.interactivity_style_ptr_offset()) as *const *mut u8)
            };
            if !style_ptr.is_null() {
                let style_slice =
                    unsafe { std::slice::from_raw_parts_mut(style_ptr, STYLE_REFINEMENT_SIZE) };
                let patcher = self.style_patcher.read();
                let _ = patcher.patch_buffer(style_slice, &taffy, &visual, tokens, true);
                unsafe {
                    style_set_min_size_px(style_ptr, Some(0.0), None);
                    if node.on_click.is_some() || node.on_change.is_some() {
                        style_set_cursor_pointer(style_ptr);
                    }
                    match &node.widget_type {
                        WidgetType::Button { variant, disabled, .. } => {
                            style_set_flex(style_ptr, 0, Some(ALIGN_ITEMS_CENTER), Some(JUSTIFY_CONTENT_CENTER));
                            if node.style.padding.is_none() {
                                style_set_padding(style_ptr, 7.0, 14.0, 7.0, 14.0);
                            }
                            if node.style.radius.is_none() {
                                style_set_radius(style_ptr, 8.0);
                            }
                            if node.style.bg.is_none() {
                                let bg = match variant.as_str() {
                                    "primary" => [0x58, 0x65, 0xF2, 0xFF],
                                    "danger" => [0xDA, 0x37, 0x3C, 0xFF],
                                    _ => [0x97, 0x97, 0x9F, 0x1F],
                                };
                                style_set_bg_rgba(style_ptr, bg);
                            }
                            if node.style.fg.is_none() {
                                style_set_text(style_ptr, 13.0, 600.0, [0xFF, 0xFF, 0xFF, 0xFF], Some(18.0));
                            }
                            if *disabled {
                                *(style_ptr.add(STYLE_OPACITY_OFFSET) as *mut u32) = 1u32;
                                *(style_ptr.add(STYLE_OPACITY_OFFSET + 4) as *mut u32) = 0.5f32.to_bits();
                            }
                        }
                        WidgetType::Toggle(checked) => {
                            style_set_flex(style_ptr, 0, Some(ALIGN_ITEMS_CENTER), None);
                            style_set_size_px(style_ptr, Some(44.0), Some(24.0));
                            style_set_min_size_px(style_ptr, Some(44.0), Some(24.0));
                            style_set_radius(style_ptr, 12.0);
                            style_set_padding(style_ptr, 4.0, 4.0, 4.0, if *checked { 24.0 } else { 4.0 });
                            style_set_bg_rgba(
                                style_ptr,
                                if *checked {
                                    [0x3D, 0x9E, 0x60, 0xFF]
                                } else {
                                    [0x00, 0x00, 0x00, 0x2E]
                                },
                            );
                            style_set_border(
                                style_ptr,
                                1.0,
                                if *checked {
                                    [0x3D, 0x9E, 0x60, 0x80]
                                } else {
                                    [0x97, 0x97, 0x9F, 0x44]
                                },
                            );
                            style_set_cursor_pointer(style_ptr);
                        }
                        WidgetType::Select { .. } => {
                            style_set_flex(style_ptr, 0, Some(ALIGN_ITEMS_CENTER), Some(JUSTIFY_CONTENT_SPACE_BETWEEN));
                            style_set_gap(style_ptr, 8.0, 0.0);
                            if node.style.padding.is_none() {
                                style_set_padding(style_ptr, 7.0, 12.0, 7.0, 12.0);
                            }
                            if node.style.radius.is_none() {
                                style_set_radius(style_ptr, 8.0);
                            }
                            if node.style.bg.is_none() {
                                style_set_bg_rgba(style_ptr, [0x00, 0x00, 0x00, 0x1F]);
                            }
                            style_set_border(style_ptr, 1.0, [0x97, 0x97, 0x9F, 0x33]);
                            style_set_cursor_pointer(style_ptr);
                        }
                        WidgetType::Input { .. } => {
                            style_set_flex(style_ptr, 0, Some(ALIGN_ITEMS_CENTER), None);
                            if node.style.padding.is_none() {
                                style_set_padding(style_ptr, 7.0, 10.0, 7.0, 10.0);
                            }
                            if node.style.radius.is_none() {
                                style_set_radius(style_ptr, 8.0);
                            }
                            if node.style.bg.is_none() {
                                style_set_bg_rgba(style_ptr, [0x00, 0x00, 0x00, 0x1F]);
                            }
                            style_set_border(style_ptr, 1.0, [0x97, 0x97, 0x9F, 0x33]);
                        }
                        WidgetType::Slider { .. } => {
                            style_set_flex(style_ptr, 0, Some(ALIGN_ITEMS_CENTER), None);
                            style_set_gap(style_ptr, 10.0, 0.0);
                            style_set_w_full(style_ptr);
                        }
                        WidgetType::Divider => {
                            style_set_w_full(style_ptr);
                            style_set_size_px(style_ptr, None, Some(1.0));
                            style_set_bg_rgba(style_ptr, [0x97, 0x97, 0x9F, 0x1F]);
                        }
                        WidgetType::CodeBlock { .. } => {
                            style_set_flex(style_ptr, 1, Some(ALIGN_ITEMS_START), None);
                            style_set_w_full(style_ptr);
                            style_set_padding(style_ptr, 10.0, 12.0, 10.0, 12.0);
                            style_set_bg_rgba(style_ptr, [0x11, 0x12, 0x14, 0xCC]);
                            style_set_border(style_ptr, 1.0, [0x97, 0x97, 0x9F, 0x26]);
                            style_set_radius(style_ptr, 8.0);
                        }
                        WidgetType::Badge(_) => {
                            style_set_flex(style_ptr, 0, Some(ALIGN_ITEMS_CENTER), Some(JUSTIFY_CONTENT_CENTER));
                            if node.style.padding.is_none() {
                                style_set_padding(style_ptr, 2.0, 8.0, 2.0, 8.0);
                            }
                            if node.style.radius.is_none() {
                                style_set_radius(style_ptr, 9999.0);
                            }
                        }
                        _ => {}
                    }
                }
            }
        }

        match &node.widget_type {
            WidgetType::Text(t) | WidgetType::Badge(t) => {
                host.gpui_div_set_text(&mut div_buf, t);
                if let Some(text_elem) = host.gpui_shared_string_into_any(t) {
                    push_child_into_phoenix_div(host, &mut div_buf, text_elem)?;
                }
            }
            WidgetType::Button { label, .. } => {
                host.gpui_div_set_text(&mut div_buf, label);
                if let Some(text_elem) = host.gpui_shared_string_into_any(label) {
                    push_child_into_phoenix_div(host, &mut div_buf, text_elem)?;
                }
            }
            WidgetType::Toggle(_) => {
                let mut thumb = [0u8; PHOENIX_DIV_SIZE];
                host.gpui_div_new(&mut thumb);
                if let Some(tsp) = unsafe { div_style_ptr(host, &mut thumb) } {
                    unsafe {
                        style_set_size_px(tsp, Some(16.0), Some(16.0));
                        style_set_radius(tsp, 8.0);
                        style_set_bg_rgba(tsp, [0xFF, 0xFF, 0xFF, 0xFF]);
                    }
                }
                let thumb_any = host.gpui_div_into_any(&mut thumb);
                if thumb_any.is_valid() {
                    push_child_into_phoenix_div(host, &mut div_buf, thumb_any)?;
                }
            }
            WidgetType::Select { selected, options } => {
                let label = options
                    .iter()
                    .find(|(v, _)| v == selected)
                    .map(|(_, l)| l.as_str())
                    .unwrap_or(selected.as_str());
                if let Some(lbl) = build_styled_text_div(
                    host,
                    label,
                    13.0,
                    500.0,
                    [0xF3, 0xF3, 0xF4, 0xFF],
                    Some(18.0),
                ) {
                    push_child_into_phoenix_div(host, &mut div_buf, lbl)?;
                }
                if let Some(chev) = host.gpui_svg_into_any(
                    "icons/ChevronSmallDown.svg",
                    13.0,
                    crate::seams::srgba_to_hsla([0xC5, 0xC6, 0xCA, 0xFF]),
                ) {
                    push_child_into_phoenix_div(host, &mut div_buf, chev)?;
                }
            }
            WidgetType::Input { value, placeholder, password } => {
                let shown = if value.is_empty() {
                    placeholder.clone()
                } else if *password {
                    "\u{2022}".repeat(value.chars().count())
                } else {
                    value.clone()
                };
                let color = if value.is_empty() {
                    [0xA4, 0xA5, 0xAB, 0xFF]
                } else {
                    [0xF3, 0xF3, 0xF4, 0xFF]
                };
                if let Some(lbl) = build_styled_text_div(
                    host,
                    &shown,
                    13.0,
                    400.0,
                    color,
                    Some(18.0),
                ) {
                    push_child_into_phoenix_div(host, &mut div_buf, lbl)?;
                }
            }
            WidgetType::Slider { value, min, max, .. } => {
                let span = (max - min).max(0.0001);
                let pct = ((*value - *min) / span).clamp(0.0, 1.0);
                let mut track = [0u8; PHOENIX_DIV_SIZE];
                host.gpui_div_new(&mut track);
                if let Some(tsp) = unsafe { div_style_ptr(host, &mut track) } {
                    unsafe {
                        style_set_flex(tsp, 0, Some(ALIGN_ITEMS_CENTER), None);
                        style_set_size_px(tsp, Some(160.0), Some(6.0));
                        style_set_radius(tsp, 3.0);
                        style_set_bg_rgba(tsp, [0x97, 0x97, 0x9F, 0x33]);
                    }
                }
                let mut fill = [0u8; PHOENIX_DIV_SIZE];
                host.gpui_div_new(&mut fill);
                if let Some(fsp) = unsafe { div_style_ptr(host, &mut fill) } {
                    unsafe {
                        style_set_size_px(fsp, Some((160.0 * pct).max(4.0)), Some(6.0));
                        style_set_radius(fsp, 3.0);
                        style_set_bg_rgba(fsp, [0x58, 0x65, 0xF2, 0xFF]);
                    }
                }
                let fill_any = host.gpui_div_into_any(&mut fill);
                if fill_any.is_valid() {
                    let _ = push_child_into_phoenix_div(host, &mut track, fill_any);
                }
                let track_any = host.gpui_div_into_any(&mut track);
                if track_any.is_valid() {
                    push_child_into_phoenix_div(host, &mut div_buf, track_any)?;
                }
                if let Some(val_lbl) = build_styled_text_div(
                    host,
                    &format!("{value:.1}"),
                    12.0,
                    500.0,
                    [0xC5, 0xC6, 0xCA, 0xFF],
                    Some(16.0),
                ) {
                    push_child_into_phoenix_div(host, &mut div_buf, val_lbl)?;
                }
            }
            WidgetType::Icon(name) => {
                let path = if name.contains('/') || name.ends_with(".svg") {
                    name.clone()
                } else {
                    format!("icons/{name}.svg")
                };
                if let Some(svg) = host.gpui_svg_into_any(
                    &path,
                    node.style.width.unwrap_or(16.0),
                    crate::seams::srgba_to_hsla([0xDB, 0xDE, 0xE1, 0xFF]),
                ) {
                    push_child_into_phoenix_div(host, &mut div_buf, svg)?;
                }
            }
            WidgetType::CodeBlock { code, .. } => {
                if let Some(code_lbl) = build_wrapped_text_div(
                    host,
                    code,
                    12.0,
                    400.0,
                    [0xDB, 0xDE, 0xE1, 0xFF],
                    Some(17.0),
                ) {
                    push_child_into_phoenix_div(host, &mut div_buf, code_lbl)?;
                }
            }
            _ => {}
        }

        for &child_id in &node.children {
            let child_any = self.materialize_node_with_host(host, map, child_id, tokens, depth + 1)?;
            push_child_into_phoenix_div(host, &mut div_buf, child_any)?;
        }

        let any_elem = host.gpui_div_into_any(&mut div_buf);
        self.materialized_count.fetch_add(1, Ordering::Relaxed);
        Ok(any_elem)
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
                let _ = mat.splice_leyline_menu_descriptor(&mut copy, SunriseCaps::LEYLINE_MENUS);
            }
        }
    }
    let orig_raw = ORIG_LEYLINE_MENU_COPY.load(Ordering::Acquire);
    if !orig_raw.is_null() {
        let orig: FnLeylineMenuCopy = unsafe { std::mem::transmute(orig_raw) };
        return unsafe { orig(out_any, desc_ptr) };
    }
    out_any
}
