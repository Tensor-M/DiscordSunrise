use parking_lot::RwLock;
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use sunrise_abi::{
    A11yMeta, ColorValue, DisplayValue, FlexDir, LengthValue, LocatorTable, OverflowValue,
    PositionValue, StyleOffsetMap, SunriseCaps, TaffyPatch, VisualStylePatch,
};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::InvalidateRect;

use crate::dcomp::ClipRectF;
use crate::error::GpuiError;
use crate::scope_tree::{PHOENIX_TAFFY_DISPLAY_NONE_BYTE, ScopeTree};

pub type FnManaCxTheme = unsafe extern "C" fn(*mut u8) -> *mut u8;
pub type FnManaPalettePool = unsafe extern "C" fn(*mut u8, *mut u8, *const u8) -> *mut u8;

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

#[derive(Debug, Clone, PartialEq)]
pub struct ManaThemeTokens {
    pub background_primary: [u8; 4],
    pub background_secondary: [u8; 4],
    pub background_tertiary: [u8; 4],
    pub text_normal: [u8; 4],
    pub text_muted: [u8; 4],
    pub brand_experiment: [u8; 4],
    pub interactive_normal: [u8; 4],
    pub interactive_hover: [u8; 4],
    pub channeltextarea_background: [u8; 4],
    pub status_positive: [u8; 4],
    pub status_warning: [u8; 4],
    pub status_danger: [u8; 4],
    pub translucent_root_alpha: Option<f32>,
    pub custom_overrides: BTreeMap<String, [u8; 4]>,
}

impl Default for ManaThemeTokens {
    fn default() -> Self {
        Self {
            background_primary: [49, 51, 56, 255],
            background_secondary: [43, 45, 49, 255],
            background_tertiary: [30, 31, 34, 255],
            text_normal: [242, 243, 245, 255],
            text_muted: [148, 155, 164, 255],
            brand_experiment: [88, 101, 242, 255],
            interactive_normal: [181, 186, 193, 255],
            interactive_hover: [219, 222, 225, 255],
            channeltextarea_background: [56, 58, 64, 255],
            status_positive: [35, 165, 90, 255],
            status_warning: [240, 178, 50, 255],
            status_danger: [218, 55, 60, 255],
            translucent_root_alpha: None,
            custom_overrides: BTreeMap::new(),
        }
    }
}

impl ManaThemeTokens {
    pub fn apply_token_map(&mut self, tokens: &BTreeMap<String, String>) {
        for (key, value) in tokens {
            let Some(rgba) = parse_css_rgba_token(value) else {
                continue;
            };
            let norm = key
                .trim_start_matches("--")
                .replace(['-', '.'], "_")
                .to_ascii_lowercase();
            match norm.as_str() {
                "background_primary" | "bg_primary" => self.background_primary = rgba,
                "background_secondary" | "bg_secondary" | "bg_secondary_alt" => {
                    self.background_secondary = rgba
                }
                "background_tertiary" | "bg_tertiary" | "bg_floating" => {
                    self.background_tertiary = rgba
                }
                "text_normal" | "text_primary" | "text_header_primary" => self.text_normal = rgba,
                "text_muted" | "text_header_secondary" | "text_channels_default" => {
                    self.text_muted = rgba
                }
                "brand_experiment" | "brand_500" | "brand_primary" | "accent" => {
                    self.brand_experiment = rgba
                }
                "interactive_normal" => self.interactive_normal = rgba,
                "interactive_hover" | "interactive_active" => self.interactive_hover = rgba,
                "channeltextarea_background" | "bg_channel_textarea" | "bg_input" => {
                    self.channeltextarea_background = rgba
                }
                "status_positive" | "text_positive" => self.status_positive = rgba,
                "status_warning" | "text_warning" => self.status_warning = rgba,
                "status_danger" | "text_danger" => self.status_danger = rgba,
                _ => {
                    self.custom_overrides.insert(norm, rgba);
                }
            }
        }
    }

    pub fn resolve_color(&self, value: &ColorValue) -> Option<[u8; 4]> {
        match value {
            ColorValue::Rgba(r, g, b, a) => Some([*r, *g, *b, *a]),
            ColorValue::Token(name) => {
                let norm = name
                    .trim_start_matches("--")
                    .replace(['-', '.'], "_")
                    .to_ascii_lowercase();
                match norm.as_str() {
                    "background_primary" | "bg_primary" => Some(self.background_primary),
                    "background_secondary" | "bg_secondary" | "bg_secondary_alt" => {
                        Some(self.background_secondary)
                    }
                    "background_tertiary" | "bg_tertiary" | "bg_floating" => {
                        Some(self.background_tertiary)
                    }
                    "text_normal" | "text_primary" | "text_header_primary" => {
                        Some(self.text_normal)
                    }
                    "text_muted" | "text_header_secondary" => Some(self.text_muted),
                    "brand_experiment" | "brand_primary" | "brand" => Some(self.brand_experiment),
                    "interactive_normal" => Some(self.interactive_normal),
                    "interactive_hover" | "interactive_active" => Some(self.interactive_hover),
                    "channeltextarea_background" | "bg_channel_textarea" | "bg_input" => {
                        Some(self.channeltextarea_background)
                    }
                    "status_positive" | "text_positive" => Some(self.status_positive),
                    "status_warning" | "text_warning" => Some(self.status_warning),
                    "status_danger" | "text_danger" => Some(self.status_danger),
                    _ => self.custom_overrides.get(&norm).copied(),
                }
            }
        }
    }
}

pub fn parse_css_rgba_token(raw: &str) -> Option<[u8; 4]> {
    let trimmed = raw.trim();
    if let Some(hex) = trimmed.strip_prefix('#') {
        return match hex.len() {
            3 => {
                let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
                let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
                let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
                Some([r, g, b, 255])
            }
            6 => {
                let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
                let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
                let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
                Some([r, g, b, 255])
            }
            8 => {
                let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
                let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
                let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
                let a = u8::from_str_radix(&hex[6..8], 16).ok()?;
                Some([r, g, b, a])
            }
            _ => None,
        };
    }
    let inner = trimmed
        .strip_prefix("rgba(")
        .or_else(|| trimmed.strip_prefix("rgb("))
        .and_then(|s| s.strip_suffix(')'))?;
    let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
    if parts.len() < 3 {
        return None;
    }
    let r = parts[0].parse::<f32>().ok()?.clamp(0.0, 255.0) as u8;
    let g = parts[1].parse::<f32>().ok()?.clamp(0.0, 255.0) as u8;
    let b = parts[2].parse::<f32>().ok()?.clamp(0.0, 255.0) as u8;
    let a = if parts.len() >= 4 {
        let af = parts[3].parse::<f32>().ok()?;
        if af <= 1.0 {
            (af.clamp(0.0, 1.0) * 255.0).round() as u8
        } else {
            af.clamp(0.0, 255.0) as u8
        }
    } else {
        255
    };
    Some([r, g, b, a])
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
    fields.insert("text_color".to_owned(), 136);
    fields.insert("aspect_ratio".to_owned(), 232);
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
    fields.insert("border_color".to_owned(), 592);
    fields.insert("overflow".to_owned(), 624);
    fields.insert("visibility".to_owned(), 626);
    fields.insert("allow_concurrent_scroll".to_owned(), 627);
    fields.insert("restrict_scroll_to_axis".to_owned(), 628);
    fields.insert("position".to_owned(), 629);
    fields.insert("display".to_owned(), 631);
    fields.insert("flex_direction".to_owned(), 632);
    fields.insert("align_items".to_owned(), 633);
    fields.insert("justify_content".to_owned(), 636);
    fields.insert("mouse_cursor".to_owned(), 637);
    StyleOffsetMap {
        struct_size: STYLE_REFINEMENT_SIZE,
        interactivity_style_ptr_offset: INTERACTIVITY_STYLE_PTR_OFFSET,
        fields,
    }
}

pub fn encode_gpui_length(value: LengthValue) -> u64 {
    match value {
        LengthValue::Auto => 0xFFFF_FFFF_FFFF_FFFEu64,
        LengthValue::Px(px) => ((px.to_bits() as u64) << 32) | 0u64,
        LengthValue::Percent(pct) => (((pct / 100.0).to_bits() as u64) << 32) | 2u64,
        LengthValue::Calc { percent, px } => {
            if percent.abs() > 1e-4 {
                (((percent / 100.0).to_bits() as u64) << 32) | 2u64
            } else {
                ((px.to_bits() as u64) << 32) | 0u64
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct StyleRefinementPatcher {
    map: StyleOffsetMap,
    valid: bool,
}

impl StyleRefinementPatcher {
    pub fn from_map(map: StyleOffsetMap) -> Result<Self, GpuiError> {
        if map.struct_size != STYLE_REFINEMENT_SIZE {
            return Err(GpuiError::InvalidStyleMap(format!(
                "expected struct_size {}, got {}",
                STYLE_REFINEMENT_SIZE, map.struct_size
            )));
        }
        if !map.validate_bounds() {
            return Err(GpuiError::InvalidStyleMap(
                "field offset out of 640-byte StyleRefinement bounds".to_owned(),
            ));
        }
        let non_overlap = map.validate_non_overlapping(&[
            ("background", 72),
            ("aspect_ratio", 8),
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
            ("display", 1),
            ("flex_direction", 1),
            ("mouse_cursor", 1),
        ]);
        if !non_overlap {
            return Err(GpuiError::InvalidStyleMap(
                "overlapping StyleRefinement fields detected".to_owned(),
            ));
        }
        Ok(Self { map, valid: true })
    }

    pub fn canonical() -> Self {
        Self::from_map(canonical_phoenix_style_map()).expect("canonical 640B style map is valid")
    }

    pub fn is_valid(&self) -> bool {
        self.valid
    }

    pub fn map(&self) -> &StyleOffsetMap {
        &self.map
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
        let mut writes = 0usize;

        if let Some(bg) = &visual.background {
            if let (Some(off), Some(rgba)) = (self.map.field("background"), tokens.resolve_color(bg))
            {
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
            if let (Some(off), Some(rgba)) = (
                self.map.field("border_color"),
                tokens.resolve_color(border_col),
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

        if let Some(text_col) = &visual.text_color {
            let text_off = self
                .map
                .field("text_color")
                .or_else(|| self.map.field("color"))
                .or_else(|| self.map.field("text").map(|t| t + 136));
            if let (Some(off), Some(rgba)) = (text_off, tokens.resolve_color(text_col)) {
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

        if let Some(opacity) = visual.opacity {
            if let Some(off) = self.map.field("opacity") {
                if off + 8 <= buf.len() {
                    write_u32_le(buf, off, 1);
                    write_f32_le(buf, off + 4, opacity.clamp(0.0, 1.0));
                    writes += 1;
                }
            }
        }

        if let Some(radii) = visual.corner_radii {
            if let Some(off) = self.map.field("corner_radii") {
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
            if let Some(off) = self.map.field("border_widths") {
                if off + 32 <= buf.len() {
                    write_u64_le(buf, off, encode_gpui_length(LengthValue::Px(borders.top)));
                    write_u64_le(
                        buf,
                        off + 8,
                        encode_gpui_length(LengthValue::Px(borders.right)),
                    );
                    write_u64_le(
                        buf,
                        off + 16,
                        encode_gpui_length(LengthValue::Px(borders.bottom)),
                    );
                    write_u64_le(
                        buf,
                        off + 24,
                        encode_gpui_length(LengthValue::Px(borders.left)),
                    );
                    writes += 1;
                }
            }
        }

        if let Some(hidden) = visual.visibility_hidden {
            if let Some(off) = self.map.field("visibility") {
                buf[off] = if hidden { 1 } else { 0 };
                writes += 1;
            }
        }

        if apply_box_model {
            if let Some(display) = taffy.display {
                if let Some(off) = self.map.field("display") {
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
                if let Some(off) = self.map.field("position") {
                    buf[off] = match pos {
                        PositionValue::Relative => 0,
                        PositionValue::Absolute => 1,
                    };
                    writes += 1;
                }
            }

            if taffy.overflow_x.is_some() || taffy.overflow_y.is_some() {
                if let Some(off) = self.map.field("overflow") {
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
                if let Some(off) = self.map.field("flex_direction") {
                    buf[off] = match dir {
                        FlexDir::Row => 0,
                        FlexDir::Column => 1,
                    };
                    writes += 1;
                }
            }

            if let Some(aspect) = taffy.aspect_ratio {
                if let Some(off) = self.map.field("aspect_ratio") {
                    if off + 8 <= buf.len() {
                        write_u32_le(buf, off, 1);
                        write_f32_le(buf, off + 4, aspect);
                        writes += 1;
                    }
                }
            }

            if let Some(sbw) = taffy.scrollbar_width {
                if let Some(off) = self.map.field("scrollbar_width") {
                    if off + 8 <= buf.len() {
                        write_u64_le(buf, off, encode_gpui_length(LengthValue::Px(sbw)));
                        writes += 1;
                    }
                }
            }

            if let Some(padding) = taffy.padding {
                if let Some(off) = self.map.field("padding") {
                    writes += write_optional_edges(buf, off, padding);
                }
            }

            if let Some(margin) = taffy.margin {
                if let Some(off) = self.map.field("margin") {
                    writes += write_optional_edges(buf, off, margin);
                }
            }

            if let Some(inset) = taffy.inset {
                if let Some(off) = self.map.field("inset") {
                    writes += write_optional_edges(buf, off, inset);
                }
            }

            if taffy.width.is_some() || taffy.height.is_some() {
                if let Some(off) = self.map.field("size") {
                    writes += write_optional_size(buf, off, taffy.width, taffy.height);
                }
            }

            if taffy.min_width.is_some() || taffy.min_height.is_some() {
                if let Some(off) = self.map.field("min_size") {
                    writes += write_optional_size(buf, off, taffy.min_width, taffy.min_height);
                }
            }

            if taffy.max_width.is_some() || taffy.max_height.is_some() {
                if let Some(off) = self.map.field("max_size") {
                    writes += write_optional_size(buf, off, taffy.max_width, taffy.max_height);
                }
            }
        }

        Ok(writes)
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

fn write_optional_edges(buf: &mut [u8], off: usize, edges: [Option<LengthValue>; 4]) -> usize {
    if off + 32 > buf.len() {
        return 0;
    }
    let mut written = 0usize;
    for (idx, edge) in edges.iter().enumerate() {
        if let Some(val) = edge {
            write_u64_le(buf, off + idx * 8, encode_gpui_length(*val));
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
) -> usize {
    if off + 16 > buf.len() {
        return 0;
    }
    let mut written = 0usize;
    if let Some(w) = width {
        write_u64_le(buf, off, encode_gpui_length(w));
        written += 1;
    }
    if let Some(h) = height {
        write_u64_le(buf, off + 8, encode_gpui_length(h));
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
    pub palette_token_offsets: RwLock<BTreeMap<String, usize>>,
    pub palette_pool_state: RwLock<ManaPalettePoolState>,
    pub style_patcher: RwLock<StyleRefinementPatcher>,
    pub invalidation: InvalidationCoordinator,
    pub active_modal_rects: RwLock<Vec<ClipRectF>>,
}

impl SeamCoordinator {
    pub fn from_locators(locators: &LocatorTable) -> Self {
        let patcher = if locators.style_map.struct_size == STYLE_REFINEMENT_SIZE {
            StyleRefinementPatcher::from_map(locators.style_map.clone())
                .unwrap_or_else(|_| StyleRefinementPatcher::canonical())
        } else {
            StyleRefinementPatcher::canonical()
        };
        Self {
            theme_tokens: RwLock::new(ManaThemeTokens::default()),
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
        {
            let mut guard = self.theme_tokens.write();
            guard.apply_token_map(tokens);
            guard.translucent_root_alpha = translucent_alpha;
        }
        {
            let mut pool = self.palette_pool_state.write();
            pool.pool_80_flushes += 1;
            pool.pool_64_flushes += 1;
        }
        self.invalidation
            .invalidate_all_three_layers(&[], &[], hwnd, None);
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

pub unsafe extern "C" fn sunrise_mana_cx_theme_detour(cx: *mut u8) -> *mut u8 {
    if (cx as usize) >= 0x10000 {
        LATEST_GPUI_APP_PTR.store(cx as *mut c_void, Ordering::Release);
    }
    let orig_raw = ORIG_MANA_CX_THEME.load(Ordering::Acquire);
    if orig_raw.is_null() {
        return std::ptr::null_mut();
    }
    let orig: FnManaCxTheme = unsafe { std::mem::transmute(orig_raw) };
    let res = unsafe { orig(cx) };
    if !res.is_null() {
        unsafe { crate::native_settings::record_wrapped_cx_theme(res) };
    }
    res
}

pub unsafe extern "C" fn sunrise_mana_palette_pool_80_detour(
    out_sret: *mut u8,
    pool_ctx: *mut u8,
    key_ptr: *const u8,
) -> *mut u8 {
    let orig_raw = ORIG_MANA_PALETTE_80.load(Ordering::Acquire);
    if orig_raw.is_null() {
        return out_sret;
    }
    let orig: FnManaPalettePool = unsafe { std::mem::transmute(orig_raw) };
    let res = unsafe { orig(out_sret, pool_ctx, key_ptr) };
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
}

pub unsafe extern "C" fn sunrise_mana_palette_pool_64_detour(
    out_sret: *mut u8,
    pool_ctx: *mut u8,
    key_ptr: *const u8,
) -> *mut u8 {
    let orig_raw = ORIG_MANA_PALETTE_64.load(Ordering::Acquire);
    if orig_raw.is_null() {
        return out_sret;
    }
    let orig: FnManaPalettePool = unsafe { std::mem::transmute(orig_raw) };
    let res = unsafe { orig(out_sret, pool_ctx, key_ptr) };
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
}
