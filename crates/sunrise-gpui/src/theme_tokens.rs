use parking_lot::{Mutex, RwLock};
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::hash::Hasher;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};
use sunrise_abi::{ColorValue, LocatorTable, OFF_MANA_PALETTE_SIZE, RVA_MANA_PALETTE_GET_TOKEN};
use windows::Win32::System::Memory::{
    MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE,
    PAGE_READONLY, PAGE_READWRITE, VirtualQuery,
};
use windows::Win32::UI::WindowsAndMessaging::{
    SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
};

pub const MIN_VALID_USER_PTR: usize = 0x10000;
pub const DEFAULT_MANA_PALETTE_SIZE: usize = 3012;
pub const DEFAULT_THEME_REDUCED_MOTION_OFFSET: usize = 0xB3;
const PALETTE_PROBE_TOKEN: &str = "background-base-lower";

pub type FnManaPaletteGetToken =
    unsafe extern "C" fn(palette: *const c_void, name_ptr: *const u8, name_len: usize) -> *const u32;

static MANA_PALETTE_GET_TOKEN_FN: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static LIVE_PALETTE_PTR: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static LIVE_THEME_PTR: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static MANA_PALETTE_RESOLVED_SIZE: AtomicUsize = AtomicUsize::new(DEFAULT_MANA_PALETTE_SIZE);
static THEME_REDUCED_MOTION_OFFSET: AtomicUsize =
    AtomicUsize::new(DEFAULT_THEME_REDUCED_MOTION_OFFSET);
static REDUCED_MOTION_OVERRIDE: AtomicBool = AtomicBool::new(false);
static HAS_REDUCED_MOTION_OVERRIDE: AtomicBool = AtomicBool::new(false);
static KNOWN_REDUCED_MOTION: Mutex<Option<(Instant, bool)>> = Mutex::new(None);
const REDUCED_MOTION_MAX_AGE: Duration = Duration::from_millis(250);

/// Tokens as Discord's current theme defines them, without the user's CSS on top.
static LIVE_BASE_TOKENS: RwLock<Option<Arc<ManaThemeTokens>>> = RwLock::new(None);
static DEFAULT_THEME_TOKENS: LazyLock<Arc<ManaThemeTokens>> =
    LazyLock::new(|| Arc::new(ManaThemeTokens::default()));
static LIVE_PALETTE_HASH: AtomicU64 = AtomicU64::new(0);
static CURRENT_FRAME_GEN: AtomicU64 = AtomicU64::new(1);
static SYNCED_FRAME_GEN: AtomicU64 = AtomicU64::new(0);
#[cfg(any(test, feature = "test-support"))]
static VIRTUAL_QUERY_CALL_COUNT: AtomicUsize = AtomicUsize::new(0);

/// Discord design tokens the UI kit draws with, sorted by snake_case name.
/// Each entry stores `(snake_case, kebab-case, darker_default_rgba)`.
const NATIVE_TOKENS: &[(&str, &str, u32)] = &[
    ("background_base_low", "background-base-low", 0x202024ff),
    ("background_base_lower", "background-base-lower", 0x1a1a1eff),
    ("background_base_lowest", "background-base-lowest", 0x121214ff),
    ("background_code", "background-code", 0x5865f214),
    ("background_feedback_mod_critical", "background-feedback-mod-critical", 0xd22d3914),
    ("background_feedback_mod_info", "background-feedback-mod-info", 0x0074e314),
    ("background_feedback_mod_positive", "background-feedback-mod-positive", 0x00854514),
    ("background_feedback_mod_warning", "background-feedback-mod-warning", 0xf8a30014),
    ("background_mod_normal", "background-mod-normal", 0x97979f29),
    ("background_mod_strong", "background-mod-strong", 0x97979f33),
    ("background_mod_subtle", "background-mod-subtle", 0x97979f1f),
    ("badge_secondary_background", "badge-secondary-background", 0x97979f29),
    ("badge_secondary_text", "badge-secondary-text", 0xfbfbfbff),
    ("border_feedback_critical", "border-feedback-critical", 0xf87e7aff),
    ("border_feedback_info", "border-feedback-info", 0x66a5f3ff),
    ("border_feedback_positive", "border-feedback-positive", 0x5eb479ff),
    ("border_feedback_warning", "border-feedback-warning", 0xea9800ff),
    ("border_muted", "border-muted", 0x97979f0a),
    ("checkbox_background_default", "checkbox-background-default", 0x00000014),
    ("checkbox_background_hover", "checkbox-background-hover", 0x00000014),
    ("checkbox_background_selected_default", "checkbox-background-selected-default", 0x5865f2ff),
    ("checkbox_background_selected_hover", "checkbox-background-selected-hover", 0x4452bbff),
    ("checkbox_border_default", "checkbox-border-default", 0x97979fa3),
    ("checkbox_border_hover", "checkbox-border-hover", 0x97979fcc),
    ("checkbox_border_selected_default", "checkbox-border-selected-default", 0x97979f1f),
    ("checkbox_icon_active", "checkbox-icon-active", 0xffffffff),
    ("chip_blurple_dark_background", "chip-blurple-dark-background", 0x303e8dff),
    ("chip_blurple_dark_text", "chip-blurple-dark-text", 0xe6eaffff),
    ("chip_gray_dark_background", "chip-gray-dark-background", 0x292a2fff),
    ("chip_gray_dark_text", "chip-gray-dark-text", 0xebecedff),
    ("chip_green_dark_background", "chip-green-dark-background", 0x005428ff),
    ("chip_green_dark_text", "chip-green-dark-text", 0xc8ffd8ff),
    ("control_connected_background_active", "control-connected-background-active", 0x005f30ff),
    ("control_connected_background_default", "control-connected-background-default", 0x008545ff),
    ("control_connected_background_hover", "control-connected-background-hover", 0x006c37ff),
    ("control_connected_border_active", "control-connected-border-active", 0xffffff14),
    ("control_connected_border_default", "control-connected-border-default", 0xffffff14),
    ("control_connected_border_hover", "control-connected-border-hover", 0xffffff14),
    ("control_connected_text_active", "control-connected-text-active", 0xffffffff),
    ("control_connected_text_default", "control-connected-text-default", 0xffffffff),
    ("control_connected_text_hover", "control-connected-text-hover", 0xffffffff),
    ("control_critical_primary_background_active", "control-critical-primary-background-active", 0x971d28ff),
    ("control_critical_primary_background_default", "control-critical-primary-background-default", 0xd22d39ff),
    ("control_critical_primary_background_hover", "control-critical-primary-background-hover", 0xa9232eff),
    ("control_critical_primary_border_active", "control-critical-primary-border-active", 0xffffff14),
    ("control_critical_primary_border_default", "control-critical-primary-border-default", 0xffffff14),
    ("control_critical_primary_border_hover", "control-critical-primary-border-hover", 0xffffff14),
    ("control_critical_primary_text_active", "control-critical-primary-text-active", 0xffffffff),
    ("control_critical_primary_text_default", "control-critical-primary-text-default", 0xffffffff),
    ("control_critical_primary_text_hover", "control-critical-primary-text-hover", 0xffffffff),
    ("control_critical_secondary_background_active", "control-critical-secondary-background-active", 0x97979f33),
    ("control_critical_secondary_background_default", "control-critical-secondary-background-default", 0x97979f1f),
    ("control_critical_secondary_background_hover", "control-critical-secondary-background-hover", 0x97979f29),
    ("control_critical_secondary_border_active", "control-critical-secondary-border-active", 0x97979f0a),
    ("control_critical_secondary_border_default", "control-critical-secondary-border-default", 0x97979f0a),
    ("control_critical_secondary_border_hover", "control-critical-secondary-border-hover", 0x97979f0a),
    ("control_critical_secondary_text_active", "control-critical-secondary-text-active", 0xf87e7aff),
    ("control_critical_secondary_text_default", "control-critical-secondary-text-default", 0xf87e7aff),
    ("control_critical_secondary_text_hover", "control-critical-secondary-text-hover", 0xf87e7aff),
    ("control_icon_only_background_active", "control-icon-only-background-active", 0x97979f33),
    ("control_icon_only_background_hover", "control-icon-only-background-hover", 0x97979f29),
    ("control_icon_only_icon_active", "control-icon-only-icon-active", 0xfbfbfbff),
    ("control_icon_only_icon_default", "control-icon-only-icon-default", 0xabacb2ff),
    ("control_icon_only_icon_hover", "control-icon-only-icon-hover", 0xfbfbfbff),
    ("control_primary_background_active", "control-primary-background-active", 0x3a48a3ff),
    ("control_primary_background_default", "control-primary-background-default", 0x5865f2ff),
    ("control_primary_background_hover", "control-primary-background-hover", 0x4452bbff),
    ("control_primary_border_active", "control-primary-border-active", 0xffffff14),
    ("control_primary_border_default", "control-primary-border-default", 0xffffff14),
    ("control_primary_border_hover", "control-primary-border-hover", 0xffffff14),
    ("control_primary_text_active", "control-primary-text-active", 0xffffffff),
    ("control_primary_text_default", "control-primary-text-default", 0xffffffff),
    ("control_primary_text_hover", "control-primary-text-hover", 0xffffffff),
    ("control_secondary_background_active", "control-secondary-background-active", 0x97979f33),
    ("control_secondary_background_default", "control-secondary-background-default", 0x97979f1f),
    ("control_secondary_background_hover", "control-secondary-background-hover", 0x97979f29),
    ("control_secondary_border_active", "control-secondary-border-active", 0x97979f0a),
    ("control_secondary_border_default", "control-secondary-border-default", 0x97979f0a),
    ("control_secondary_border_hover", "control-secondary-border-hover", 0x97979f0a),
    ("control_secondary_text_active", "control-secondary-text-active", 0xfbfbfbff),
    ("control_secondary_text_default", "control-secondary-text-default", 0xfbfbfbff),
    ("control_secondary_text_hover", "control-secondary-text-hover", 0xfbfbfbff),
    ("icon_default", "icon-default", 0xefeff1ff),
    ("icon_feedback_critical", "icon-feedback-critical", 0xf87e7aff),
    ("icon_feedback_info", "icon-feedback-info", 0x66a5f3ff),
    ("icon_feedback_positive", "icon-feedback-positive", 0x5eb479ff),
    ("icon_feedback_warning", "icon-feedback-warning", 0xea9800ff),
    ("icon_muted", "icon-muted", 0x96979eff),
    ("icon_status_dnd", "icon-status-dnd", 0xd83a42ff),
    ("icon_status_idle", "icon-status-idle", 0xca9654ff),
    ("icon_status_online", "icon-status-online", 0x43a25aff),
    ("icon_strong", "icon-strong", 0xfbfbfbff),
    ("icon_subtle", "icon-subtle", 0xabacb2ff),
    ("input_background_default", "input-background-default", 0x0000001f),
    ("input_background_error_default", "input-background-error-default", 0xd22d390a),
    ("input_border_active", "input-border-active", 0x5865f2ff),
    ("input_border_default", "input-border-default", 0x97979f33),
    ("input_border_error_default", "input-border-error-default", 0xf87e7aff),
    ("input_icon_default", "input-icon-default", 0xabacb2ff),
    ("input_placeholder_text_default", "input-placeholder-text-default", 0x8f9097ff),
    ("input_text_default", "input-text-default", 0xefeff1ff),
    ("interactive_background_active", "interactive-background-active", 0x97979f29),
    ("interactive_background_hover", "interactive-background-hover", 0x97979f1f),
    ("interactive_background_selected", "interactive-background-selected", 0x97979f33),
    ("interactive_text_active", "interactive-text-active", 0xfbfbfbff),
    ("interactive_text_default", "interactive-text-default", 0xabacb2ff),
    ("interactive_text_hover", "interactive-text-hover", 0xfbfbfbff),
    ("progressbar_indicator_background", "progressbar-indicator-background", 0x5865f2ff),
    ("progressbar_track_background", "progressbar-track-background", 0x97979f33),
    ("radio_background_default", "radio-background-default", 0x00000014),
    ("radio_background_selected_default", "radio-background-selected-default", 0x5865f2ff),
    ("radio_background_selected_hover", "radio-background-selected-hover", 0x4452bbff),
    ("radio_border_default", "radio-border-default", 0x97979fa3),
    ("radio_border_hover", "radio-border-hover", 0x97979fcc),
    ("radio_border_selected_default", "radio-border-selected-default", 0x97979f1f),
    ("radio_thumb_background_active", "radio-thumb-background-active", 0xffffffff),
    ("slider_indicator_background", "slider-indicator-background", 0x5865f2ff),
    ("slider_track_background", "slider-track-background", 0x474851ff),
    ("switch_background_active", "switch-background-active", 0x3a48a3ff),
    ("switch_background_default", "switch-background-default", 0x0000001f),
    ("switch_background_hover", "switch-background-hover", 0x0000001f),
    ("switch_background_selected_default", "switch-background-selected-default", 0x5865f2ff),
    ("switch_background_selected_hover", "switch-background-selected-hover", 0x4452bbff),
    ("switch_border_default", "switch-border-default", 0x97979f33),
    ("switch_border_hover", "switch-border-hover", 0x97979f66),
    ("switch_border_selected_default", "switch-border-selected-default", 0x97979f1f),
    ("switch_thumb_background_default", "switch-thumb-background-default", 0xffffffff),
    ("switch_thumb_background_selected_default", "switch-thumb-background-selected-default", 0xffffffff),
    ("switch_thumb_icon_active", "switch-thumb-icon-active", 0x5865f2ff),
    ("switch_thumb_icon_default", "switch-thumb-icon-default", 0x2f3035ff),
    ("text_brand", "text-brand", 0x798df9ff),
    ("text_feedback_critical", "text-feedback-critical", 0xf87e7aff),
    ("text_feedback_info", "text-feedback-info", 0x66a5f3ff),
    ("text_feedback_positive", "text-feedback-positive", 0x5eb479ff),
    ("text_feedback_warning", "text-feedback-warning", 0xea9800ff),
    ("text_link", "text-link", 0x4d96eeff),
    ("text_strong", "text-strong", 0xfbfbfbff),
    ("text_subtle", "text-subtle", 0xabacb2ff),
];

fn native_token_index(name: &str) -> Option<usize> {
    NATIVE_TOKENS.binary_search_by(|(n, _, _)| (*n).cmp(name)).ok()
}

/// A Discord token by its own name, written with underscores.
pub fn mana(name: &str) -> ColorValue {
    debug_assert!(native_token_index(name).is_some(), "unknown Mana token {name}");
    ColorValue::Token(name.to_owned())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ColorToken {
    BgBase,
    BgPrimary,
    BgSecondary,
    BgTertiary,
    BgFloating,
    SurfaceCard,
    SurfaceHover,
    SurfaceHigh,
    SurfaceHigher,
    SurfaceHighest,
    ModalBg,
    ModalFooterBg,
    Scrim,
    InputBg,
    TextPrimary,
    TextSecondary,
    TextMuted,
    InteractiveDefault,
    InteractiveHover,
    BorderSubtle,
    BorderNormal,
    BorderStrong,
    BorderFocus,
    Brand,
    BrandHover,
    GreenToggle,
    GreenToggleHover,
    Positive,
    Warning,
    Danger,
    BadgeBg,
    Transparent,
    Rgba([u8; 4]),
    Named(String),
}

impl ColorToken {
    pub fn parse(raw: &str) -> Self {
        let trimmed = raw.trim();
        if trimmed.eq_ignore_ascii_case("transparent") {
            return Self::Transparent;
        }
        if let Some(rgba) = parse_css_rgba_token(trimmed) {
            return Self::Rgba(rgba);
        }
        let inner = trimmed
            .strip_prefix("var(")
            .and_then(|s| s.strip_suffix(')'))
            .map(str::trim)
            .unwrap_or(trimmed);
        let norm = inner
            .trim_start_matches("--")
            .replace(['-', '.'], "_")
            .to_ascii_lowercase();
        match norm.as_str() {
            "bg_base" | "background_base" | "background_base_lower" => Self::BgBase,
            "background_primary" | "bg_primary" => Self::BgPrimary,
            "background_secondary" | "bg_secondary" | "bg_secondary_alt" => Self::BgSecondary,
            "background_tertiary" | "bg_tertiary" => Self::BgTertiary,
            "bg_floating" | "background_floating" => Self::BgFloating,
            "surface_card" | "card_bg" => Self::SurfaceCard,
            "surface_hover" | "card_hover" => Self::SurfaceHover,
            "surface_high" | "background_surface_high" => Self::SurfaceHigh,
            "surface_higher" | "background_surface_higher" => Self::SurfaceHigher,
            "surface_highest" | "background_surface_highest" => Self::SurfaceHighest,
            "modal_bg" | "modal_background" | "surface_modal" => Self::ModalBg,
            "modal_footer_bg" | "modal_footer_background" => Self::ModalFooterBg,
            "scrim" | "background_scrim" | "context_menu_backdrop_background" => Self::Scrim,
            "input_bg" | "bg_input" | "channeltextarea_background" | "bg_channel_textarea" => {
                Self::InputBg
            }
            "text_primary" | "text_normal" | "text_header_primary" | "text_default" => {
                Self::TextPrimary
            }
            "text_secondary" | "text_header_secondary" | "text_subtle" => Self::TextSecondary,
            "text_muted" | "text_channels_default" => Self::TextMuted,
            "interactive_normal" | "interactive_default" | "interactive_text_default" => {
                Self::InteractiveDefault
            }
            "interactive_hover" | "interactive_active" | "interactive_text_hover" => {
                Self::InteractiveHover
            }
            "border_subtle" => Self::BorderSubtle,
            "border_normal" => Self::BorderNormal,
            "border_strong" => Self::BorderStrong,
            "border_focus" | "input_border_active" => Self::BorderFocus,
            "brand" | "brand_experiment" | "brand_500" | "brand_primary" | "accent" => Self::Brand,
            "brand_hover" | "brand_560" => Self::BrandHover,
            "green_toggle" | "toggle_on" => Self::GreenToggle,
            "green_toggle_hover" | "toggle_on_hover" => Self::GreenToggleHover,
            "positive" | "status_positive" | "text_positive" | "status_success" | "success" => {
                Self::Positive
            }
            "warning" | "status_warning" | "text_warning" => Self::Warning,
            "danger" | "status_danger" | "text_danger" | "error" => Self::Danger,
            "badge_bg" => Self::BadgeBg,
            _ => Self::Named(norm),
        }
    }

    pub fn to_color_value(&self) -> ColorValue {
        match self {
            Self::Transparent => ColorValue::Rgba(0, 0, 0, 0),
            Self::Rgba([r, g, b, a]) => ColorValue::Rgba(*r, *g, *b, *a),
            Self::BgBase => ColorValue::Token("background_base".to_owned()),
            Self::BgPrimary => ColorValue::Token("background_primary".to_owned()),
            Self::BgSecondary => ColorValue::Token("background_secondary".to_owned()),
            Self::BgTertiary => ColorValue::Token("background_tertiary".to_owned()),
            Self::BgFloating => ColorValue::Token("bg_floating".to_owned()),
            Self::SurfaceCard => ColorValue::Token("surface_card".to_owned()),
            Self::SurfaceHover => ColorValue::Token("surface_hover".to_owned()),
            Self::SurfaceHigh => ColorValue::Token("background_surface_high".to_owned()),
            Self::SurfaceHigher => ColorValue::Token("background_surface_higher".to_owned()),
            Self::SurfaceHighest => ColorValue::Token("background_surface_highest".to_owned()),
            Self::ModalBg => ColorValue::Token("modal_background".to_owned()),
            Self::ModalFooterBg => ColorValue::Token("modal_footer_background".to_owned()),
            Self::Scrim => ColorValue::Token("background_scrim".to_owned()),
            Self::InputBg => ColorValue::Token("channeltextarea_background".to_owned()),
            Self::TextPrimary => ColorValue::Token("text_normal".to_owned()),
            Self::TextSecondary => ColorValue::Token("text_secondary".to_owned()),
            Self::TextMuted => ColorValue::Token("text_muted".to_owned()),
            Self::InteractiveDefault => ColorValue::Token("interactive_text_default".to_owned()),
            Self::InteractiveHover => ColorValue::Token("interactive_hover".to_owned()),
            Self::BorderSubtle => ColorValue::Token("border_subtle".to_owned()),
            Self::BorderNormal => ColorValue::Token("border_normal".to_owned()),
            Self::BorderStrong => ColorValue::Token("border_strong".to_owned()),
            Self::BorderFocus => ColorValue::Token("border_focus".to_owned()),
            Self::Brand => ColorValue::Token("brand_experiment".to_owned()),
            Self::BrandHover => ColorValue::Token("brand_hover".to_owned()),
            Self::GreenToggle => ColorValue::Token("green_toggle".to_owned()),
            Self::GreenToggleHover => ColorValue::Token("green_toggle_hover".to_owned()),
            Self::Positive => ColorValue::Token("status_positive".to_owned()),
            Self::Warning => ColorValue::Token("status_warning".to_owned()),
            Self::Danger => ColorValue::Token("status_danger".to_owned()),
            Self::BadgeBg => ColorValue::Token("badge_bg".to_owned()),
            Self::Named(s) => ColorValue::Token(s.clone()),
        }
    }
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
    pub background_base: [u8; 4],
    pub background_surface_high: [u8; 4],
    pub background_surface_higher: [u8; 4],
    pub background_surface_highest: [u8; 4],
    pub modal_background: [u8; 4],
    pub modal_footer_background: [u8; 4],
    pub background_scrim: [u8; 4],
    pub surface_card: [u8; 4],
    pub surface_hover: [u8; 4],
    pub input_background: [u8; 4],
    pub text_secondary: [u8; 4],
    pub interactive_text_default: [u8; 4],
    pub border_subtle: [u8; 4],
    pub border_normal: [u8; 4],
    pub border_strong: [u8; 4],
    pub border_focus: [u8; 4],
    pub brand_hover: [u8; 4],
    pub green_toggle: [u8; 4],
    pub green_toggle_hover: [u8; 4],
    pub badge_background: [u8; 4],
    pub white: [u8; 4],
    native: [[u8; 4]; NATIVE_TOKENS.len()],
    pub reduced_motion: bool,
    pub resolved_from_live_palette: bool,
}

impl Default for ManaThemeTokens {
    fn default() -> Self {
        Self {
            background_primary: [0x1A, 0x1A, 0x1E, 0xFF],
            background_secondary: [0x20, 0x20, 0x24, 0xFF],
            background_tertiary: [0x12, 0x12, 0x14, 0xFF],
            text_normal: [0xEF, 0xEF, 0xF1, 0xFF],
            text_muted: [0x96, 0x97, 0x9E, 0xFF],
            brand_experiment: [88, 101, 242, 255],
            interactive_normal: [0xAB, 0xAC, 0xB2, 0xFF],
            interactive_hover: [0xFB, 0xFB, 0xFB, 0xFF],
            channeltextarea_background: [0x00, 0x00, 0x00, 0x1F],
            status_positive: [0x3D, 0x9E, 0x60, 0xFF],
            status_warning: [0xFD, 0xB8, 0x33, 0xFF],
            status_danger: [0xDA, 0x3E, 0x44, 0xFF],
            translucent_root_alpha: None,
            custom_overrides: BTreeMap::new(),
            background_base: [0x1A, 0x1A, 0x1E, 0xFF],
            background_surface_high: [0x24, 0x24, 0x29, 0xFF],
            background_surface_higher: [0x28, 0x28, 0x2D, 0xFF],
            background_surface_highest: [0x2C, 0x2D, 0x32, 0xFF],
            modal_background: [0x24, 0x24, 0x29, 0xFF],
            modal_footer_background: [0x24, 0x24, 0x29, 0xFF],
            background_scrim: [0x00, 0x00, 0x00, 0xB8],
            surface_card: [0x97, 0x97, 0x9F, 0x1F],
            surface_hover: [0x97, 0x97, 0x9F, 0x1F],
            input_background: [0x00, 0x00, 0x00, 0x1F],
            text_secondary: [0xAB, 0xAC, 0xB2, 0xFF],
            interactive_text_default: [0xAB, 0xAC, 0xB2, 0xFF],
            border_subtle: [0x97, 0x97, 0x9F, 0x1F],
            border_normal: [0x97, 0x97, 0x9F, 0x33],
            border_strong: [0x97, 0x97, 0x9F, 0x70],
            border_focus: [0x6A, 0xA8, 0xF4, 0xFF],
            brand_hover: [0x44, 0x52, 0xBB, 0xFF],
            green_toggle: [0x3D, 0x9E, 0x60, 0xFF],
            green_toggle_hover: [0x00, 0x85, 0x45, 0xFF],
            badge_background: [0x58, 0x65, 0xF2, 0x30],
            white: [0xFF, 0xFF, 0xFF, 0xFF],
            native: std::array::from_fn(|i| NATIVE_TOKENS[i].2.to_be_bytes()),
            reduced_motion: false,
            resolved_from_live_palette: false,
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
                "background_base" | "bg_base" | "background_base_lower" => {
                    self.background_base = rgba;
                }
                "background_primary" | "bg_primary" => self.background_primary = rgba,
                "background_secondary" | "bg_secondary" | "bg_secondary_alt" => {
                    self.background_secondary = rgba;
                    self.surface_card = rgba;
                }
                "background_tertiary" | "bg_tertiary" | "bg_floating" => {
                    self.background_tertiary = rgba;
                }
                "background_surface_high" | "surface_high" => self.background_surface_high = rgba,
                "background_surface_higher" | "surface_higher" => {
                    self.background_surface_higher = rgba;
                }
                "background_surface_highest" | "surface_highest" => {
                    self.background_surface_highest = rgba;
                }
                "modal_background" | "modal_bg" => self.modal_background = rgba,
                "modal_footer_background" | "modal_footer_bg" => {
                    self.modal_footer_background = rgba;
                }
                "background_scrim" | "scrim" => self.background_scrim = rgba,
                "surface_card" => self.surface_card = rgba,
                "surface_hover" => self.surface_hover = rgba,
                "text_normal" | "text_primary" | "text_header_primary" | "text_default" => {
                    self.text_normal = rgba;
                }
                "text_secondary" | "text_header_secondary" | "text_subtle" => {
                    self.text_secondary = rgba;
                }
                "text_muted" | "text_channels_default" => self.text_muted = rgba,
                "brand_experiment" | "brand_500" | "brand_primary" | "accent" => {
                    self.brand_experiment = rgba;
                }
                "brand_hover" | "brand_560" => self.brand_hover = rgba,
                "interactive_normal" => self.interactive_normal = rgba,
                "interactive_text_default" => self.interactive_text_default = rgba,
                "interactive_hover" | "interactive_active" => self.interactive_hover = rgba,
                "channeltextarea_background" | "bg_channel_textarea" | "bg_input" => {
                    self.channeltextarea_background = rgba;
                    self.input_background = rgba;
                }
                "border_subtle" => self.border_subtle = rgba,
                "border_normal" => self.border_normal = rgba,
                "border_strong" => self.border_strong = rgba,
                "border_focus" | "input_border_active" => self.border_focus = rgba,
                "status_positive" | "text_positive" => self.status_positive = rgba,
                "status_warning" | "text_warning" => self.status_warning = rgba,
                "status_danger" | "text_danger" => self.status_danger = rgba,
                "green_toggle" => self.green_toggle = rgba,
                "green_toggle_hover" => self.green_toggle_hover = rgba,
                _ => {
                    self.custom_overrides.insert(norm, rgba);
                }
            }
        }
    }

    pub fn color(&self, token: &ColorToken) -> [u8; 4] {
        match token {
            ColorToken::BgBase => self.background_base,
            ColorToken::BgPrimary => self.background_primary,
            ColorToken::BgSecondary => self.background_secondary,
            ColorToken::BgTertiary | ColorToken::BgFloating => self.background_tertiary,
            ColorToken::SurfaceCard => self.surface_card,
            ColorToken::SurfaceHover => self.surface_hover,
            ColorToken::SurfaceHigh => self.background_surface_high,
            ColorToken::SurfaceHigher => self.background_surface_higher,
            ColorToken::SurfaceHighest => self.background_surface_highest,
            ColorToken::ModalBg => self.modal_background,
            ColorToken::ModalFooterBg => self.modal_footer_background,
            ColorToken::Scrim => self.background_scrim,
            ColorToken::InputBg => self.input_background,
            ColorToken::TextPrimary => self.text_normal,
            ColorToken::TextSecondary => self.text_secondary,
            ColorToken::TextMuted => self.text_muted,
            ColorToken::InteractiveDefault => self.interactive_text_default,
            ColorToken::InteractiveHover => self.interactive_hover,
            ColorToken::BorderSubtle => self.border_subtle,
            ColorToken::BorderNormal => self.border_normal,
            ColorToken::BorderStrong => self.border_strong,
            ColorToken::BorderFocus => self.border_focus,
            ColorToken::Brand => self.brand_experiment,
            ColorToken::BrandHover => self.brand_hover,
            ColorToken::GreenToggle => self.green_toggle,
            ColorToken::GreenToggleHover => self.green_toggle_hover,
            ColorToken::Positive => self.status_positive,
            ColorToken::Warning => self.status_warning,
            ColorToken::Danger => self.status_danger,
            ColorToken::BadgeBg => self.badge_background,
            ColorToken::Transparent => [0, 0, 0, 0],
            ColorToken::Rgba(c) => *c,
            ColorToken::Named(name) => self.named_color(name).unwrap_or(self.text_normal),
        }
    }

    fn named_color(&self, name: &str) -> Option<[u8; 4]> {
        self.custom_overrides
            .get(name)
            .copied()
            .or_else(|| native_token_index(name).map(|i| self.native[i]))
            .or_else(|| {
                let dashed = name.replace('_', "-");
                unsafe { query_live_palette_token_rgba(latest_mana_palette_ptr(), &dashed) }
            })
    }

    pub fn resolve_color(&self, value: &ColorValue) -> Option<[u8; 4]> {
        match value {
            ColorValue::Rgba(r, g, b, a) => Some([*r, *g, *b, *a]),
            ColorValue::Token(name) => {
                if let Some(rgba) = parse_css_rgba_token(name) {
                    return Some(rgba);
                }
                match ColorToken::parse(name) {
                    ColorToken::Named(norm) => self.named_color(&norm),
                    other => Some(self.color(&other)),
                }
            }
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn native_color_at_for_tests(&self, idx: usize) -> [u8; 4] {
        self.native[idx]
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

pub fn install_mana_palette_resolver_from_locators(
    module_base: usize,
    locators: &LocatorTable,
    wrap: impl Fn(usize) -> usize,
) {
    if module_base >= MIN_VALID_USER_PTR {
        if let Some(rva) = locators.rva(RVA_MANA_PALETTE_GET_TOKEN) {
            if rva > 0 {
                let va = wrap(module_base.saturating_add(rva as usize));
                MANA_PALETTE_GET_TOKEN_FN.store(va as *mut c_void, Ordering::Release);
            }
        }
    }
    if let Some(sz) = locators.offset(OFF_MANA_PALETTE_SIZE) {
        if sz >= 256 && sz <= 65536 {
            MANA_PALETTE_RESOLVED_SIZE.store(sz, Ordering::Release);
        }
    }
}

pub fn install_mana_palette_token_fn(fn_ptr: *mut c_void, palette_size: Option<usize>) {
    if !fn_ptr.is_null() {
        MANA_PALETTE_GET_TOKEN_FN.store(fn_ptr, Ordering::Release);
    }
    if let Some(sz) = palette_size {
        if sz >= 256 && sz <= 65536 {
            MANA_PALETTE_RESOLVED_SIZE.store(sz, Ordering::Release);
        }
    }
}

pub fn is_mana_palette_token_resolver_installed() -> bool {
    !MANA_PALETTE_GET_TOKEN_FN.load(Ordering::Acquire).is_null()
}

pub fn set_reduced_motion_offset(offset: usize) {
    if offset > 0 && offset <= 1024 {
        THEME_REDUCED_MOTION_OFFSET.store(offset, Ordering::Release);
        *KNOWN_REDUCED_MOTION.lock() = None;
    }
}

pub fn set_reduced_motion_override_for_tests(enabled: Option<bool>) {
    match enabled {
        Some(v) => {
            REDUCED_MOTION_OVERRIDE.store(v, Ordering::Release);
            HAS_REDUCED_MOTION_OVERRIDE.store(true, Ordering::Release);
        }
        None => {
            HAS_REDUCED_MOTION_OVERRIDE.store(false, Ordering::Release);
        }
    }
}

pub fn is_reduced_motion_enabled() -> bool {
    if HAS_REDUCED_MOTION_OVERRIDE.load(Ordering::Acquire) {
        return REDUCED_MOTION_OVERRIDE.load(Ordering::Acquire);
    }
    let now = Instant::now();
    let mut known = KNOWN_REDUCED_MOTION.lock();
    if let Some((at, value)) = *known {
        if now.saturating_duration_since(at) < REDUCED_MOTION_MAX_AGE {
            return value;
        }
    }
    let value = look_up_reduced_motion();
    *known = Some((now, value));
    value
}

fn look_up_reduced_motion() -> bool {
    let theme_ptr = LIVE_THEME_PTR.load(Ordering::Acquire) as *const u8;
    let off = THEME_REDUCED_MOTION_OFFSET.load(Ordering::Acquire);
    if is_readable_range(theme_ptr, off + 1) {
        let val = unsafe { *theme_ptr.add(off) };
        if val <= 1 {
            return val != 0;
        }
    }
    let mut client_anim = 1i32;
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some(&mut client_anim as *mut i32 as *mut c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    if ok.is_ok() {
        return client_anim == 0;
    }
    false
}

pub fn latest_mana_palette_ptr() -> *const c_void {
    LIVE_PALETTE_PTR.load(Ordering::Acquire) as *const c_void
}

pub fn latest_mana_theme_ptr() -> *const c_void {
    LIVE_THEME_PTR.load(Ordering::Acquire) as *const c_void
}

pub fn current_live_tokens_arc() -> Arc<ManaThemeTokens> {
    match crate::seams::global_seam_coordinator() {
        Some(seams) => Arc::clone(&seams.theme_tokens.read()),
        None => live_base_tokens_arc(),
    }
}

pub fn current_live_tokens() -> ManaThemeTokens {
    (*current_live_tokens_arc()).clone()
}

/// Discord's theme without user CSS, or the built-in Darker colours before one has been seen.
pub fn live_base_tokens_arc() -> Arc<ManaThemeTokens> {
    LIVE_BASE_TOKENS
        .read()
        .clone()
        .unwrap_or_else(|| Arc::clone(&DEFAULT_THEME_TOKENS))
}

/// Discord's theme without user CSS, or the built-in Darker colours before one has been seen.
pub fn live_base_tokens() -> ManaThemeTokens {
    (*live_base_tokens_arc()).clone()
}

/// Advances the shared frame generation so the next UI caller in the new frame probes the live
/// palette at most once.
pub fn on_theme_frame_committed() {
    CURRENT_FRAME_GEN.fetch_add(1, Ordering::Release);
}

pub unsafe fn unwrap_palette_from_cx_theme(wrapped_ret: *const u8) -> *const c_void {
    if !is_readable_range(wrapped_ret, 0x20) {
        return std::ptr::null();
    }
    unsafe { unwrap_theme_fields(wrapped_ret) }
}

unsafe fn unwrap_theme_fields(theme: *const u8) -> *const c_void {
    let tag = unsafe { std::ptr::read_unaligned(theme.add(0x10) as *const usize) };
    let inner = unsafe { std::ptr::read_unaligned(theme.add(0x18) as *const usize) };
    if inner < MIN_VALID_USER_PTR {
        return std::ptr::null();
    }
    let unwrapped = match tag {
        0 => inner,
        2 => inner.saturating_add(0x10),
        _ => inner.saturating_add(0x70),
    };
    unwrapped as *const c_void
}

/// Called with every theme lookup Discord makes, thousands of times per frame, so the common
/// case has to stay at two loads and a compare.
pub unsafe fn record_live_cx_theme(theme: *const u8) -> Option<*const c_void> {
    if (theme as usize) < MIN_VALID_USER_PTR {
        return None;
    }
    let known = LIVE_PALETTE_PTR.load(Ordering::Acquire);
    if !known.is_null()
        && LIVE_THEME_PTR.load(Ordering::Acquire) == theme as *mut c_void
        && unsafe { unwrap_theme_fields(theme) } == known as *const c_void
    {
        return Some(known);
    }
    let palette = unsafe { unwrap_palette_from_cx_theme(theme) };
    if (palette as usize) < MIN_VALID_USER_PTR {
        return None;
    }
    if LIVE_THEME_PTR.swap(theme as *mut c_void, Ordering::AcqRel) != theme as *mut c_void {
        *KNOWN_REDUCED_MOTION.lock() = None;
    }
    LIVE_PALETTE_PTR.store(palette as *mut c_void, Ordering::Release);
    if LIVE_PALETTE_HASH.load(Ordering::Acquire) == 0 {
        sync_live_tokens_if_changed_inner(true);
    }
    Some(palette)
}

/// Re-reads Discord's palette if its colours changed. A theme switch can reuse the same memory,
/// so the pointer alone does not tell. Coalesced to at most one check per committed frame.
pub fn sync_live_tokens_if_changed() -> bool {
    sync_live_tokens_if_changed_inner(false)
}

fn sync_live_tokens_if_changed_inner(force: bool) -> bool {
    let frame_gen = CURRENT_FRAME_GEN.load(Ordering::Acquire);
    let prev = SYNCED_FRAME_GEN.swap(frame_gen, Ordering::AcqRel);
    if !force && prev == frame_gen {
        return false;
    }
    let palette = LIVE_PALETTE_PTR.load(Ordering::Acquire) as *const u8;
    let size = MANA_PALETTE_RESOLVED_SIZE.load(Ordering::Acquire);
    if MANA_PALETTE_GET_TOKEN_FN.load(Ordering::Acquire).is_null()
        || !is_readable_range(palette, size)
    {
        return false;
    }
    let mut hasher = rustc_hash::FxHasher::default();
    hasher.write(unsafe { std::slice::from_raw_parts(palette, size) });
    let reduced_motion = is_reduced_motion_enabled();
    hasher.write_u8(reduced_motion as u8);
    let hash = hasher.finish().max(1);
    if LIVE_PALETTE_HASH.swap(hash, Ordering::AcqRel) == hash {
        return false;
    }
    let mut tokens = ManaThemeTokens::default();
    if unsafe {
        sync_tokens_from_live_palette_with_region(palette as *const c_void, size, &mut tokens, true)
    } == 0
    {
        return false;
    }
    tokens.reduced_motion = reduced_motion;
    *LIVE_BASE_TOKENS.write() = Some(Arc::new(tokens));
    if let Some(seams) = crate::seams::global_seam_coordinator() {
        seams.rebuild_theme_tokens();
    }
    true
}

fn is_readable_range(ptr: *const u8, len: usize) -> bool {
    let addr = ptr as usize;
    if addr < MIN_VALID_USER_PTR || len == 0 {
        return false;
    }
    #[cfg(any(test, feature = "test-support"))]
    VIRTUAL_QUERY_CALL_COUNT.fetch_add(1, Ordering::Relaxed);
    let mut mbi = MEMORY_BASIC_INFORMATION::default();
    let queried = unsafe {
        VirtualQuery(
            Some(ptr as *const c_void),
            &mut mbi,
            std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
        )
    };
    if queried == 0 || mbi.State != MEM_COMMIT {
        return false;
    }
    let readable = matches!(
        mbi.Protect,
        PAGE_READONLY | PAGE_READWRITE | PAGE_EXECUTE_READ | PAGE_EXECUTE_READWRITE
    );
    let region_end = (mbi.BaseAddress as usize).saturating_add(mbi.RegionSize);
    readable && region_end >= addr.saturating_add(len)
}

/// Queries a token from a palette whose `[palette_ptr, palette_ptr + palette_sz)` range has
/// already been validated with `is_readable_range`. Strictly bounds-checks the returned slot
/// pointer against `[palette_ptr, palette_ptr + palette_sz)` without issuing `VirtualQuery`.
unsafe fn query_live_palette_token_rgba_unchecked_region(
    get_token: FnManaPaletteGetToken,
    palette_ptr: *const c_void,
    palette_sz: usize,
    token_name: &str,
) -> Option<[u8; 4]> {
    let slot_ptr = unsafe { get_token(palette_ptr, token_name.as_ptr(), token_name.len()) };
    let slot_addr = slot_ptr as usize;
    let base_addr = palette_ptr as usize;
    if slot_addr < MIN_VALID_USER_PTR
        || palette_sz < 4
        || slot_addr < base_addr
        || slot_addr - base_addr > palette_sz - 4
    {
        return None;
    }
    let packed = unsafe { std::ptr::read_unaligned(slot_ptr) };
    let rgba = packed.to_be_bytes();
    if rgba[3] == 0 {
        return None;
    }
    Some(rgba)
}

pub unsafe fn query_live_palette_token_rgba(
    palette_ptr: *const c_void,
    token_name: &str,
) -> Option<[u8; 4]> {
    let raw_fn = MANA_PALETTE_GET_TOKEN_FN.load(Ordering::Acquire);
    if raw_fn.is_null() {
        return None;
    }
    let palette_sz = MANA_PALETTE_RESOLVED_SIZE.load(Ordering::Acquire);
    if !is_readable_range(palette_ptr as *const u8, palette_sz.min(256)) {
        return None;
    }
    let get_token: FnManaPaletteGetToken = unsafe { std::mem::transmute(raw_fn) };
    let slot_ptr = unsafe { get_token(palette_ptr, token_name.as_ptr(), token_name.len()) };
    if (slot_ptr as usize) < MIN_VALID_USER_PTR {
        return None;
    }
    let slot_addr = slot_ptr as usize;
    let base_addr = palette_ptr as usize;
    if slot_addr < base_addr || slot_addr.saturating_sub(base_addr) + 4 > palette_sz {
        return None;
    }
    if !is_readable_range(slot_ptr as *const u8, 4) {
        return None;
    }
    let packed = unsafe { std::ptr::read_unaligned(slot_ptr) };
    let rgba = packed.to_be_bytes();
    if rgba[3] == 0 {
        return None;
    }
    Some(rgba)
}

pub unsafe fn sync_tokens_from_live_palette(
    palette_ptr: *const c_void,
    tokens: &mut ManaThemeTokens,
) -> usize {
    let palette_sz = MANA_PALETTE_RESOLVED_SIZE.load(Ordering::Acquire);
    unsafe { sync_tokens_from_live_palette_with_region(palette_ptr, palette_sz, tokens, false) }
}

unsafe fn sync_tokens_from_live_palette_with_region(
    palette_ptr: *const c_void,
    palette_sz: usize,
    tokens: &mut ManaThemeTokens,
    initial_region_validated: bool,
) -> usize {
    let raw_fn = MANA_PALETTE_GET_TOKEN_FN.load(Ordering::Acquire);
    if raw_fn.is_null() {
        return 0;
    }
    let get_token: FnManaPaletteGetToken = unsafe { std::mem::transmute(raw_fn) };

    let mut active_palette = palette_ptr;
    let mut region_valid =
        initial_region_validated || is_readable_range(active_palette as *const u8, palette_sz);
    let probe_ok = region_valid
        && unsafe {
            query_live_palette_token_rgba_unchecked_region(
                get_token,
                active_palette,
                palette_sz,
                PALETTE_PROBE_TOKEN,
            )
        }
        .is_some();

    if !probe_ok {
        let plus_10 = (palette_ptr as usize).saturating_add(0x10) as *const c_void;
        if is_readable_range(plus_10 as *const u8, palette_sz)
            && unsafe {
                query_live_palette_token_rgba_unchecked_region(
                    get_token,
                    plus_10,
                    palette_sz,
                    PALETTE_PROBE_TOKEN,
                )
            }
            .is_some()
        {
            active_palette = plus_10;
            region_valid = true;
        }
    }

    if !region_valid {
        return 0;
    }

    let queries: &[(&str, fn(&mut ManaThemeTokens, [u8; 4]))] = &[
        ("background-base-lower", |t, c| {
            t.background_base = c;
            t.background_primary = c;
        }),
        ("background-base-low", |t, c| t.background_secondary = c),
        ("background-base-lowest", |t, c| t.background_tertiary = c),
        ("background-mod-subtle", |t, c| t.surface_card = c),
        ("background-surface-high", |t, c| t.background_surface_high = c),
        ("background-surface-higher", |t, c| t.background_surface_higher = c),
        ("background-surface-highest", |t, c| t.background_surface_highest = c),
        ("interactive-background-hover", |t, c| t.surface_hover = c),
        ("modal-background", |t, c| t.modal_background = c),
        ("modal-footer-background", |t, c| t.modal_footer_background = c),
        ("background-scrim", |t, c| t.background_scrim = c),
        ("input-background-default", |t, c| {
            t.input_background = c;
            t.channeltextarea_background = c;
        }),
        ("text-default", |t, c| t.text_normal = c),
        ("text-subtle", |t, c| t.text_secondary = c),
        ("text-muted", |t, c| t.text_muted = c),
        ("interactive-text-default", |t, c| {
            t.interactive_text_default = c;
            t.interactive_normal = c;
        }),
        ("interactive-text-hover", |t, c| t.interactive_hover = c),
        ("border-subtle", |t, c| t.border_subtle = c),
        ("border-normal", |t, c| t.border_normal = c),
        ("border-strong", |t, c| t.border_strong = c),
        ("border-focus", |t, c| t.border_focus = c),
        ("control-primary-background-default", |t, c| t.brand_experiment = c),
        ("control-primary-background-hover", |t, c| t.brand_hover = c),
        ("status-positive", |t, c| t.status_positive = c),
        ("status-warning", |t, c| t.status_warning = c),
        ("status-danger", |t, c| t.status_danger = c),
    ];

    let mut matched = 0usize;
    for &(name, apply) in queries {
        if let Some(rgba) = unsafe {
            query_live_palette_token_rgba_unchecked_region(
                get_token,
                active_palette,
                palette_sz,
                name,
            )
        } {
            apply(tokens, rgba);
            matched += 1;
        }
    }
    for (i, &(_, dashed, _)) in NATIVE_TOKENS.iter().enumerate() {
        if let Some(rgba) = unsafe {
            query_live_palette_token_rgba_unchecked_region(
                get_token,
                active_palette,
                palette_sz,
                dashed,
            )
        } {
            tokens.native[i] = rgba;
        }
    }
    if matched >= 3 {
        tokens.resolved_from_live_palette = true;
    }
    matched
}

#[cfg(any(test, feature = "test-support"))]
pub fn virtual_query_call_count() -> usize {
    VIRTUAL_QUERY_CALL_COUNT.load(Ordering::Relaxed)
}

#[cfg(any(test, feature = "test-support"))]
pub fn reset_virtual_query_call_count() {
    VIRTUAL_QUERY_CALL_COUNT.store(0, Ordering::Relaxed);
}

#[cfg(any(test, feature = "test-support"))]
pub fn set_live_palette_ptr_for_tests(ptr: *const c_void) {
    LIVE_PALETTE_PTR.store(ptr as *mut c_void, Ordering::Release);
}

#[cfg(any(test, feature = "test-support"))]
pub fn reset_theme_sync_state_for_tests() {
    MANA_PALETTE_GET_TOKEN_FN.store(std::ptr::null_mut(), Ordering::Release);
    LIVE_PALETTE_PTR.store(std::ptr::null_mut(), Ordering::Release);
    LIVE_THEME_PTR.store(std::ptr::null_mut(), Ordering::Release);
    MANA_PALETTE_RESOLVED_SIZE.store(DEFAULT_MANA_PALETTE_SIZE, Ordering::Release);
    LIVE_PALETTE_HASH.store(0, Ordering::Release);
    CURRENT_FRAME_GEN.store(1, Ordering::Release);
    SYNCED_FRAME_GEN.store(0, Ordering::Release);
    *LIVE_BASE_TOKENS.write() = None;
    *KNOWN_REDUCED_MOTION.lock() = None;
    VIRTUAL_QUERY_CALL_COUNT.store(0, Ordering::Relaxed);
}

#[cfg(any(test, feature = "test-support"))]
pub fn native_tokens_for_tests() -> &'static [(&'static str, &'static str, u32)] {
    NATIVE_TOKENS
}

#[cfg(any(test, feature = "test-support"))]
pub fn is_readable_range_for_tests(ptr: *const u8, len: usize) -> bool {
    is_readable_range(ptr, len)
}

pub fn live_interactive_text_default_rgb_from_palette() -> Option<[u8; 3]> {
    let pal = latest_mana_palette_ptr();
    if let Some([r, g, b, a]) = unsafe { query_live_palette_token_rgba(pal, "interactive-text-default") } {
        let luma = (r as u32 * 299 + g as u32 * 587 + b as u32 * 114) / 1000;
        if a >= 0xF0 && (0x30..=0xE8).contains(&luma) {
            return Some([r, g, b]);
        }
    }
    None
}
