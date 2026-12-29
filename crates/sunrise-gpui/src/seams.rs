use parking_lot::RwLock;
use std::cell::Cell;
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use sunrise_abi::{
    A11yMeta, AlignValue, ColorValue, DisplayValue, FlexDir, JustifyValue, LengthValue,
    LocatorTable, OverflowValue, PositionValue, StyleOffsetMap, SunriseCaps, TaffyPatch,
    VisualStylePatch,
};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::InvalidateRect;

use crate::dcomp::ClipRectF;
use crate::error::GpuiError;
use crate::scope_tree::{PHOENIX_TAFFY_DISPLAY_NONE_BYTE, ScopeTree};
use crate::zoom::{zoom, zoomed_line_with, zoomed_with};
pub use crate::theme_tokens::{ColorToken, ManaThemeTokens, parse_css_rgba_token};

pub type FnManaCxTheme = unsafe extern "C" fn(*mut u8) -> *mut u8;
pub type FnManaPalettePool =
    unsafe extern "C" fn(*mut u8, *mut u8, *const u8, *mut c_void) -> *mut u8;

static GLOBAL_SEAM_COORDINATOR: OnceLock<Arc<SeamCoordinator>> = OnceLock::new();
static ORIG_MANA_CX_THEME: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_MANA_PALETTE_80: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_MANA_PALETTE_64: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static LATEST_GPUI_APP_PTR: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static SEAM1_PATCH_ACTIVE: AtomicBool = AtomicBool::new(false);

pub fn set_seam1_patch_active(active: bool) {
    SEAM1_PATCH_ACTIVE.store(active, Ordering::Release);
}

pub fn is_seam1_patch_active() -> bool {
    SEAM1_PATCH_ACTIVE.load(Ordering::Relaxed)
}

pub const STYLE_REFINEMENT_SIZE: usize = 640;
pub const MAX_STYLE_REFINEMENT_SIZE: usize = 2048;
pub const INTERACTIVITY_STYLE_PTR_OFFSET: usize = 0x448;
pub const MANA_PALETTE_STRUCT_SIZE: usize = 3012;
pub const MANA_PALETTE_POOL_80_STRIDE: usize = 80;
pub const MANA_PALETTE_POOL_64_STRIDE: usize = 64;
pub const TAFFY_SLOTMAP_NODE_STRIDE: usize = 1144;
pub const TAFFY_NODE_CACHE_DIRTY_OFFSET: usize = 386;
pub const TAFFY_NODE_DISPLAY_OFFSET: usize = 547;
pub const TAFFY_NODE_GENERATION_OFFSET: usize = 1136;
pub const A11Y_NODE_STRIDE: usize = 192;
pub const A11Y_NODE_INTERACTION_OFFSET: usize = 128;
pub const A11Y_NODE_STATE_OFFSET: usize = 136;
pub const A11Y_NODE_ROLE_OFFSET: usize = 140;
pub const A11Y_STATE_MODAL_BIT: u32 = 1 << 0;
pub const A11Y_STATE_READONLY_BIT: u32 = 1 << 1;
pub const A11Y_STATE_DISABLED_BIT: u32 = 1 << 4;
pub const A11Y_STATE_CHECKED_BIT: u32 = 1 << 5;

pub type FnTaffyMarkDirty = unsafe extern "C" fn(*mut u8, *mut u8, u64) -> i64;
pub type FnInvalidateViews = unsafe extern "C" fn(*mut u8);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoxModelOwner {
    Seam2StyleRefinement,
    Seam3TaffyEngine,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct ManaPalettePoolEntry80 {
    pub hash_key: u64,
    pub arc_palette_ptr: *mut u8,
    pub saturation_bps: u32,
    pub theme_mode: u32,
    pub lru_stamp: u64,
    pub reserved: [u8; 48],
}

const _: () = assert!(std::mem::size_of::<ManaPalettePoolEntry80>() == MANA_PALETTE_POOL_80_STRIDE);

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct ManaPalettePoolEntry64 {
    pub hash_key: u64,
    pub arc_palette_ptr: *mut u8,
    pub saturation_bps: u32,
    pub theme_mode: u32,
    pub lru_stamp: u64,
    pub reserved: [u8; 32],
}

const _: () = assert!(std::mem::size_of::<ManaPalettePoolEntry64>() == MANA_PALETTE_POOL_64_STRIDE);

#[derive(Debug, Default)]
pub struct ManaPalettePoolState {
    pub pool_80_flushes: u64,
    pub pool_64_flushes: u64,
    pub patched_palettes: u64,
}

pub fn flush_mana_palette_pool_80(entries: &mut Vec<ManaPalettePoolEntry80>) -> usize {
    let count = entries.len();
    entries.clear();
    count
}

pub fn flush_mana_palette_pool_64(entries: &mut Vec<ManaPalettePoolEntry64>) -> usize {
    let count = entries.len();
    entries.clear();
    count
}

pub fn patch_mana_palette_buffer(
    palette_buf: &mut [u8],
    tokens: &ManaThemeTokens,
    token_offsets: &BTreeMap<String, usize>,
) -> usize {
    if palette_buf.len() < MANA_PALETTE_STRUCT_SIZE {
        return 0;
    }
    let mut patched = 0usize;
    for (token_name, &offset) in token_offsets {
        if offset + 16 > palette_buf.len() {
            continue;
        }
        if let Some(rgba) = tokens.resolve_color(&ColorValue::Token(token_name.clone())) {
            let mut hsla = srgba_to_hsla(rgba);
            if let Some(root_alpha) = tokens.translucent_root_alpha {
                if token_name.contains("background") {
                    hsla[3] = hsla[3].min(root_alpha.clamp(0.0, 1.0));
                }
            }
            for (i, comp) in hsla.iter().enumerate() {
                let bytes = comp.to_le_bytes();
                palette_buf[offset + i * 4..offset + (i + 1) * 4].copy_from_slice(&bytes);
            }
            patched += 1;
        }
    }
    patched
}

pub fn srgba_to_hsla(rgba: [u8; 4]) -> [f32; 4] {
    let r = rgba[0] as f32 / 255.0;
    let g = rgba[1] as f32 / 255.0;
    let b = rgba[2] as f32 / 255.0;
    let a = rgba[3] as f32 / 255.0;

    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) * 0.5;
    let delta = max - min;

    if delta <= 1e-6 {
        return [0.0, 0.0, l, a];
    }

    let s = if l > 0.5 {
        delta / (2.0 - max - min)
    } else {
        delta / (max + min)
    };

    let mut h = if (max - r).abs() <= 1e-6 {
        (g - b) / delta + if g < b { 6.0 } else { 0.0 }
    } else if (max - g).abs() <= 1e-6 {
        (b - r) / delta + 2.0
    } else {
        (r - g) / delta + 4.0
    };
    h /= 6.0;
    [h.clamp(0.0, 1.0), s.clamp(0.0, 1.0), l.clamp(0.0, 1.0), a]
}

pub fn canonical_phoenix_style_map() -> StyleOffsetMap {
    let mut fields = BTreeMap::new();
    fields.insert("text".to_owned(), 0);
    fields.insert("box_shadow".to_owned(), 208);
    fields.insert("aspect_ratio".to_owned(), 232);
    fields.insert("flex_grow".to_owned(), 240);
    fields.insert("flex_shrink".to_owned(), 248);
    fields.insert("opacity".to_owned(), 256);
    fields.insert("scrollbar_width".to_owned(), 264);
    fields.insert("border_widths".to_owned(), 272);
    fields.insert("corner_radii".to_owned(), 304);
    fields.insert("background".to_owned(), 336);
    fields.insert("padding".to_owned(), 408);
    fields.insert("gap".to_owned(), 440);
    fields.insert("inset".to_owned(), 456);
    fields.insert("size".to_owned(), 488);
    fields.insert("min_size".to_owned(), 504);
    fields.insert("max_size".to_owned(), 520);
    fields.insert("margin".to_owned(), 536);
    fields.insert("flex_basis".to_owned(), 568);
    fields.insert("border_color".to_owned(), 592);
    fields.insert("overflow".to_owned(), 624);
    fields.insert("visibility".to_owned(), 626);
    fields.insert("allow_concurrent_scroll".to_owned(), 627);
    fields.insert("restrict_scroll_to_axis".to_owned(), 628);
    fields.insert("position".to_owned(), 629);
    fields.insert("flex_wrap".to_owned(), 630);
    fields.insert("display".to_owned(), 631);
    fields.insert("flex_direction".to_owned(), 632);
    fields.insert("align_items".to_owned(), 633);
    fields.insert("align_self".to_owned(), 634);
    fields.insert("align_content".to_owned(), 635);
    fields.insert("justify_content".to_owned(), 636);
    fields.insert("mouse_cursor".to_owned(), 637);

    let mut text_fields = BTreeMap::new();
    text_fields.insert("line_clamp".to_owned(), 0);
    text_fields.insert("text_overflow".to_owned(), 16);
    text_fields.insert("font_weight".to_owned(), 48);
    text_fields.insert("font_size".to_owned(), 56);
    text_fields.insert("strikethrough".to_owned(), 64);
    text_fields.insert("line_height".to_owned(), 88);
    text_fields.insert("font_family".to_owned(), 96);
    text_fields.insert("font_features".to_owned(), 120);
    text_fields.insert("font_fallbacks".to_owned(), 128);
    text_fields.insert("color".to_owned(), 136);
    text_fields.insert("background_color".to_owned(), 156);
    text_fields.insert("underline".to_owned(), 176);
    text_fields.insert("font_style".to_owned(), 204);
    text_fields.insert("white_space".to_owned(), 205);
    text_fields.insert("text_align".to_owned(), 206);

    StyleOffsetMap {
        struct_size: STYLE_REFINEMENT_SIZE,
        interactivity_style_ptr_offset: INTERACTIVITY_STYLE_PTR_OFFSET,
        fields,
        text_struct_size: 208,
        text_fields,
    }
}

pub fn encode_gpui_length(value: LengthValue) -> u64 {
    encode_gpui_length_with_zoom(value, zoom())
}

fn encode_gpui_length_with_zoom(value: LengthValue, scale: f32) -> u64 {
    match value {
        LengthValue::Auto => 0xFFFF_FFFF_FFFF_FFFEu64,
        LengthValue::Px(px) => encode_px(zoomed_with(px, scale)),
        LengthValue::Percent(pct) => (((pct / 100.0).to_bits() as u64) << 32) | 2u64,
        LengthValue::Calc { percent, px } => {
            if percent.abs() > 1e-4 {
                (((percent / 100.0).to_bits() as u64) << 32) | 2u64
            } else {
                encode_px(zoomed_with(px, scale))
            }
        }
    }
}

fn encode_px(px: f32) -> u64 {
    u64::from(px.to_bits()) << 32
}

#[derive(Debug, Clone, Default)]
pub struct StyleExtraPatch {
    pub flex_basis: Option<LengthValue>,
    pub flex_wrap: Option<bool>,
    /// Puts the first child at the far end of a row or column.
    pub flex_reverse: bool,
    pub mouse_cursor: Option<u8>,
    pub border_widths_opt: Option<[Option<f32>; 4]>,
    pub max_width_relative_one: bool,
    pub clear_max_width: bool,
    pub text_bg_color: Option<ColorValue>,
    pub underline: bool,
    pub strikethrough: bool,
    /// Keeps the text on one line, however little room it has.
    pub nowrap: bool,
    /// Keeps the text on one line and ends it with an ellipsis if it does not fit.
    pub truncate: bool,
    /// Wraps the text over at most this many lines, then ends it with an ellipsis.
    pub max_lines: Option<u32>,
}

const WHITE_SPACE_NOWRAP: u8 = 1;
const FLEX_ROW_REVERSE: u8 = 2;
const FLEX_COLUMN_REVERSE: u8 = 3;

#[derive(Debug, Clone, Copy)]
struct ResolvedStyleOffsets {
    background: Option<usize>,
    border_color: Option<usize>,
    opacity: Option<usize>,
    corner_radii: Option<usize>,
    border_widths: Option<usize>,
    visibility: Option<usize>,
    display: Option<usize>,
    position: Option<usize>,
    overflow: Option<usize>,
    flex_direction: Option<usize>,
    gap: Option<usize>,
    flex_grow: Option<usize>,
    flex_shrink: Option<usize>,
    align_items: Option<usize>,
    justify_content: Option<usize>,
    aspect_ratio: Option<usize>,
    scrollbar_width: Option<usize>,
    padding: Option<usize>,
    margin: Option<usize>,
    inset: Option<usize>,
    size: Option<usize>,
    min_size: Option<usize>,
    max_size: Option<usize>,
    flex_basis: Option<usize>,
    flex_wrap: Option<usize>,
    mouse_cursor: Option<usize>,
    text_color: Option<usize>,
    text_font_size: Option<usize>,
    text_font_weight: Option<usize>,
    text_line_height: Option<usize>,
    text_font_family: Option<usize>,
    text_background_color: Option<usize>,
    text_strikethrough: Option<usize>,
    text_overflow: Option<usize>,
    text_white_space: Option<usize>,
    text_line_clamp: Option<usize>,
    text_underline: Option<usize>,
}

fn resolve_text_field_abs(map: &StyleOffsetMap, name: &str) -> Option<usize> {
    let base = map.field("text").unwrap_or(0);
    if let Some(rel) = map.text_field(name) {
        return Some(base + rel);
    }
    match name {
        "font_weight" => map.field("font_weight").or(Some(base + 0x30)),
        "font_size" => map.field("font_size").or(Some(base + 0x38)),
        "strikethrough" => map.field("strikethrough").or(Some(base + 0x40)),
        "line_height" => map.field("line_height").or(Some(base + 0x58)),
        "font_family" => map.field("font_family").or(Some(base + 0x60)),
        "color" => map
            .field("text_color")
            .or_else(|| map.field("color"))
            .or(Some(base + 0x88)),
        "background_color" => map.field("background_color").or(Some(base + 0x9C)),
        "underline" => map.field("underline").or(Some(base + 0xB0)),
        _ => None,
    }
}

impl ResolvedStyleOffsets {
    fn from_map(map: &StyleOffsetMap) -> Self {
        Self {
            background: map.field("background"),
            border_color: map.field("border_color"),
            opacity: map.field("opacity"),
            corner_radii: map.field("corner_radii"),
            border_widths: map.field("border_widths"),
            visibility: map.field("visibility"),
            display: map.field("display"),
            position: map.field("position"),
            overflow: map.field("overflow"),
            flex_direction: map.field("flex_direction"),
            gap: map.field("gap"),
            flex_grow: map.field("flex_grow"),
            flex_shrink: map.field("flex_shrink"),
            align_items: map.field("align_items"),
            justify_content: map.field("justify_content"),
            aspect_ratio: map.field("aspect_ratio"),
            scrollbar_width: map.field("scrollbar_width"),
            padding: map.field("padding"),
            margin: map.field("margin"),
            inset: map.field("inset"),
            size: map.field("size"),
            min_size: map.field("min_size"),
            max_size: map.field("max_size"),
            flex_basis: map.field("flex_basis"),
            flex_wrap: map.field("flex_wrap"),
            mouse_cursor: map.field("mouse_cursor"),
            text_color: resolve_text_field_abs(map, "color"),
            text_font_size: resolve_text_field_abs(map, "font_size"),
            text_font_weight: resolve_text_field_abs(map, "font_weight"),
            text_line_height: resolve_text_field_abs(map, "line_height"),
            text_font_family: resolve_text_field_abs(map, "font_family"),
            text_background_color: resolve_text_field_abs(map, "background_color"),
            text_strikethrough: resolve_text_field_abs(map, "strikethrough"),
            text_overflow: resolve_text_field_abs(map, "text_overflow"),
            text_white_space: resolve_text_field_abs(map, "white_space"),
            text_line_clamp: resolve_text_field_abs(map, "line_clamp"),
            text_underline: resolve_text_field_abs(map, "underline"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct StyleRefinementPatcher {
    map: StyleOffsetMap,
    offsets: ResolvedStyleOffsets,
    valid: bool,
}

impl StyleRefinementPatcher {
    pub fn from_map(map: StyleOffsetMap) -> Result<Self, GpuiError> {
        if map.struct_size == 0 || map.struct_size > MAX_STYLE_REFINEMENT_SIZE {
            return Err(GpuiError::InvalidStyleMap(format!(
                "unexpected StyleRefinement struct_size {}, expected 1..={}",
                map.struct_size, MAX_STYLE_REFINEMENT_SIZE
            )));
        }
        if !map.validate_bounds() {
            return Err(GpuiError::InvalidStyleMap(
                "field offset out of StyleRefinement bounds".to_owned(),
            ));
        }
        let non_overlap = map.validate_non_overlapping(&[
            ("background", 72),
            ("aspect_ratio", 8),
            ("flex_grow", 8),
            ("flex_shrink", 8),
            ("flex_basis", 8),
            ("opacity", 8),
            ("scrollbar_width", 8),
            ("border_widths", 32),
            ("corner_radii", 32),
            ("padding", 32),
            ("gap", 16),
            ("inset", 32),
            ("size", 16),
            ("min_size", 16),
            ("max_size", 16),
            ("margin", 32),
            ("border_color", 20),
            ("overflow", 2),
            ("visibility", 1),
            ("position", 1),
            ("flex_wrap", 1),
            ("display", 1),
            ("flex_direction", 1),
            ("align_items", 1),
            ("justify_content", 1),
            ("mouse_cursor", 1),
        ]);
        if !non_overlap {
            return Err(GpuiError::InvalidStyleMap(
                "overlapping StyleRefinement fields detected".to_owned(),
            ));
        }
        if map.text_struct_size > 0 && !map.validate_text_bounds() {
            return Err(GpuiError::InvalidStyleMap(
                "text field offset out of TextStyleRefinement bounds".to_owned(),
            ));
        }
        let offsets = ResolvedStyleOffsets::from_map(&map);
        Ok(Self {
            map,
            offsets,
            valid: true,
        })
    }

    pub fn canonical() -> Self {
        Self::from_map(canonical_phoenix_style_map()).expect("canonical 640B style map is valid")
    }

    pub fn is_valid(&self) -> bool {
        self.valid
    }

    pub fn struct_size(&self) -> usize {
        self.map.struct_size
    }

    pub fn map(&self) -> &StyleOffsetMap {
        &self.map
    }

    pub fn text_field_abs(&self, name: &str) -> Option<usize> {
        resolve_text_field_abs(&self.map, name)
    }

    pub fn resolve_box_model_owner(&self, caps: SunriseCaps) -> BoxModelOwner {
        if self.valid && caps.contains(SunriseCaps::GPUI_STYLE_PATCH) {
            BoxModelOwner::Seam2StyleRefinement
        } else {
            BoxModelOwner::Seam3TaffyEngine
        }
    }

    pub unsafe fn style_ptr_from_interactivity(&self, interactivity_ptr: *mut u8) -> *mut u8 {
        if interactivity_ptr.is_null() {
            return std::ptr::null_mut();
        }
        unsafe { *(interactivity_ptr.add(self.map.interactivity_style_ptr_offset) as *const *mut u8) }
    }

    pub fn patch_buffer(
        &self,
        buf: &mut [u8],
        taffy: &TaffyPatch,
        visual: &VisualStylePatch,
        tokens: &ManaThemeTokens,
        apply_box_model: bool,
    ) -> Result<usize, GpuiError> {
        if !self.valid || buf.len() < self.map.struct_size {
            return Err(GpuiError::InvalidStyleMap(
                "buffer too small for StyleRefinement".to_owned(),
            ));
        }
        let scale = zoom();
        Ok(self.patch_buffer_with_zoom(buf, taffy, visual, tokens, apply_box_model, scale))
    }

    fn patch_buffer_with_zoom(
        &self,
        buf: &mut [u8],
        taffy: &TaffyPatch,
        visual: &VisualStylePatch,
        tokens: &ManaThemeTokens,
        apply_box_model: bool,
        scale: f32,
    ) -> usize {
        let offsets = &self.offsets;
        let mut writes = 0usize;

        if let Some(bg) = &visual.background {
            if let (Some(off), Some(rgba)) = (offsets.background, tokens.resolve_color(bg)) {
                if off + 72 <= buf.len() {
                    let hsla = srgba_to_hsla(rgba);
                    write_u32_le(buf, off, 0);
                    write_u32_le(buf, off + 4, 0);
                    for (i, c) in hsla.iter().enumerate() {
                        write_f32_le(buf, off + 8 + i * 4, *c);
                    }
                    buf[off + 24..off + 72].fill(0);
                    writes += 1;
                }
            }
        }

        if let Some(border_col) = &visual.border_color {
            if let (Some(off), Some(rgba)) =
                (offsets.border_color, tokens.resolve_color(border_col))
            {
                if off + 20 <= buf.len() {
                    let hsla = srgba_to_hsla(rgba);
                    write_u32_le(buf, off, 1);
                    for (i, c) in hsla.iter().enumerate() {
                        write_f32_le(buf, off + 4 + i * 4, *c);
                    }
                    writes += 1;
                }
            }
        }

        if let Some(text_col) = &visual.text_color {
            if let (Some(off), Some(rgba)) = (offsets.text_color, tokens.resolve_color(text_col)) {
                if off + 20 <= buf.len() {
                    let hsla = srgba_to_hsla(rgba);
                    write_u32_le(buf, off, 1);
                    for (i, c) in hsla.iter().enumerate() {
                        write_f32_le(buf, off + 4 + i * 4, *c);
                    }
                    writes += 1;
                }
            }
        }

        if let Some(fs) = visual.font_size {
            if let Some(off) = offsets.text_font_size {
                if off + 8 <= buf.len() {
                    write_u64_le(buf, off, encode_px(zoomed_with(fs, scale)));
                    writes += 1;
                }
            }
        }

        if let Some(fw) = visual.font_weight {
            if let Some(off) = offsets.text_font_weight {
                if off + 8 <= buf.len() {
                    write_u32_le(buf, off, 1);
                    write_f32_le(buf, off + 4, fw as f32);
                    writes += 1;
                }
            }
        }

        if let Some(lh) = visual.line_height {
            if let Some(off) = offsets.text_line_height {
                if off + 8 <= buf.len() {
                    write_u64_le(buf, off, encode_px(zoomed_with(lh, scale)));
                    writes += 1;
                }
            }
        }

        if let Some(ref fam) = visual.font_family {
            if let Some(off) = offsets.text_font_family {
                if off + 24 <= buf.len() {
                    let ss = crate::settings_shell::make_shared_string_24_static(fam);
                    buf[off..off + 24].copy_from_slice(&ss);
                    writes += 1;
                }
            }
        }

        if let Some(opacity) = visual.opacity {
            if let Some(off) = offsets.opacity {
                if off + 8 <= buf.len() {
                    write_u32_le(buf, off, 1);
                    write_f32_le(buf, off + 4, opacity.clamp(0.0, 1.0));
                    writes += 1;
                }
            }
        }

        if let Some(radii) = visual.corner_radii {
            if let Some(off) = offsets.corner_radii {
                if off + 32 <= buf.len() {
                    write_u64_le(
                        buf,
                        off,
                        encode_gpui_length_with_zoom(LengthValue::Px(radii.top), scale),
                    );
                    write_u64_le(
                        buf,
                        off + 8,
                        encode_gpui_length_with_zoom(LengthValue::Px(radii.right), scale),
                    );
                    write_u64_le(
                        buf,
                        off + 16,
                        encode_gpui_length_with_zoom(LengthValue::Px(radii.bottom), scale),
                    );
                    write_u64_le(
                        buf,
                        off + 24,
                        encode_gpui_length_with_zoom(LengthValue::Px(radii.left), scale),
                    );
                    writes += 1;
                }
            }
        }

        if let Some(borders) = visual.border_widths {
            if let Some(off) = offsets.border_widths {
                if off + 32 <= buf.len() {
                    let sides = [borders.top, borders.right, borders.bottom, borders.left];
                    for (idx, px) in sides.into_iter().enumerate() {
                        write_u64_le(buf, off + idx * 8, encode_px(zoomed_line_with(px, scale)));
                    }
                    writes += 1;
                }
            }
        }

        if let Some(hidden) = visual.visibility_hidden {
            if let Some(off) = offsets.visibility {
                buf[off] = if hidden { 1 } else { 0 };
                writes += 1;
            }
        }

        if apply_box_model {
            if let Some(display) = taffy.display {
                if let Some(off) = offsets.display {
                    buf[off] = match display {
                        DisplayValue::Block => 0,
                        DisplayValue::Flex => 1,
                        DisplayValue::Grid => 2,
                        DisplayValue::None => 3,
                    };
                    writes += 1;
                }
            }

            if let Some(pos) = taffy.position {
                if let Some(off) = offsets.position {
                    buf[off] = match pos {
                        PositionValue::Relative => 0,
                        PositionValue::Absolute => 1,
                    };
                    writes += 1;
                }
            }

            if taffy.overflow_x.is_some() || taffy.overflow_y.is_some() {
                if let Some(off) = offsets.overflow {
                    if off + 2 <= buf.len() {
                        if let Some(ox) = taffy.overflow_x {
                            buf[off] = encode_overflow(ox);
                            writes += 1;
                        }
                        if let Some(oy) = taffy.overflow_y {
                            buf[off + 1] = encode_overflow(oy);
                            writes += 1;
                        }
                    }
                }
            }

            if let Some(dir) = taffy.flex_direction {
                if let Some(off) = offsets.flex_direction {
                    buf[off] = match dir {
                        FlexDir::Row => 0,
                        FlexDir::Column => 1,
                    };
                    writes += 1;
                }
            }

            if taffy.gap_x.is_some() || taffy.gap_y.is_some() {
                if let Some(off) = offsets.gap {
                    writes += write_optional_size(buf, off, taffy.gap_x, taffy.gap_y, scale);
                }
            }

            if let Some(grow) = taffy.flex_grow {
                if let Some(off) = offsets.flex_grow {
                    if off + 8 <= buf.len() {
                        write_u32_le(buf, off, 1);
                        write_f32_le(buf, off + 4, grow);
                        writes += 1;
                    }
                }
            }

            if let Some(shrink) = taffy.flex_shrink {
                if let Some(off) = offsets.flex_shrink {
                    if off + 8 <= buf.len() {
                        write_u32_le(buf, off, 1);
                        write_f32_le(buf, off + 4, shrink);
                        writes += 1;
                    }
                }
            }

            if let Some(ai) = taffy.align_items {
                if let Some(off) = offsets.align_items {
                    if off < buf.len() {
                        buf[off] = encode_align(ai);
                        writes += 1;
                    }
                }
            }

            if let Some(jc) = taffy.justify_content {
                if let Some(off) = offsets.justify_content {
                    if off < buf.len() {
                        buf[off] = encode_justify(jc);
                        writes += 1;
                    }
                }
            }

            if let Some(aspect) = taffy.aspect_ratio {
                if let Some(off) = offsets.aspect_ratio {
                    if off + 8 <= buf.len() {
                        write_u32_le(buf, off, 1);
                        write_f32_le(buf, off + 4, aspect);
                        writes += 1;
                    }
                }
            }

            if let Some(sbw) = taffy.scrollbar_width {
                if let Some(off) = offsets.scrollbar_width {
                    if off + 8 <= buf.len() {
                        write_u64_le(
                            buf,
                            off,
                            encode_gpui_length_with_zoom(LengthValue::Px(sbw), scale),
                        );
                        writes += 1;
                    }
                }
            }

            if let Some(padding) = taffy.padding {
                if let Some(off) = offsets.padding {
                    writes += write_optional_edges(buf, off, padding, scale);
                }
            }

            if let Some(margin) = taffy.margin {
                if let Some(off) = offsets.margin {
                    writes += write_optional_edges(buf, off, margin, scale);
                }
            }

            if let Some(inset) = taffy.inset {
                if let Some(off) = offsets.inset {
                    writes += write_optional_edges(buf, off, inset, scale);
                }
            }

            if taffy.width.is_some() || taffy.height.is_some() {
                if let Some(off) = offsets.size {
                    writes += write_optional_size(buf, off, taffy.width, taffy.height, scale);
                }
            }

            if taffy.min_width.is_some() || taffy.min_height.is_some() {
                if let Some(off) = offsets.min_size {
                    writes +=
                        write_optional_size(buf, off, taffy.min_width, taffy.min_height, scale);
                }
            }

            if taffy.max_width.is_some() || taffy.max_height.is_some() {
                if let Some(off) = offsets.max_size {
                    writes +=
                        write_optional_size(buf, off, taffy.max_width, taffy.max_height, scale);
                }
            }
        }

        writes
    }

    pub fn patch_buffer_extended(
        &self,
        buf: &mut [u8],
        taffy: &TaffyPatch,
        visual: &VisualStylePatch,
        extra: &StyleExtraPatch,
        tokens: &ManaThemeTokens,
        apply_box_model: bool,
    ) -> Result<usize, GpuiError> {
        if !self.valid || buf.len() < self.map.struct_size {
            return Err(GpuiError::InvalidStyleMap(
                "buffer too small for StyleRefinement".to_owned(),
            ));
        }
        let scale = zoom();
        let offsets = &self.offsets;
        let mut writes =
            self.patch_buffer_with_zoom(buf, taffy, visual, tokens, apply_box_model, scale);
        if let Some(basis) = extra.flex_basis {
            if let Some(off) = offsets.flex_basis {
                if off + 8 <= buf.len() {
                    write_u64_le(buf, off, encode_gpui_length_with_zoom(basis, scale));
                    writes += 1;
                }
            }
        }
        if extra.flex_reverse {
            if let Some(off) = offsets.flex_direction {
                buf[off] = match taffy.flex_direction {
                    Some(FlexDir::Column) => FLEX_COLUMN_REVERSE,
                    _ => FLEX_ROW_REVERSE,
                };
                writes += 1;
            }
        }
        if let Some(wrap) = extra.flex_wrap {
            if let Some(off) = offsets.flex_wrap {
                if off < buf.len() {
                    buf[off] = if wrap { 1 } else { 0 };
                    writes += 1;
                }
            }
        }
        if let Some(cursor) = extra.mouse_cursor {
            if let Some(off) = offsets.mouse_cursor {
                if off < buf.len() {
                    buf[off] = cursor;
                    writes += 1;
                }
            }
        }
        if let Some(edges) = extra.border_widths_opt {
            if let Some(off) = offsets.border_widths {
                if off + 32 <= buf.len() {
                    for (idx, edge) in edges.iter().enumerate() {
                        if let Some(px) = edge {
                            if *px > 0.0 {
                                write_u64_le(
                                    buf,
                                    off + idx * 8,
                                    encode_px(zoomed_line_with(*px, scale)),
                                );
                                writes += 1;
                            }
                        }
                    }
                }
            }
        }
        if extra.clear_max_width {
            if let Some(off) = offsets.max_size {
                if off + 8 <= buf.len() {
                    write_u64_le(
                        buf,
                        off,
                        encode_gpui_length_with_zoom(LengthValue::Auto, scale),
                    );
                    writes += 1;
                }
            }
        } else if extra.max_width_relative_one {
            if let Some(off) = offsets.max_size {
                if off + 8 <= buf.len() {
                    write_u64_le(
                        buf,
                        off,
                        encode_gpui_length_with_zoom(LengthValue::Percent(100.0), scale),
                    );
                    writes += 1;
                }
            }
        }
        if let Some(ref bg) = extra.text_bg_color {
            if let (Some(off), Some(rgba)) = (offsets.text_background_color, tokens.resolve_color(bg))
            {
                if off + 20 <= buf.len() {
                    let hsla = srgba_to_hsla(rgba);
                    write_u32_le(buf, off, 1);
                    for (i, c) in hsla.iter().enumerate() {
                        write_f32_le(buf, off + 4 + i * 4, *c);
                    }
                    writes += 1;
                }
            }
        }
        if extra.strikethrough {
            if let Some(off) = offsets.text_strikethrough {
                if off + 4 <= buf.len() {
                    write_u32_le(buf, off, 1);
                    writes += 1;
                }
            }
        }
        if extra.truncate || extra.max_lines.is_some() {
            if let Some(off) = offsets.text_overflow {
                if off + 32 <= buf.len() {
                    write_u64_le(buf, off, 0);
                    let ellipsis = crate::settings_shell::make_shared_string_24_static("\u{2026}");
                    buf[off + 8..off + 32].copy_from_slice(&ellipsis);
                    writes += 1;
                }
            }
        }
        if extra.truncate || extra.nowrap {
            if let Some(off) = offsets.text_white_space {
                if off < buf.len() {
                    buf[off] = WHITE_SPACE_NOWRAP;
                    writes += 1;
                }
            }
        }
        if let Some(lines) = extra.max_lines {
            if let Some(off) = offsets.text_line_clamp {
                if off + 16 <= buf.len() {
                    write_u64_le(buf, off, 1);
                    write_u64_le(buf, off + 8, lines as u64);
                    writes += 1;
                }
            }
        }
        if extra.underline {
            if let Some(off) = offsets.text_underline {
                if off + 4 <= buf.len() {
                    write_u32_le(buf, off, 1);
                    writes += 1;
                }
            }
        }
        Ok(writes)
    }
}

fn encode_align(v: AlignValue) -> u8 {
    match v {
        AlignValue::Start => 0,
        AlignValue::End => 1,
        AlignValue::Center => 4,
        AlignValue::Baseline => 5,
        AlignValue::Stretch => 6,
    }
}

fn encode_justify(v: JustifyValue) -> u8 {
    match v {
        JustifyValue::Start => 0,
        JustifyValue::End => 1,
        JustifyValue::Center => 4,
        JustifyValue::SpaceBetween => 6,
        JustifyValue::SpaceAround => 7,
        JustifyValue::SpaceEvenly => 5,
    }
}

fn encode_overflow(ov: OverflowValue) -> u8 {
    match ov {
        OverflowValue::Visible => 0,
        OverflowValue::Clip => 1,
        OverflowValue::Hidden => 2,
        OverflowValue::Scroll => 3,
    }
}

fn write_optional_edges(
    buf: &mut [u8],
    off: usize,
    edges: [Option<LengthValue>; 4],
    scale: f32,
) -> usize {
    if off + 32 > buf.len() {
        return 0;
    }
    let mut written = 0usize;
    for (idx, edge) in edges.iter().enumerate() {
        if let Some(val) = edge {
            write_u64_le(buf, off + idx * 8, encode_gpui_length_with_zoom(*val, scale));
            written += 1;
        }
    }
    written
}

fn write_optional_size(
    buf: &mut [u8],
    off: usize,
    width: Option<LengthValue>,
    height: Option<LengthValue>,
    scale: f32,
) -> usize {
    if off + 16 > buf.len() {
        return 0;
    }
    let mut written = 0usize;
    if let Some(w) = width {
        write_u64_le(buf, off, encode_gpui_length_with_zoom(w, scale));
        written += 1;
    }
    if let Some(h) = height {
        write_u64_le(buf, off + 8, encode_gpui_length_with_zoom(h, scale));
        written += 1;
    }
    written
}

fn write_u32_le(buf: &mut [u8], off: usize, val: u32) {
    buf[off..off + 4].copy_from_slice(&val.to_le_bytes());
}

fn write_u64_le(buf: &mut [u8], off: usize, val: u64) {
    buf[off..off + 8].copy_from_slice(&val.to_le_bytes());
}

fn write_f32_le(buf: &mut [u8], off: usize, val: f32) {
    buf[off..off + 4].copy_from_slice(&val.to_le_bytes());
}

pub fn patch_taffy_slot_node(
    node_buf: &mut [u8],
    expected_generation: u32,
    taffy: &TaffyPatch,
) -> bool {
    if node_buf.len() < TAFFY_SLOTMAP_NODE_STRIDE {
        return false;
    }
    let stored_gen = u32::from_le_bytes([
        node_buf[TAFFY_NODE_GENERATION_OFFSET],
        node_buf[TAFFY_NODE_GENERATION_OFFSET + 1],
        node_buf[TAFFY_NODE_GENERATION_OFFSET + 2],
        node_buf[TAFFY_NODE_GENERATION_OFFSET + 3],
    ]);
    if expected_generation != 0 && stored_gen != expected_generation {
        return false;
    }
    let mut changed = false;
    if let Some(display) = taffy.display {
        let encoded = match display {
            DisplayValue::Block => 0,
            DisplayValue::Flex => 2,
            DisplayValue::Grid => 3,
            DisplayValue::None => PHOENIX_TAFFY_DISPLAY_NONE_BYTE,
        };
        if node_buf[TAFFY_NODE_DISPLAY_OFFSET] != encoded {
            node_buf[TAFFY_NODE_DISPLAY_OFFSET] = encoded;
            changed = true;
        }
    }
    if changed {
        node_buf[TAFFY_NODE_CACHE_DIRTY_OFFSET] = 1;
    }
    changed
}

#[derive(Debug, Clone, PartialEq)]
pub struct ParsedA11yNode {
    pub role_byte: u8,
    pub role_name: &'static str,
    pub state_bits: u32,
    pub interaction_flags: u32,
    pub is_modal: bool,
    pub meta: A11yMeta,
}

pub fn role_byte_to_name(role_byte: u8) -> &'static str {
    match role_byte {
        1 => "window",
        2 => "button",
        3 => "textbox",
        4 => "checkbox",
        5 => "radio",
        6 => "slider",
        7 => "dialog",
        8 => "menu",
        9 => "menuitem",
        10 => "tab",
        11 => "tabpanel",
        12 => "list",
        13 => "listitem",
        14 => "navigation",
        15 => "link",
        16 => "region",
        17 => "heading",
        18 => "img",
        19 => "combobox",
        20 => "tooltip",
        _ => "generic",
    }
}

pub fn parse_a11y_tree_node(node_bytes: &[u8], label: Option<String>) -> Option<ParsedA11yNode> {
    if node_bytes.len() < A11Y_NODE_STRIDE {
        return None;
    }
    let interaction_flags = u32::from_le_bytes([
        node_bytes[A11Y_NODE_INTERACTION_OFFSET],
        node_bytes[A11Y_NODE_INTERACTION_OFFSET + 1],
        node_bytes[A11Y_NODE_INTERACTION_OFFSET + 2],
        node_bytes[A11Y_NODE_INTERACTION_OFFSET + 3],
    ]);
    let state_bits = u32::from_le_bytes([
        node_bytes[A11Y_NODE_STATE_OFFSET],
        node_bytes[A11Y_NODE_STATE_OFFSET + 1],
        node_bytes[A11Y_NODE_STATE_OFFSET + 2],
        node_bytes[A11Y_NODE_STATE_OFFSET + 3],
    ]);
    let role_byte = node_bytes[A11Y_NODE_ROLE_OFFSET];
    let role_name = role_byte_to_name(role_byte);
    let is_modal = (state_bits & A11Y_STATE_MODAL_BIT) != 0 || role_name == "dialog";
    let disabled = if (state_bits & A11Y_STATE_DISABLED_BIT) != 0 {
        Some(true)
    } else {
        None
    };
    let checked = if (state_bits & A11Y_STATE_CHECKED_BIT) != 0 {
        Some(true)
    } else {
        None
    };
    Some(ParsedA11yNode {
        role_byte,
        role_name,
        state_bits,
        interaction_flags,
        is_modal,
        meta: A11yMeta {
            role: Some(role_name.to_owned()),
            label,
            checked,
            disabled,
        },
    })
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InvalidationCounts {
    pub mana_pool_flushes: u64,
    pub taffy_dirty_marks: u64,
    pub cached_view_flushes: u64,
    pub damage_diff_emissions: u64,
}

pub struct InvalidationCoordinator {
    theme_generation: AtomicU64,
    taffy_generation: AtomicU64,
    view_cache_generation: AtomicU64,
    damage_generation: AtomicU64,
    counts: RwLock<InvalidationCounts>,
    pending_damage_rects: RwLock<Vec<ClipRectF>>,
    force_full_damage: RwLock<bool>,
}

impl Default for InvalidationCoordinator {
    fn default() -> Self {
        Self::new()
    }
}

impl InvalidationCoordinator {
    pub fn new() -> Self {
        Self {
            theme_generation: AtomicU64::new(1),
            taffy_generation: AtomicU64::new(1),
            view_cache_generation: AtomicU64::new(1),
            damage_generation: AtomicU64::new(1),
            counts: RwLock::new(InvalidationCounts::default()),
            pending_damage_rects: RwLock::new(Vec::new()),
            force_full_damage: RwLock::new(false),
        }
    }

    pub fn invalidate_all_three_layers(
        &self,
        dirty_nodes: &[u64],
        damage_rects: &[ClipRectF],
        hwnd: Option<HWND>,
        taffy_mark_dirty: Option<(FnTaffyMarkDirty, *mut u8)>,
    ) {
        self.theme_generation.fetch_add(1, Ordering::AcqRel);
        self.taffy_generation.fetch_add(1, Ordering::AcqRel);
        self.view_cache_generation.fetch_add(1, Ordering::AcqRel);
        self.damage_generation.fetch_add(1, Ordering::AcqRel);

        if let Some((mark_fn, engine_ptr)) = taffy_mark_dirty {
            if !engine_ptr.is_null() {
                let tree_ptr = unsafe { engine_ptr.add(120) };
                let mut out_res = [0u8; 32];
                for &node_id in dirty_nodes {
                    unsafe {
                        mark_fn(out_res.as_mut_ptr(), tree_ptr, node_id);
                    }
                }
            }
        }

        {
            let mut rects = self.pending_damage_rects.write();
            if damage_rects.is_empty() {
                *self.force_full_damage.write() = true;
            } else {
                rects.extend_from_slice(damage_rects);
            }
        }

        {
            let mut counts = self.counts.write();
            counts.mana_pool_flushes += 1;
            counts.taffy_dirty_marks += dirty_nodes.len().max(1) as u64;
            counts.cached_view_flushes += 1;
            counts.damage_diff_emissions += damage_rects.len().max(1) as u64;
        }

        if let Some(window) = hwnd {
            if !window.0.is_null() {
                let _ = unsafe { InvalidateRect(window, None, false) };
            }
        }
    }

    pub fn emit_damage_rects(&self, rects: &[ClipRectF], hwnd: Option<HWND>) {
        if rects.is_empty() {
            return;
        }
        self.damage_generation.fetch_add(1, Ordering::AcqRel);
        self.pending_damage_rects.write().extend_from_slice(rects);
        self.counts.write().damage_diff_emissions += rects.len() as u64;
        if let Some(window) = hwnd {
            if !window.0.is_null() {
                let _ = unsafe { InvalidateRect(window, None, false) };
            }
        }
    }

    pub fn take_pending_damage(&self) -> (bool, Vec<ClipRectF>) {
        let mut full = self.force_full_damage.write();
        let was_full = *full;
        *full = false;
        let mut rects = self.pending_damage_rects.write();
        let drained = std::mem::take(&mut *rects);
        (was_full, drained)
    }

    pub fn counts(&self) -> InvalidationCounts {
        self.counts.read().clone()
    }

    pub fn generations(&self) -> (u64, u64, u64, u64) {
        (
            self.theme_generation.load(Ordering::Acquire),
            self.taffy_generation.load(Ordering::Acquire),
            self.view_cache_generation.load(Ordering::Acquire),
            self.damage_generation.load(Ordering::Acquire),
        )
    }
}

pub struct SeamCoordinator {
    pub theme_tokens: RwLock<ManaThemeTokens>,
    user_theme: RwLock<(BTreeMap<String, String>, Option<f32>)>,
    pub palette_token_offsets: RwLock<BTreeMap<String, usize>>,
    pub palette_pool_state: RwLock<ManaPalettePoolState>,
    pub style_patcher: RwLock<StyleRefinementPatcher>,
    pub invalidation: InvalidationCoordinator,
    pub active_modal_rects: RwLock<Vec<ClipRectF>>,
}

impl SeamCoordinator {
    pub fn from_locators(locators: &LocatorTable) -> Self {
        let patcher = if locators.style_map.struct_size > 0
            && locators.style_map.struct_size <= MAX_STYLE_REFINEMENT_SIZE
        {
            StyleRefinementPatcher::from_map(locators.style_map.clone())
                .unwrap_or_else(|_| StyleRefinementPatcher::canonical())
        } else {
            StyleRefinementPatcher::canonical()
        };
        Self {
            theme_tokens: RwLock::new(ManaThemeTokens::default()),
            user_theme: RwLock::new((BTreeMap::new(), None)),
            palette_token_offsets: RwLock::new(BTreeMap::new()),
            palette_pool_state: RwLock::new(ManaPalettePoolState::default()),
            style_patcher: RwLock::new(patcher),
            invalidation: InvalidationCoordinator::new(),
            active_modal_rects: RwLock::new(Vec::new()),
        }
    }

    pub fn set_palette_token_offsets(&self, offsets: BTreeMap<String, usize>) {
        let has_offsets = !offsets.is_empty();
        *self.palette_token_offsets.write() = offsets;
        set_seam1_patch_active(has_offsets);
    }

    pub unsafe fn patch_live_arc_palette(&self, arc_inner_ptr: *mut u8) -> usize {
        if (arc_inner_ptr as usize) < 0x10000 {
            return 0;
        }
        let offsets = self.palette_token_offsets.read();
        if offsets.is_empty() {
            return 0;
        }
        let tokens = self.theme_tokens.read();
        let data_ptr = unsafe { arc_inner_ptr.add(16) };
        let slice = unsafe { std::slice::from_raw_parts_mut(data_ptr, MANA_PALETTE_STRUCT_SIZE) };
        patch_mana_palette_buffer(slice, &tokens, &offsets)
    }

    pub fn has_palette_token_offsets(&self) -> bool {
        !self.palette_token_offsets.read().is_empty()
    }

    pub fn update_theme_tokens(
        &self,
        tokens: &BTreeMap<String, String>,
        translucent_alpha: Option<f32>,
        hwnd: Option<HWND>,
    ) {
        *self.user_theme.write() = (tokens.clone(), translucent_alpha);
        self.rebuild_theme_tokens();
        {
            let mut pool = self.palette_pool_state.write();
            pool.pool_80_flushes += 1;
            pool.pool_64_flushes += 1;
        }
        self.invalidation
            .invalidate_all_three_layers(&[], &[], hwnd, None);
    }

    /// Discord's theme with the user's CSS on top. Built from scratch each time, so turning a
    /// theme off brings Discord's colours back.
    pub fn rebuild_theme_tokens(&self) {
        let mut next = crate::theme_tokens::live_base_tokens();
        let user = self.user_theme.read();
        next.apply_token_map(&user.0);
        next.translucent_root_alpha = user.1;
        *self.theme_tokens.write() = next;
    }

    pub fn ingest_a11y_snapshot(
        &self,
        scope_tree: &mut ScopeTree,
        entries: &[(String, Vec<u8>, Option<String>, Option<ClipRectF>)],
    ) -> usize {
        let mut modal_rects = Vec::new();
        let mut ingested = 0usize;
        for (elem_id, raw_node, label, bounds) in entries {
            if let Some(parsed) = parse_a11y_tree_node(raw_node, label.clone()) {
                if parsed.is_modal {
                    if let Some(rect) = bounds {
                        modal_rects.push(*rect);
                    }
                }
                scope_tree.cache_a11y_meta(elem_id.clone(), parsed.meta);
                ingested += 1;
            }
        }
        *self.active_modal_rects.write() = modal_rects;
        ingested
    }
}

pub fn register_global_seam_coordinator(seams: Arc<SeamCoordinator>) {
    let _ = GLOBAL_SEAM_COORDINATOR.set(seams);
}

pub fn global_seam_coordinator() -> Option<Arc<SeamCoordinator>> {
    GLOBAL_SEAM_COORDINATOR.get().cloned()
}

pub struct Seam1HookTargets {
    pub mana_cx_theme: *const c_void,
    pub mana_palette_pool_80: *const c_void,
    pub mana_palette_pool_64: *const c_void,
}

pub fn seam1_hook_targets() -> Seam1HookTargets {
    Seam1HookTargets {
        mana_cx_theme: sunrise_mana_cx_theme_detour as *const c_void,
        mana_palette_pool_80: sunrise_mana_palette_pool_80_detour as *const c_void,
        mana_palette_pool_64: sunrise_mana_palette_pool_64_detour as *const c_void,
    }
}

pub fn install_seam1_orig_ptrs(
    cx_theme: *mut c_void,
    pool_80: *mut c_void,
    pool_64: *mut c_void,
) {
    if !cx_theme.is_null() {
        ORIG_MANA_CX_THEME.store(cx_theme, Ordering::Release);
    }
    if !pool_80.is_null() {
        ORIG_MANA_PALETTE_80.store(pool_80, Ordering::Release);
    }
    if !pool_64.is_null() {
        ORIG_MANA_PALETTE_64.store(pool_64, Ordering::Release);
    }
}

pub fn latest_gpui_app_ptr() -> *mut c_void {
    LATEST_GPUI_APP_PTR.load(Ordering::Acquire)
}

#[cfg(test)]
pub(crate) fn set_latest_gpui_app_ptr_for_tests(ptr: *mut c_void) {
    LATEST_GPUI_APP_PTR.store(ptr, Ordering::Release);
}

pub unsafe extern "C" fn sunrise_mana_cx_theme_detour(cx: *mut u8) -> *mut u8 {
    let done = Cell::new(None);
    sunrise_abi::ffi_guard!(
        "sunrise_mana_cx_theme_detour",
        {
        if (cx as usize) >= 0x10000 {
            LATEST_GPUI_APP_PTR.store(cx as *mut c_void, Ordering::Release);
        }
        let orig_raw = ORIG_MANA_CX_THEME.load(Ordering::Acquire);
        if orig_raw.is_null() {
            return std::ptr::null_mut();
        }
        let orig: FnManaCxTheme = unsafe { std::mem::transmute(orig_raw) };
        let res = unsafe { orig(cx) };
        done.set(Some(res));
        if !res.is_null() {
            unsafe { crate::native_settings::record_wrapped_cx_theme(res) };
        }
        res
    },
        fallback => done.get().unwrap_or(std::ptr::null_mut())
    )
}

pub unsafe extern "C" fn sunrise_mana_palette_pool_80_detour(
    out_sret: *mut u8,
    pool_ctx: *mut u8,
    key_ptr: *const u8,
    builder: *mut c_void,
) -> *mut u8 {
    sunrise_abi::ffi_guard!(
        "sunrise_mana_palette_pool_80_detour",
        {
        let orig_raw = ORIG_MANA_PALETTE_80.load(Ordering::Acquire);
        if orig_raw.is_null() {
            return out_sret;
        }
        let orig: FnManaPalettePool = unsafe { std::mem::transmute(orig_raw) };
        let res = unsafe { orig(out_sret, pool_ctx, key_ptr, builder) };
        if SEAM1_PATCH_ACTIVE.load(Ordering::Relaxed) {
            if let Some(seams) = GLOBAL_SEAM_COORDINATOR.get() {
                if !res.is_null() && seams.has_palette_token_offsets() {
                    let arc_ptr = unsafe { *(res as *const *mut u8) };
                    let _ = unsafe { seams.patch_live_arc_palette(arc_ptr) };
                }
                if let Some(mut pool) = seams.palette_pool_state.try_write() {
                    pool.patched_palettes += 1;
                }
            }
        }
        res
    },
        fallback => out_sret,
    )
}

pub unsafe extern "C" fn sunrise_mana_palette_pool_64_detour(
    out_sret: *mut u8,
    pool_ctx: *mut u8,
    key_ptr: *const u8,
    builder: *mut c_void,
) -> *mut u8 {
    sunrise_abi::ffi_guard!(
        "sunrise_mana_palette_pool_64_detour",
        {
        let orig_raw = ORIG_MANA_PALETTE_64.load(Ordering::Acquire);
        if orig_raw.is_null() {
            return out_sret;
        }
        let orig: FnManaPalettePool = unsafe { std::mem::transmute(orig_raw) };
        let res = unsafe { orig(out_sret, pool_ctx, key_ptr, builder) };
        if SEAM1_PATCH_ACTIVE.load(Ordering::Relaxed) {
            if let Some(seams) = GLOBAL_SEAM_COORDINATOR.get() {
                if !res.is_null() && seams.has_palette_token_offsets() {
                    let arc_ptr = unsafe { *(res as *const *mut u8) };
                    let _ = unsafe { seams.patch_live_arc_palette(arc_ptr) };
                }
                if let Some(mut pool) = seams.palette_pool_state.try_write() {
                    pool.patched_palettes += 1;
                }
            }
        }
        res
    },
        fallback => out_sret,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::zoom::with_zoom_for_tests;
    use sunrise_abi::Edges;

    fn full_patches() -> (TaffyPatch, VisualStylePatch, StyleExtraPatch) {
        let px = |v: f32| Some(LengthValue::Px(v));
        let taffy = TaffyPatch {
            display: Some(DisplayValue::Flex),
            position: Some(PositionValue::Absolute),
            overflow_x: Some(OverflowValue::Hidden),
            overflow_y: Some(OverflowValue::Scroll),
            flex_direction: Some(FlexDir::Column),
            gap_x: px(6.0),
            gap_y: px(8.0),
            flex_grow: Some(1.0),
            flex_shrink: Some(0.5),
            align_items: Some(AlignValue::Center),
            justify_content: Some(JustifyValue::SpaceBetween),
            aspect_ratio: Some(1.5),
            scrollbar_width: Some(8.0),
            padding: Some([px(4.0), px(8.0), px(12.0), px(16.0)]),
            margin: Some([px(2.0), px(4.0), px(6.0), px(8.0)]),
            inset: Some([px(1.0), px(2.0), px(3.0), px(4.0)]),
            width: px(120.0),
            height: Some(LengthValue::Percent(50.0)),
            min_width: px(60.0),
            min_height: px(24.0),
            max_width: px(240.0),
            max_height: px(96.0),
            ..Default::default()
        };
        let visual = VisualStylePatch {
            background: Some(ColorValue::Rgba(49, 51, 56, 255)),
            border_color: Some(ColorValue::Rgba(88, 101, 242, 255)),
            text_color: Some(ColorValue::Rgba(242, 243, 245, 255)),
            font_size: Some(16.0),
            font_weight: Some(600),
            line_height: Some(22.0),
            font_family: Some("gg sans".to_owned()),
            opacity: Some(0.85),
            corner_radii: Some(Edges::all(8.0)),
            border_widths: Some(Edges::all(1.0)),
            visibility_hidden: Some(true),
            ..Default::default()
        };
        let extra = StyleExtraPatch {
            flex_basis: px(100.0),
            flex_wrap: Some(true),
            flex_reverse: true,
            mouse_cursor: Some(2),
            border_widths_opt: Some([Some(1.0), Some(2.0), None, Some(3.0)]),
            max_width_relative_one: true,
            clear_max_width: false,
            text_bg_color: Some(ColorValue::Rgba(30, 31, 34, 255)),
            underline: true,
            strikethrough: true,
            nowrap: true,
            truncate: true,
            max_lines: Some(3),
        };
        (taffy, visual, extra)
    }

    /// Reference uncached implementation matching the original `BTreeMap` + per-field `zoom()`
    /// logic, used to verify bit-for-bit equivalence across canonical/legacy maps and zoom scales.
    fn reference_patch_buffer_extended(
        patcher: &StyleRefinementPatcher,
        buf: &mut [u8],
        taffy: &TaffyPatch,
        visual: &VisualStylePatch,
        extra: &StyleExtraPatch,
        tokens: &ManaThemeTokens,
        apply_box_model: bool,
        include_extended: bool,
    ) -> usize {
        let map = patcher.map();
        let mut writes = 0usize;

        if let Some(bg) = &visual.background {
            if let (Some(off), Some(rgba)) = (map.field("background"), tokens.resolve_color(bg)) {
                if off + 72 <= buf.len() {
                    let hsla = srgba_to_hsla(rgba);
                    write_u32_le(buf, off, 0);
                    write_u32_le(buf, off + 4, 0);
                    for (i, c) in hsla.iter().enumerate() {
                        write_f32_le(buf, off + 8 + i * 4, *c);
                    }
                    buf[off + 24..off + 72].fill(0);
                    writes += 1;
                }
            }
        }
        if let Some(border_col) = &visual.border_color {
            if let (Some(off), Some(rgba)) =
                (map.field("border_color"), tokens.resolve_color(border_col))
            {
                if off + 20 <= buf.len() {
                    let hsla = srgba_to_hsla(rgba);
                    write_u32_le(buf, off, 1);
                    for (i, c) in hsla.iter().enumerate() {
                        write_f32_le(buf, off + 4 + i * 4, *c);
                    }
                    writes += 1;
                }
            }
        }
        if let Some(text_col) = &visual.text_color {
            if let (Some(off), Some(rgba)) =
                (patcher.text_field_abs("color"), tokens.resolve_color(text_col))
            {
                if off + 20 <= buf.len() {
                    let hsla = srgba_to_hsla(rgba);
                    write_u32_le(buf, off, 1);
                    for (i, c) in hsla.iter().enumerate() {
                        write_f32_le(buf, off + 4 + i * 4, *c);
                    }
                    writes += 1;
                }
            }
        }
        if let Some(fs) = visual.font_size {
            if let Some(off) = patcher.text_field_abs("font_size") {
                if off + 8 <= buf.len() {
                    write_u64_le(buf, off, encode_px(crate::zoom::zoomed(fs)));
                    writes += 1;
                }
            }
        }
        if let Some(fw) = visual.font_weight {
            if let Some(off) = patcher.text_field_abs("font_weight") {
                if off + 8 <= buf.len() {
                    write_u32_le(buf, off, 1);
                    write_f32_le(buf, off + 4, fw as f32);
                    writes += 1;
                }
            }
        }
        if let Some(lh) = visual.line_height {
            if let Some(off) = patcher.text_field_abs("line_height") {
                if off + 8 <= buf.len() {
                    write_u64_le(buf, off, encode_px(crate::zoom::zoomed(lh)));
                    writes += 1;
                }
            }
        }
        if let Some(ref fam) = visual.font_family {
            if let Some(off) = patcher.text_field_abs("font_family") {
                if off + 24 <= buf.len() {
                    let ss = crate::settings_shell::make_shared_string_24_static(fam);
                    buf[off..off + 24].copy_from_slice(&ss);
                    writes += 1;
                }
            }
        }
        if let Some(opacity) = visual.opacity {
            if let Some(off) = map.field("opacity") {
                if off + 8 <= buf.len() {
                    write_u32_le(buf, off, 1);
                    write_f32_le(buf, off + 4, opacity.clamp(0.0, 1.0));
                    writes += 1;
                }
            }
        }
        if let Some(radii) = visual.corner_radii {
            if let Some(off) = map.field("corner_radii") {
                if off + 32 <= buf.len() {
                    write_u64_le(buf, off, encode_gpui_length(LengthValue::Px(radii.top)));
                    write_u64_le(buf, off + 8, encode_gpui_length(LengthValue::Px(radii.right)));
                    write_u64_le(
                        buf,
                        off + 16,
                        encode_gpui_length(LengthValue::Px(radii.bottom)),
                    );
                    write_u64_le(buf, off + 24, encode_gpui_length(LengthValue::Px(radii.left)));
                    writes += 1;
                }
            }
        }
        if let Some(borders) = visual.border_widths {
            if let Some(off) = map.field("border_widths") {
                if off + 32 <= buf.len() {
                    for (idx, px) in [borders.top, borders.right, borders.bottom, borders.left]
                        .into_iter()
                        .enumerate()
                    {
                        write_u64_le(buf, off + idx * 8, encode_px(crate::zoom::zoomed_line(px)));
                    }
                    writes += 1;
                }
            }
        }
        if let Some(hidden) = visual.visibility_hidden {
            if let Some(off) = map.field("visibility") {
                buf[off] = if hidden { 1 } else { 0 };
                writes += 1;
            }
        }
        if apply_box_model {
            if let Some(display) = taffy.display {
                if let Some(off) = map.field("display") {
                    buf[off] = match display {
                        DisplayValue::Block => 0,
                        DisplayValue::Flex => 1,
                        DisplayValue::Grid => 2,
                        DisplayValue::None => 3,
                    };
                    writes += 1;
                }
            }
            if let Some(pos) = taffy.position {
                if let Some(off) = map.field("position") {
                    buf[off] = match pos {
                        PositionValue::Relative => 0,
                        PositionValue::Absolute => 1,
                    };
                    writes += 1;
                }
            }
            if taffy.overflow_x.is_some() || taffy.overflow_y.is_some() {
                if let Some(off) = map.field("overflow") {
                    if off + 2 <= buf.len() {
                        if let Some(ox) = taffy.overflow_x {
                            buf[off] = encode_overflow(ox);
                            writes += 1;
                        }
                        if let Some(oy) = taffy.overflow_y {
                            buf[off + 1] = encode_overflow(oy);
                            writes += 1;
                        }
                    }
                }
            }
            if let Some(dir) = taffy.flex_direction {
                if let Some(off) = map.field("flex_direction") {
                    buf[off] = match dir {
                        FlexDir::Row => 0,
                        FlexDir::Column => 1,
                    };
                    writes += 1;
                }
            }
            if taffy.gap_x.is_some() || taffy.gap_y.is_some() {
                if let Some(off) = map.field("gap") {
                    writes += write_optional_size(buf, off, taffy.gap_x, taffy.gap_y, zoom());
                }
            }
            if let Some(grow) = taffy.flex_grow {
                if let Some(off) = map.field("flex_grow") {
                    if off + 8 <= buf.len() {
                        write_u32_le(buf, off, 1);
                        write_f32_le(buf, off + 4, grow);
                        writes += 1;
                    }
                }
            }
            if let Some(shrink) = taffy.flex_shrink {
                if let Some(off) = map.field("flex_shrink") {
                    if off + 8 <= buf.len() {
                        write_u32_le(buf, off, 1);
                        write_f32_le(buf, off + 4, shrink);
                        writes += 1;
                    }
                }
            }
            if let Some(ai) = taffy.align_items {
                if let Some(off) = map.field("align_items") {
                    if off < buf.len() {
                        buf[off] = encode_align(ai);
                        writes += 1;
                    }
                }
            }
            if let Some(jc) = taffy.justify_content {
                if let Some(off) = map.field("justify_content") {
                    if off < buf.len() {
                        buf[off] = encode_justify(jc);
                        writes += 1;
                    }
                }
            }
            if let Some(aspect) = taffy.aspect_ratio {
                if let Some(off) = map.field("aspect_ratio") {
                    if off + 8 <= buf.len() {
                        write_u32_le(buf, off, 1);
                        write_f32_le(buf, off + 4, aspect);
                        writes += 1;
                    }
                }
            }
            if let Some(sbw) = taffy.scrollbar_width {
                if let Some(off) = map.field("scrollbar_width") {
                    if off + 8 <= buf.len() {
                        write_u64_le(buf, off, encode_gpui_length(LengthValue::Px(sbw)));
                        writes += 1;
                    }
                }
            }
            if let Some(padding) = taffy.padding {
                if let Some(off) = map.field("padding") {
                    writes += write_optional_edges(buf, off, padding, zoom());
                }
            }
            if let Some(margin) = taffy.margin {
                if let Some(off) = map.field("margin") {
                    writes += write_optional_edges(buf, off, margin, zoom());
                }
            }
            if let Some(inset) = taffy.inset {
                if let Some(off) = map.field("inset") {
                    writes += write_optional_edges(buf, off, inset, zoom());
                }
            }
            if taffy.width.is_some() || taffy.height.is_some() {
                if let Some(off) = map.field("size") {
                    writes += write_optional_size(buf, off, taffy.width, taffy.height, zoom());
                }
            }
            if taffy.min_width.is_some() || taffy.min_height.is_some() {
                if let Some(off) = map.field("min_size") {
                    writes +=
                        write_optional_size(buf, off, taffy.min_width, taffy.min_height, zoom());
                }
            }
            if taffy.max_width.is_some() || taffy.max_height.is_some() {
                if let Some(off) = map.field("max_size") {
                    writes +=
                        write_optional_size(buf, off, taffy.max_width, taffy.max_height, zoom());
                }
            }
        }
        if include_extended {
            if let Some(basis) = extra.flex_basis {
                if let Some(off) = map.field("flex_basis") {
                    if off + 8 <= buf.len() {
                        write_u64_le(buf, off, encode_gpui_length(basis));
                        writes += 1;
                    }
                }
            }
            if extra.flex_reverse {
                if let Some(off) = map.field("flex_direction") {
                    buf[off] = match taffy.flex_direction {
                        Some(FlexDir::Column) => FLEX_COLUMN_REVERSE,
                        _ => FLEX_ROW_REVERSE,
                    };
                    writes += 1;
                }
            }
            if let Some(wrap) = extra.flex_wrap {
                if let Some(off) = map.field("flex_wrap") {
                    if off < buf.len() {
                        buf[off] = if wrap { 1 } else { 0 };
                        writes += 1;
                    }
                }
            }
            if let Some(cursor) = extra.mouse_cursor {
                if let Some(off) = map.field("mouse_cursor") {
                    if off < buf.len() {
                        buf[off] = cursor;
                        writes += 1;
                    }
                }
            }
            if let Some(edges) = extra.border_widths_opt {
                if let Some(off) = map.field("border_widths") {
                    if off + 32 <= buf.len() {
                        for (idx, edge) in edges.iter().enumerate() {
                            if let Some(px) = edge {
                                if *px > 0.0 {
                                    write_u64_le(
                                        buf,
                                        off + idx * 8,
                                        encode_px(crate::zoom::zoomed_line(*px)),
                                    );
                                    writes += 1;
                                }
                            }
                        }
                    }
                }
            }
            if extra.clear_max_width {
                if let Some(off) = map.field("max_size") {
                    if off + 8 <= buf.len() {
                        write_u64_le(buf, off, encode_gpui_length(LengthValue::Auto));
                        writes += 1;
                    }
                }
            } else if extra.max_width_relative_one {
                if let Some(off) = map.field("max_size") {
                    if off + 8 <= buf.len() {
                        write_u64_le(buf, off, encode_gpui_length(LengthValue::Percent(100.0)));
                        writes += 1;
                    }
                }
            }
            if let Some(ref bg) = extra.text_bg_color {
                if let (Some(off), Some(rgba)) = (
                    patcher.text_field_abs("background_color"),
                    tokens.resolve_color(bg),
                ) {
                    if off + 20 <= buf.len() {
                        let hsla = srgba_to_hsla(rgba);
                        write_u32_le(buf, off, 1);
                        for (i, c) in hsla.iter().enumerate() {
                            write_f32_le(buf, off + 4 + i * 4, *c);
                        }
                        writes += 1;
                    }
                }
            }
            if extra.strikethrough {
                if let Some(off) = patcher.text_field_abs("strikethrough") {
                    if off + 4 <= buf.len() {
                        write_u32_le(buf, off, 1);
                        writes += 1;
                    }
                }
            }
            if extra.truncate || extra.max_lines.is_some() {
                if let Some(off) = patcher.text_field_abs("text_overflow") {
                    if off + 32 <= buf.len() {
                        write_u64_le(buf, off, 0);
                        let ellipsis =
                            crate::settings_shell::make_shared_string_24_static("\u{2026}");
                        buf[off + 8..off + 32].copy_from_slice(&ellipsis);
                        writes += 1;
                    }
                }
            }
            if extra.truncate || extra.nowrap {
                if let Some(off) = patcher.text_field_abs("white_space") {
                    if off < buf.len() {
                        buf[off] = WHITE_SPACE_NOWRAP;
                        writes += 1;
                    }
                }
            }
            if let Some(lines) = extra.max_lines {
                if let Some(off) = patcher.text_field_abs("line_clamp") {
                    if off + 16 <= buf.len() {
                        write_u64_le(buf, off, 1);
                        write_u64_le(buf, off + 8, lines as u64);
                        writes += 1;
                    }
                }
            }
            if extra.underline {
                if let Some(off) = patcher.text_field_abs("underline") {
                    if off + 4 <= buf.len() {
                        write_u32_le(buf, off, 1);
                        writes += 1;
                    }
                }
            }
        }
        writes
    }

    #[test]
    fn preresolved_patcher_matches_reference_bytes_across_maps_and_zooms() {
        let (taffy, visual, extra) = full_patches();
        let tokens = ManaThemeTokens::default();

        // 1. Canonical map
        let canonical = StyleRefinementPatcher::canonical();

        // 2. Custom legacy map omitting `text_fields` and using a shifted `text` base (0x10)
        // so all fallback offsets (`base + 0x30`, `0x38`, `0x40`, `0x58`, `0x60`, `0x88`,
        // `0x9C`, `0xB0`) are exercised.
        let mut legacy_fields = BTreeMap::new();
        legacy_fields.insert("text".to_owned(), 0x10);
        legacy_fields.insert("background".to_owned(), 256);
        legacy_fields.insert("border_color".to_owned(), 336);
        legacy_fields.insert("opacity".to_owned(), 360);
        legacy_fields.insert("corner_radii".to_owned(), 368);
        legacy_fields.insert("border_widths".to_owned(), 400);
        legacy_fields.insert("padding".to_owned(), 432);
        legacy_fields.insert("margin".to_owned(), 464);
        legacy_fields.insert("inset".to_owned(), 496);
        legacy_fields.insert("size".to_owned(), 528);
        legacy_fields.insert("min_size".to_owned(), 544);
        legacy_fields.insert("max_size".to_owned(), 560);
        legacy_fields.insert("gap".to_owned(), 576);
        legacy_fields.insert("flex_basis".to_owned(), 592);
        legacy_fields.insert("flex_grow".to_owned(), 600);
        legacy_fields.insert("flex_shrink".to_owned(), 608);
        legacy_fields.insert("aspect_ratio".to_owned(), 616);
        legacy_fields.insert("scrollbar_width".to_owned(), 624);
        legacy_fields.insert("overflow".to_owned(), 632);
        legacy_fields.insert("visibility".to_owned(), 634);
        legacy_fields.insert("position".to_owned(), 635);
        legacy_fields.insert("flex_wrap".to_owned(), 636);
        legacy_fields.insert("display".to_owned(), 637);
        legacy_fields.insert("flex_direction".to_owned(), 638);
        legacy_fields.insert("align_items".to_owned(), 639);
        legacy_fields.insert("justify_content".to_owned(), 640);
        legacy_fields.insert("mouse_cursor".to_owned(), 641);
        let legacy_map = StyleOffsetMap {
            struct_size: 656,
            interactivity_style_ptr_offset: INTERACTIVITY_STYLE_PTR_OFFSET,
            fields: legacy_fields,
            text_struct_size: 0,
            text_fields: BTreeMap::new(),
        };
        let legacy = StyleRefinementPatcher::from_map(legacy_map).expect("legacy map is valid");

        // Verify fallback offsets were pre-resolved on the legacy patcher.
        assert_eq!(legacy.offsets.text_font_weight, Some(0x10 + 0x30));
        assert_eq!(legacy.offsets.text_font_size, Some(0x10 + 0x38));
        assert_eq!(legacy.offsets.text_strikethrough, Some(0x10 + 0x40));
        assert_eq!(legacy.offsets.text_line_height, Some(0x10 + 0x58));
        assert_eq!(legacy.offsets.text_font_family, Some(0x10 + 0x60));
        assert_eq!(legacy.offsets.text_color, Some(0x10 + 0x88));
        assert_eq!(legacy.offsets.text_background_color, Some(0x10 + 0x9C));
        assert_eq!(legacy.offsets.text_underline, Some(0x10 + 0xB0));
        assert_eq!(legacy.offsets.text_overflow, None);
        assert_eq!(legacy.offsets.text_white_space, None);
        assert_eq!(legacy.offsets.text_line_clamp, None);

        for patcher in [&canonical, &legacy] {
            let size = patcher.struct_size();
            for scale in [0.75_f32, 1.0, 2.0] {
                with_zoom_for_tests(scale, || {
                    let mut actual = vec![0xA5u8; size];
                    let mut expected = vec![0xA5u8; size];
                    let actual_writes = patcher
                        .patch_buffer(&mut actual, &taffy, &visual, &tokens, true)
                        .unwrap();
                    let expected_writes = reference_patch_buffer_extended(
                        patcher,
                        &mut expected,
                        &taffy,
                        &visual,
                        &extra,
                        &tokens,
                        true,
                        false,
                    );
                    assert_eq!(actual_writes, expected_writes);
                    assert_eq!(actual, expected);

                    let mut actual_ext = vec![0x5Au8; size];
                    let mut expected_ext = vec![0x5Au8; size];
                    let actual_ext_writes = patcher
                        .patch_buffer_extended(
                            &mut actual_ext,
                            &taffy,
                            &visual,
                            &extra,
                            &tokens,
                            true,
                        )
                        .unwrap();
                    let expected_ext_writes = reference_patch_buffer_extended(
                        patcher,
                        &mut expected_ext,
                        &taffy,
                        &visual,
                        &extra,
                        &tokens,
                        true,
                        true,
                    );
                    assert_eq!(actual_ext_writes, expected_ext_writes);
                    assert_eq!(actual_ext, expected_ext);
                });
            }
        }
    }
}
