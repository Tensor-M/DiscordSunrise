use parking_lot::{Mutex, RwLock};
use rustc_hash::FxHashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicI16, AtomicPtr, AtomicU8, AtomicU16, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Instant;
use sunrise_abi::{
    AlignValue, ChatbarAnchor, DisplayValue, Edges, FlexDir, HandlerId, JustifyValue, LengthValue,
    StyleProps, TaffyPatch, UiNode, VisualStylePatch, WidgetType,
};

use crate::animations::Spring1D;
use crate::assets::{
    SUNRISE_ICON_ALIAS_ID, SUNRISE_ICON_ASSET_PATH, quantize_svg_angle_deg,
    resolve_rotated_svg_asset,
};
use crate::native_settings::invalidate_phoenix_window;
use crate::redraw::{
    RedrawSurface, is_window_redraw_installed, record_surface_view, redraw_surface,
    request_next_frame,
};
use crate::seams::{StyleExtraPatch, global_seam_coordinator, srgba_to_hsla};
use crate::splicer::{
    CURSOR_STYLE_POINTING_HAND, PHOENIX_DIV_SIZE, PhoenixAnyElement, global_materializer,
    patch_div_style_with, push_child_into_phoenix_div,
};
use crate::theme_tokens::{ColorToken, live_interactive_text_default_rgb_from_palette};

pub const ICON_EYE: u16 = 287;
pub const ICON_EYE_SLASH: u16 = 290;
pub const ICON_SHIELD_LOCK: u16 = 562;
pub const ICON_CHAT_SHIELD: u16 = 103;

pub const PHOENIX_COMPOSER_GIFT_RVA: u32 = 0x0188_9820;
pub const PHOENIX_COMPOSER_GIFT_PROLOGUE: [u8; 16] = [
    0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x81, 0xEC, 0xB8,
];
pub const PHOENIX_COMPOSER_APPS_RVA: u32 = 0x05D3_DEA0;
pub const PHOENIX_COMPOSER_STICKER_RVA: u32 = 0x02F9_5750;
pub const COMPOSER_APPS_ICON_BUTTON_RC_OFFSET: usize = 0x6C0;
pub const COMPOSER_BUTTON_SIZE_PX: f32 = 32.0;
pub const COMPOSER_BUTTON_RADIUS_PX: f32 = 8.0;
pub const COMPOSER_ICON_SIZE_PX: f32 = 20.0;
pub const COMPOSER_HOVER_ICON_SCALE: f32 = 1.0;
pub const COMPOSER_HOVER_LIFT_PX: f32 = 0.0;
pub const COMPOSER_ICON_RESTING_RGB: [u8; 3] = [0x96, 0x97, 0x9E];
pub const COMPOSER_ICON_HOVER_RGB: [u8; 3] = [0xFF, 0xFF, 0xFF];
pub const COMPOSER_HOVER_PILL_RGB: [u8; 3] = [0x97, 0x97, 0x9F];
pub const COMPOSER_HOVER_PILL_ALPHA: f32 = 0.20;
pub const COMPOSER_CLICK_FLASH_ALPHA: f32 = 0.10;
pub const COMPOSER_ICON_MIN_PX: f32 = 17.5;
pub const COMPOSER_ICON_MAX_PX: f32 = 22.0;
pub const COMPOSER_HOVER_TEETER_DURATION_SECS: f32 = 0.40;
pub const COMPOSER_CLICK_TEETER_DURATION_SECS: f32 = 0.34;

const MAX_CHATBAR_RC_SLOTS: usize = 32;
pub(crate) const RC_PINNED_SENTINEL: usize = 0x4000_0000;

pub type FnIconButtonClick4 =
    unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void, *mut c_void);

pub type FnComposerButton = unsafe extern "C" fn(
    out: *mut PhoenixAnyElement,
    composer: *const c_void,
    flags: *const u8,
    window: *const c_void,
    app: *mut c_void,
) -> *mut PhoenixAnyElement;

pub type FnComposerGiftRender = unsafe extern "C" fn(
    out: *mut PhoenixAnyElement,
    state: *const c_void,
    ctx: *const c_void,
    window: *mut c_void,
    app: *mut c_void,
) -> *mut PhoenixAnyElement;

static ORIG_COMPOSER_GIFT: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_COMPOSER_APPS: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_COMPOSER_STICKER: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static CHATBAR_SPLICE_COUNT: AtomicU64 = AtomicU64::new(0);
static LAST_SPLICED_ICON_ID: AtomicU16 = AtomicU16::new(0);
static LAST_SPLICED_ICON_SIZE_BITS: AtomicU32 = AtomicU32::new(COMPOSER_ICON_SIZE_PX.to_bits());
static LAST_SPLICED_PILL_ALPHA: AtomicU8 = AtomicU8::new(0);
static LAST_SPLICED_ANGLE_DEG: AtomicI16 = AtomicI16::new(0);
static LAST_SPLICED_ICON_PATH: OnceLock<Mutex<Option<String>>> = OnceLock::new();
static CHATBAR_ANIM_ACTIVE: AtomicBool = AtomicBool::new(false);
static CHATBAR_ANY_HOVERED: AtomicBool = AtomicBool::new(false);
static CHATBAR_ANIM_STORE: OnceLock<Mutex<ChatbarAnimStore>> = OnceLock::new();

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ChatbarButtonVisualFrame {
    pub hovered: bool,
    pub hover_bg: f32,
    pub scale: f32,
    pub icon_size_px: f32,
    pub lift_px: f32,
    pub angle_deg: f32,
    pub angle_deg_quantized: i16,
    pub click_flash: f32,
    pub pill_alpha: f32,
    pub pill_alpha_u8: u8,
    pub icon_rgba: [u8; 4],
    pub animating: bool,
}

#[derive(Debug, Clone, Copy)]
struct ChatbarButtonAnimState {
    hovered: bool,
    hover_bg: f32,
    scale_spring: Spring1D,
    click_flash: f32,
    teeter_active: bool,
    teeter_elapsed: f32,
    teeter_duration: f32,
    teeter_amp_deg: f32,
    teeter_cycles: f32,
}

impl Default for ChatbarButtonAnimState {
    fn default() -> Self {
        Self {
            hovered: false,
            hover_bg: 0.0,
            scale_spring: Spring1D::phoenix_toolbar(1.0),
            click_flash: 0.0,
            teeter_active: false,
            teeter_elapsed: 0.0,
            teeter_duration: COMPOSER_HOVER_TEETER_DURATION_SECS,
            teeter_amp_deg: 0.0,
            teeter_cycles: 2.0,
        }
    }
}

impl ChatbarButtonAnimState {
    fn set_hovered(&mut self, hovered: bool) -> bool {
        if self.hovered == hovered {
            return false;
        }
        self.hovered = hovered;
        self.scale_spring.set_target(1.0);
        if hovered {
            if self.hover_bg < 0.25 {
                self.hover_bg = 0.25;
            }
            self.scale_spring.impulse(1.0, 2.2);
            self.teeter_active = true;
            self.teeter_elapsed = 0.0;
            self.teeter_duration = COMPOSER_HOVER_TEETER_DURATION_SECS;
            self.teeter_amp_deg = -14.8;
            self.teeter_cycles = 2.0;
        }
        true
    }

    fn trigger_click(&mut self) {
        self.scale_spring.set_target(1.0);
        self.scale_spring.impulse(0.925, 4.4);
        self.click_flash = 1.0;
        self.teeter_active = true;
        self.teeter_elapsed = 0.0;
        self.teeter_duration = COMPOSER_CLICK_TEETER_DURATION_SECS;
        self.teeter_amp_deg = 14.5;
        self.teeter_cycles = 1.5;
    }

    fn current_angle_deg(&self) -> f32 {
        if !self.teeter_active || self.teeter_duration <= 0.0 {
            return 0.0;
        }
        let u = (self.teeter_elapsed / self.teeter_duration).clamp(0.0, 1.0);
        let wave = (u * std::f32::consts::TAU * self.teeter_cycles).sin();
        let decay = (-0.95 * u).exp() * (1.0 - u * u);
        (self.teeter_amp_deg * wave * decay).clamp(-13.5, 13.5)
    }

    fn is_animating(&self) -> bool {
        let hover_target = if self.hovered { 1.0 } else { 0.0 };
        self.teeter_active
            || !self.scale_spring.is_settled()
            || (self.hover_bg - hover_target).abs() >= 0.004
            || self.click_flash >= 0.005
    }

    fn step(&mut self, dt_secs: f32) -> bool {
        let dt = dt_secs.clamp(0.0, 0.05);
        let hover_target = if self.hovered { 1.0 } else { 0.0 };
        let hover_k = 1.0 - (-dt / 0.032).exp();
        self.hover_bg += (hover_target - self.hover_bg) * hover_k;
        if (hover_target - self.hover_bg).abs() < 0.004 {
            self.hover_bg = hover_target;
        }
        self.click_flash *= (-dt / 0.048).exp();
        if self.click_flash < 0.005 {
            self.click_flash = 0.0;
        }
        if self.teeter_active {
            self.teeter_elapsed += dt;
            if self.teeter_elapsed >= self.teeter_duration {
                self.teeter_elapsed = self.teeter_duration;
                self.teeter_active = false;
            }
        }
        let _ = self.scale_spring.step(dt);
        self.is_animating()
    }

    fn sample_visual(&self, _active: bool) -> ChatbarButtonVisualFrame {
        let scale = self.scale_spring.value.clamp(0.88, 1.10);
        let icon_size_px =
            (COMPOSER_ICON_SIZE_PX * scale).clamp(COMPOSER_ICON_MIN_PX, COMPOSER_ICON_MAX_PX);
        let pill_alpha = (COMPOSER_HOVER_PILL_ALPHA * self.hover_bg
            + COMPOSER_CLICK_FLASH_ALPHA * self.click_flash)
            .clamp(0.0, 0.34);
        let pill_alpha_u8 = if pill_alpha < 0.004 {
            0
        } else {
            (pill_alpha * 255.0).round().clamp(1.0, 255.0) as u8
        };
        let angle_deg = self.current_angle_deg();
        let angle_deg_quantized = quantize_svg_angle_deg(angle_deg);
        let rest_rgb = live_interactive_text_default_rgb_from_palette()
            .unwrap_or(COMPOSER_ICON_RESTING_RGB);
        let hi = self.hover_bg.max(self.click_flash).clamp(0.0, 1.0);
        let icon_rgba = [
            lerp_u8(rest_rgb[0], COMPOSER_ICON_HOVER_RGB[0], hi),
            lerp_u8(rest_rgb[1], COMPOSER_ICON_HOVER_RGB[1], hi),
            lerp_u8(rest_rgb[2], COMPOSER_ICON_HOVER_RGB[2], hi),
            0xFF,
        ];
        ChatbarButtonVisualFrame {
            hovered: self.hovered,
            hover_bg: self.hover_bg,
            scale,
            icon_size_px,
            lift_px: 0.0,
            angle_deg,
            angle_deg_quantized,
            click_flash: self.click_flash,
            pill_alpha,
            pill_alpha_u8,
            icon_rgba,
            animating: self.is_animating(),
        }
    }
}

fn lerp_u8(a: u8, b: u8, t: f32) -> u8 {
    let v = a as f32 + (b as f32 - a as f32) * t.clamp(0.0, 1.0);
    v.round().clamp(0.0, 255.0) as u8
}

#[derive(Default)]
struct ChatbarAnimStore {
    hovered_id: Option<String>,
    states: FxHashMap<String, ChatbarButtonAnimState>,
    last_tick: Option<Instant>,
}

impl ChatbarAnimStore {
    fn refresh_atomics(&mut self) -> bool {
        self.states.retain(|_, st| st.hovered || st.is_animating());
        let any_anim = self.states.values().any(ChatbarButtonAnimState::is_animating);
        let any_hover = self.hovered_id.is_some();
        CHATBAR_ANIM_ACTIVE.store(any_anim, Ordering::Release);
        CHATBAR_ANY_HOVERED.store(any_hover, Ordering::Release);
        if !any_anim {
            self.last_tick = None;
        }
        any_anim
    }

    fn apply_hovered(&mut self, next: Option<&str>) -> bool {
        if self.hovered_id.as_deref() == next {
            return false;
        }
        let prev = self.hovered_id.take();
        if let Some(prev_id) = prev {
            if let Some(st) = self.states.get_mut(&prev_id) {
                let _ = st.set_hovered(false);
            }
        }
        if let Some(next_id) = next {
            self.hovered_id = Some(next_id.to_owned());
            let st = self.states.entry(next_id.to_owned()).or_default();
            let _ = st.set_hovered(true);
        }
        self.last_tick = Some(Instant::now());
        let _ = self.refresh_atomics();
        true
    }
}

fn anim_store() -> &'static Mutex<ChatbarAnimStore> {
    CHATBAR_ANIM_STORE.get_or_init(|| Mutex::new(ChatbarAnimStore::default()))
}

pub fn is_any_chatbar_button_hovered() -> bool {
    CHATBAR_ANY_HOVERED.load(Ordering::Relaxed)
}

pub fn hovered_chatbar_button_id() -> Option<String> {
    if !CHATBAR_ANY_HOVERED.load(Ordering::Relaxed) {
        return None;
    }
    anim_store().lock().hovered_id.clone()
}

pub fn is_chatbar_animation_active() -> bool {
    CHATBAR_ANIM_ACTIVE.load(Ordering::Relaxed)
}

pub fn last_spliced_chatbar_icon_size_px() -> f32 {
    f32::from_bits(LAST_SPLICED_ICON_SIZE_BITS.load(Ordering::Acquire))
}

pub fn last_spliced_chatbar_pill_alpha() -> u8 {
    LAST_SPLICED_PILL_ALPHA.load(Ordering::Acquire)
}

pub fn last_spliced_chatbar_angle_deg() -> i16 {
    LAST_SPLICED_ANGLE_DEG.load(Ordering::Acquire)
}

pub fn set_chatbar_hovered_button(button_id: Option<&str>) -> bool {
    if button_id.is_none() && !CHATBAR_ANY_HOVERED.load(Ordering::Relaxed) {
        return false;
    }
    anim_store().lock().apply_hovered(button_id)
}

/// Returns whether the hovered button changed and whether one is hovered now.
pub fn sync_chatbar_hover_from_hit_test(logical_x: f32, logical_y: f32) -> (bool, bool) {
    if !are_chatbar_buttons_active()
        || crate::native_settings::is_sunrise_settings_page_active()
    {
        return (set_chatbar_hovered_button(None), false);
    }
    let hit = crate::prepaint::hit_test_chatbar_button(logical_x, logical_y);
    let changed = set_chatbar_hovered_button(hit.as_deref());
    (changed, hit.is_some())
}

pub fn trigger_chatbar_click_animation(button_id: &str) {
    let mut guard = anim_store().lock();
    let st = guard.states.entry(button_id.to_owned()).or_default();
    st.trigger_click();
    guard.last_tick = Some(Instant::now());
    let _ = guard.refresh_atomics();
}

pub fn tick_chatbar_animations_dt(dt_secs: f32) -> bool {
    let mut guard = anim_store().lock();
    for st in guard.states.values_mut() {
        let _ = st.step(dt_secs);
    }
    guard.refresh_atomics()
}

pub fn tick_chatbar_animations_now() -> bool {
    if !CHATBAR_ANIM_ACTIVE.load(Ordering::Relaxed) {
        return false;
    }
    let mut guard = anim_store().lock();
    let now = Instant::now();
    let dt = guard
        .last_tick
        .map(|prev| now.saturating_duration_since(prev).as_secs_f32())
        .unwrap_or(1.0 / 60.0)
        .clamp(0.001, 0.05);
    guard.last_tick = Some(now);
    for st in guard.states.values_mut() {
        let _ = st.step(dt);
    }
    guard.refresh_atomics()
}

pub fn chatbar_button_visual_snapshot(button_id: &str, active: bool) -> ChatbarButtonVisualFrame {
    let guard = anim_store().lock();
    guard
        .states
        .get(button_id)
        .copied()
        .unwrap_or_default()
        .sample_visual(active)
}

fn clear_anim_state_for_button(button_id: &str) {
    let mut guard = anim_store().lock();
    if guard.hovered_id.as_deref() == Some(button_id) {
        guard.hovered_id = None;
    }
    guard.states.remove(button_id);
    let _ = guard.refresh_atomics();
}

pub fn reset_chatbar_anim_state_for_tests() {
    let mut guard = anim_store().lock();
    guard.hovered_id = None;
    guard.states.clear();
    guard.last_tick = None;
    CHATBAR_ANIM_ACTIVE.store(false, Ordering::Release);
    CHATBAR_ANY_HOVERED.store(false, Ordering::Release);
    LAST_SPLICED_ICON_SIZE_BITS.store(COMPOSER_ICON_SIZE_PX.to_bits(), Ordering::Release);
    LAST_SPLICED_PILL_ALPHA.store(0, Ordering::Release);
    LAST_SPLICED_ANGLE_DEG.store(0, Ordering::Release);
}

#[repr(C, align(8))]
pub struct IconButtonClickVtable4 {
    pub drop_in_place: unsafe extern "C" fn(*mut c_void),
    pub size: usize,
    pub align: usize,
    pub call: FnIconButtonClick4,
}

const _: () = assert!(std::mem::size_of::<IconButtonClickVtable4>() == 32);

#[repr(C, align(8))]
pub struct RcBoxChatbarSlot {
    pub strong: AtomicUsize,
    pub weak: AtomicUsize,
    pub slot_index: usize,
}

const _: () = assert!(std::mem::size_of::<RcBoxChatbarSlot>() == 24);
const _: () = assert!(std::mem::offset_of!(RcBoxChatbarSlot, slot_index) == 0x10);

static CHATBAR_RC_SLOTS: [RcBoxChatbarSlot; MAX_CHATBAR_RC_SLOTS] = {
    const fn make_slot(i: usize) -> RcBoxChatbarSlot {
        RcBoxChatbarSlot {
            strong: AtomicUsize::new(RC_PINNED_SENTINEL),
            weak: AtomicUsize::new(RC_PINNED_SENTINEL),
            slot_index: i,
        }
    }
    let mut arr = [const { make_slot(0) }; MAX_CHATBAR_RC_SLOTS];
    let mut i = 0;
    while i < MAX_CHATBAR_RC_SLOTS {
        arr[i] = make_slot(i);
        i += 1;
    }
    arr
};

unsafe extern "C" fn chatbar_rc_noop_drop(_data: *mut c_void) {
    sunrise_abi::ffi_guard!("chatbar_rc_noop_drop", (), fallback => ())
}

pub unsafe extern "C" fn sunrise_chatbar_button_on_click(
    data: *mut c_void,
    _click_event: *mut c_void,
    _window: *mut c_void,
    _app: *mut c_void,
) {
    sunrise_abi::ffi_guard!(
        "sunrise_chatbar_button_on_click",
        {
            let Some(slot_idx) = resolve_chatbar_rc_slot_index(data) else {
                return;
            };
            let clicked = global_chatbar_registry().and_then(|reg| reg.button_at_slot(slot_idx));
            if let Some(btn) = clicked {
                run_chatbar_button(&btn);
            }
        },
        fallback => ()
    )
}

fn run_chatbar_button(btn: &ChatbarButtonSpec) {
    CHATBAR_CLICK_COUNT.fetch_add(1, Ordering::Relaxed);
    trigger_chatbar_click_animation(&btn.id);
    let callback = CHATBAR_CLICK_CALLBACK.lock().clone();
    if let Some(cb) = callback {
        cb(&btn.plugin_id, &btn.id, btn.handler_id);
    }
    redraw_chatbar();
}

/// The composer steps the button animations while it renders and keeps itself rendering until
/// they settle. Builds where that is not available run them from a timer instead.
pub fn redraw_chatbar() {
    if is_window_redraw_installed() {
        redraw_surface(RedrawSurface::Chatbar);
    } else {
        crate::wndproc::request_chatbar_anim_timer_start();
        invalidate_phoenix_window();
    }
}

pub static SUNRISE_ICON_BUTTON_VTABLE_4: IconButtonClickVtable4 = IconButtonClickVtable4 {
    drop_in_place: chatbar_rc_noop_drop,
    size: 0,
    align: 8,
    call: sunrise_chatbar_button_on_click,
};

pub fn chatbar_rc_data_ptr(slot_idx: usize) -> Option<*mut c_void> {
    if slot_idx >= MAX_CHATBAR_RC_SLOTS {
        return None;
    }
    Some(&CHATBAR_RC_SLOTS[slot_idx] as *const RcBoxChatbarSlot as *mut c_void)
}

pub fn chatbar_rc_fat_ptr(slot_idx: usize) -> Option<(u64, u64)> {
    let data = chatbar_rc_data_ptr(slot_idx)?;
    let vt = &SUNRISE_ICON_BUTTON_VTABLE_4 as *const IconButtonClickVtable4 as u64;
    Some((data as u64, vt))
}

pub fn resolve_chatbar_rc_slot_index(data: *mut c_void) -> Option<usize> {
    let addr = data as usize;
    let base = CHATBAR_RC_SLOTS.as_ptr() as usize;
    let total = std::mem::size_of_val(&CHATBAR_RC_SLOTS);
    if addr < base || addr >= base + total {
        return None;
    }
    let idx = (addr - base) / std::mem::size_of::<RcBoxChatbarSlot>();
    if idx < MAX_CHATBAR_RC_SLOTS {
        Some(idx)
    } else {
        None
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatbarButtonSpec {
    pub id: String,
    pub plugin_id: String,
    pub label: String,
    pub tooltip: String,
    pub anchor: ChatbarAnchor,
    pub icon_id: u16,
    pub active_icon_id: Option<u16>,
    pub svg_asset_path: Option<String>,
    pub active_svg_asset_path: Option<String>,
    pub active: bool,
    pub handler_id: Option<HandlerId>,
    pub priority: i32,
}

impl ChatbarButtonSpec {
    pub fn custom_svg(
        id: impl Into<String>,
        plugin_id: impl Into<String>,
        tooltip: impl Into<String>,
        svg_asset_path: impl Into<String>,
        active_svg_asset_path: Option<String>,
        active: bool,
        handler_id: Option<HandlerId>,
    ) -> Self {
        let id_str = id.into();
        let tip_str = tooltip.into();
        Self {
            label: tip_str.clone(),
            id: id_str,
            plugin_id: plugin_id.into(),
            tooltip: tip_str,
            anchor: ChatbarAnchor::LeftOfGift,
            icon_id: 0,
            active_icon_id: None,
            svg_asset_path: Some(svg_asset_path.into()),
            active_svg_asset_path,
            active,
            handler_id,
            priority: 10,
        }
    }
}

static GLOBAL_CHATBAR_REGISTRY: OnceLock<Arc<ChatbarButtonRegistry>> = OnceLock::new();
static CHATBAR_BUTTONS_ACTIVE: AtomicBool = AtomicBool::new(false);
static CHATBAR_CLICK_COUNT: AtomicU64 = AtomicU64::new(0);
type ChatbarClickCallback = Arc<dyn Fn(&str, &str, Option<HandlerId>) + Send + Sync>;
static CHATBAR_CLICK_CALLBACK: Mutex<Option<ChatbarClickCallback>> = Mutex::new(None);

pub struct ChatbarButtonRegistry {
    buttons: RwLock<Vec<ChatbarButtonSpec>>,
}

impl Default for ChatbarButtonRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl ChatbarButtonRegistry {
    pub fn new() -> Self {
        Self {
            buttons: RwLock::new(Vec::new()),
        }
    }

    pub fn upsert_button(&self, spec: ChatbarButtonSpec) {
        let mut guard = self.buttons.write();
        guard.retain(|b| !(b.plugin_id == spec.plugin_id && b.id == spec.id));
        guard.push(spec);
        guard.sort_by(|a, b| {
            a.priority
                .cmp(&b.priority)
                .then_with(|| a.plugin_id.cmp(&b.plugin_id))
                .then_with(|| a.id.cmp(&b.id))
        });
        CHATBAR_BUTTONS_ACTIVE.store(!guard.is_empty(), Ordering::Release);
        drop(guard);
        invalidate_phoenix_window();
    }

    pub fn update_button_state(
        &self,
        plugin_id: &str,
        id: &str,
        active: bool,
        icon_id: u16,
        label: Option<&str>,
        tooltip: Option<&str>,
    ) -> bool {
        let mut guard = self.buttons.write();
        if let Some(btn) = guard
            .iter_mut()
            .find(|b| b.plugin_id == plugin_id && b.id == id)
        {
            btn.active = active;
            if icon_id != 0 {
                btn.icon_id = icon_id;
            }
            if let Some(l) = label {
                btn.label = l.to_owned();
            }
            if let Some(t) = tooltip {
                btn.tooltip = t.to_owned();
            }
            drop(guard);
            invalidate_phoenix_window();
            return true;
        }
        false
    }

    pub fn remove_button(&self, plugin_id: &str, id: &str) -> bool {
        let mut guard = self.buttons.write();
        let before = guard.len();
        guard.retain(|b| !(b.plugin_id == plugin_id && b.id == id));
        let removed = guard.len() != before;
        let still_used = guard.iter().any(|b| b.id == id);
        CHATBAR_BUTTONS_ACTIVE.store(!guard.is_empty(), Ordering::Release);
        drop(guard);
        if removed {
            crate::prepaint::remove_chatbar_hitbox_for_plugin(plugin_id, id);
            if !still_used {
                clear_anim_state_for_button(id);
                crate::prepaint::remove_chatbar_hitbox(id);
            }
            invalidate_phoenix_window();
        }
        removed
    }

    pub fn unregister_plugin_buttons(&self, plugin_id: &str) -> usize {
        let mut guard = self.buttons.write();
        let removed_ids: Vec<String> = guard
            .iter()
            .filter(|b| b.plugin_id == plugin_id)
            .map(|b| b.id.clone())
            .collect();
        guard.retain(|b| b.plugin_id != plugin_id);
        let removed = removed_ids.len();
        let clear_shared: Vec<(String, bool)> = removed_ids
            .into_iter()
            .map(|id| {
                let still_used = guard.iter().any(|b| b.id == id);
                (id, !still_used)
            })
            .collect();
        CHATBAR_BUTTONS_ACTIVE.store(!guard.is_empty(), Ordering::Release);
        drop(guard);
        if removed > 0 {
            for (id, clear_raw) in &clear_shared {
                crate::prepaint::remove_chatbar_hitbox_for_plugin(plugin_id, id);
                if *clear_raw {
                    clear_anim_state_for_button(id);
                    crate::prepaint::remove_chatbar_hitbox(id);
                }
            }
            invalidate_phoenix_window();
        }
        removed
    }

    pub fn list_buttons_for_anchor(&self, anchor: ChatbarAnchor) -> Vec<ChatbarButtonSpec> {
        self.buttons
            .read()
            .iter()
            .filter(|b| b.anchor == anchor)
            .cloned()
            .collect()
    }

    pub fn list_buttons(&self) -> Vec<ChatbarButtonSpec> {
        self.buttons.read().clone()
    }

    pub fn button_at_slot(&self, slot_idx: usize) -> Option<ChatbarButtonSpec> {
        self.buttons.read().get(slot_idx).cloned()
    }

    pub fn len(&self) -> usize {
        self.buttons.read().len()
    }

    pub fn is_empty(&self) -> bool {
        self.buttons.read().is_empty()
    }
}

pub fn register_global_chatbar_registry(reg: Arc<ChatbarButtonRegistry>) {
    let _ = GLOBAL_CHATBAR_REGISTRY.set(reg);
}

pub fn global_chatbar_registry() -> Option<Arc<ChatbarButtonRegistry>> {
    GLOBAL_CHATBAR_REGISTRY.get().cloned()
}

pub fn are_chatbar_buttons_active() -> bool {
    CHATBAR_BUTTONS_ACTIVE.load(Ordering::Relaxed)
}

pub fn chatbar_click_count() -> u64 {
    CHATBAR_CLICK_COUNT.load(Ordering::Relaxed)
}

pub fn register_chatbar_click_callback(
    cb: impl Fn(&str, &str, Option<HandlerId>) + Send + Sync + 'static,
) {
    *CHATBAR_CLICK_CALLBACK.lock() = Some(Arc::new(cb));
}

pub fn composer_gift_hook_target() -> *const c_void {
    sunrise_composer_gift_detour as *const c_void
}

pub fn install_composer_gift_orig_ptr(orig: *mut c_void) {
    if !orig.is_null() {
        ORIG_COMPOSER_GIFT.store(orig, Ordering::Release);
    }
}

pub fn clear_composer_gift_orig_ptr() {
    ORIG_COMPOSER_GIFT.store(std::ptr::null_mut(), Ordering::Release);
}

pub fn last_spliced_chatbar_icon_path() -> Option<String> {
    LAST_SPLICED_ICON_PATH
        .get()
        .and_then(|m| m.lock().clone())
}

pub fn last_spliced_chatbar_icon_id() -> u16 {
    LAST_SPLICED_ICON_ID.load(Ordering::Acquire)
}

pub fn is_composer_gift_hook_installed() -> bool {
    !ORIG_COMPOSER_GIFT.load(Ordering::Acquire).is_null()
}

pub fn composer_apps_hook_target() -> *const c_void {
    sunrise_composer_apps_detour as *const c_void
}

pub fn install_composer_apps_orig_ptr(orig: *mut c_void) {
    if !orig.is_null() {
        ORIG_COMPOSER_APPS.store(orig, Ordering::Release);
    }
}

pub fn composer_sticker_hook_target() -> *const c_void {
    sunrise_composer_sticker_detour as *const c_void
}

pub fn install_composer_sticker_orig_ptr(orig: *mut c_void) {
    if !orig.is_null() {
        ORIG_COMPOSER_STICKER.store(orig, Ordering::Release);
    }
}

pub fn chatbar_splice_count() -> u64 {
    CHATBAR_SPLICE_COUNT.load(Ordering::Relaxed)
}

pub fn trigger_chatbar_button_click_for_plugin(plugin_id: &str, button_id: &str) -> bool {
    let found = global_chatbar_registry().and_then(|reg| {
        reg.list_buttons()
            .into_iter()
            .find(|b| b.plugin_id == plugin_id && b.id == button_id)
    });
    let Some(btn) = found else {
        return false;
    };
    run_chatbar_button(&btn);
    true
}

pub fn trigger_chatbar_button_click(button_id: &str) -> bool {
    if let Some((plugin_id, id)) = button_id.split_once("::") {
        return trigger_chatbar_button_click_for_plugin(plugin_id, id);
    }
    let found = global_chatbar_registry().and_then(|reg| {
        let mut matches = reg.list_buttons().into_iter().filter(|b| b.id == button_id);
        let first = matches.next()?;
        if matches.next().is_some() {
            return None;
        }
        Some(first)
    });
    let Some(btn) = found else {
        return false;
    };
    run_chatbar_button(&btn);
    true
}

fn build_chatbar_button_node(btn: &ChatbarButtonSpec, node_id: u32) -> UiNode {
    let bg = if btn.active {
        ColorToken::BadgeBg.to_color_value()
    } else {
        ColorToken::SurfaceHover.to_color_value()
    };
    let fg = if btn.active {
        ColorToken::TextPrimary.to_color_value()
    } else {
        ColorToken::TextSecondary.to_color_value()
    };
    UiNode {
        id: node_id,
        widget_type: WidgetType::Badge(btn.label.clone()),
        style: StyleProps {
            direction: Some(FlexDir::Row),
            padding: Some(Edges::symmetric(4.0, 8.0)),
            margin: Some(Edges {
                top: 0.0,
                right: 4.0,
                bottom: 0.0,
                left: 0.0,
            }),
            radius: Some(6.0),
            bg: Some(bg),
            fg: Some(fg),
            font_size: Some(12.0),
            ..Default::default()
        },
        classes: vec![format!("sunrise-chatbar-{}", btn.id)],
        tooltip: if btn.tooltip.is_empty() {
            None
        } else {
            Some(btn.tooltip.clone())
        },
        on_click: btn.handler_id,
        on_change: None,
        children: Vec::new(),
        ..UiNode::default()
    }
}

pub fn resolve_chatbar_icon_id(btn: &ChatbarButtonSpec) -> u16 {
    if btn.active {
        btn.active_icon_id.unwrap_or(btn.icon_id)
    } else {
        btn.icon_id
    }
}

pub fn resolve_chatbar_icon_asset_path(btn: &ChatbarButtonSpec) -> String {
    if btn.active {
        if let Some(path) = btn.active_svg_asset_path.as_deref() {
            if !path.is_empty() {
                return path.to_owned();
            }
        }
    }
    if let Some(path) = btn.svg_asset_path.as_deref() {
        if !path.is_empty() {
            return path.to_owned();
        }
    }
    let icon_id = resolve_chatbar_icon_id(btn);
    match icon_id {
        SUNRISE_ICON_ALIAS_ID => SUNRISE_ICON_ASSET_PATH.to_owned(),
        ICON_EYE => "icons/Eye.svg".to_owned(),
        ICON_EYE_SLASH => "icons/EyeSlash.svg".to_owned(),
        ICON_SHIELD_LOCK => "icons/ShieldLock.svg".to_owned(),
        ICON_CHAT_SHIELD => "icons/ChatShield.svg".to_owned(),
        554 => "icons/Settings.svg".to_owned(),
        395 => "icons/MagnifyingGlass.svg".to_owned(),
        564 => "icons/Shop.svg".to_owned(),
        513 => "icons/PuzzlePiece.svg".to_owned(),
        437 => "icons/PaintPalette.svg".to_owned(),
        _ => SUNRISE_ICON_ASSET_PATH.to_owned(),
    }
}

unsafe fn build_native_icon_chatbar_button(
    host: &dyn crate::splicer::PhoenixHostOps,
    patcher: &crate::seams::StyleRefinementPatcher,
    tokens: &crate::seams::ManaThemeTokens,
    btn: &ChatbarButtonSpec,
    app: *mut c_void,
) -> Option<PhoenixAnyElement> {
    let icon_id = resolve_chatbar_icon_id(btn);
    let base_asset_path = resolve_chatbar_icon_asset_path(btn);
    let visual = chatbar_button_visual_snapshot(&btn.id, btn.active);
    let asset_path = resolve_rotated_svg_asset(&base_asset_path, visual.angle_deg_quantized);
    let elem_id = format!("sunrise-chatbar-{}::{}", btn.plugin_id, btn.id);
    let icon_inner_id = format!("sunrise-chatbar-icon-{}::{}", btn.plugin_id, btn.id);
    let icon_elem = host
        .gpui_svg_into_any(
            &asset_path,
            LengthValue::Px(visual.icon_size_px),
            srgba_to_hsla(visual.icon_rgba),
        )
        .or_else(|| {
            if icon_id != 0 {
                host.mana_icon_into_any(&icon_inner_id, icon_id, visual.icon_size_px, visual.hovered, app)
            } else {
                None
            }
        })?;
    LAST_SPLICED_ICON_ID.store(icon_id, Ordering::Release);
    LAST_SPLICED_ICON_SIZE_BITS.store(visual.icon_size_px.to_bits(), Ordering::Release);
    LAST_SPLICED_PILL_ALPHA.store(visual.pill_alpha_u8, Ordering::Release);
    LAST_SPLICED_ANGLE_DEG.store(visual.angle_deg_quantized, Ordering::Release);
    let slot = LAST_SPLICED_ICON_PATH.get_or_init(|| Mutex::new(None));
    *slot.lock() = Some(asset_path);

    let mut btn_div = [0u8; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut btn_div);
    host.gpui_div_set_id_str(&mut btn_div, &elem_id);
    if !btn.tooltip.is_empty() {
        host.gpui_div_set_tooltip(&mut btn_div, &btn.tooltip);
    }

    let pill_bg = if visual.pill_alpha_u8 > 0 {
        Some(sunrise_abi::ColorValue::Rgba(
            COMPOSER_HOVER_PILL_RGB[0],
            COMPOSER_HOVER_PILL_RGB[1],
            COMPOSER_HOVER_PILL_RGB[2],
            visual.pill_alpha_u8,
        ))
    } else {
        None
    };
    let pad = ((COMPOSER_BUTTON_SIZE_PX - visual.icon_size_px) * 0.5).max(0.0);
    let btn_taffy = TaffyPatch {
        display: Some(DisplayValue::Flex),
        flex_direction: Some(FlexDir::Row),
        align_items: Some(AlignValue::Center),
        justify_content: Some(JustifyValue::Center),
        width: Some(LengthValue::Px(COMPOSER_BUTTON_SIZE_PX)),
        height: Some(LengthValue::Px(COMPOSER_BUTTON_SIZE_PX)),
        padding: Some([Some(LengthValue::Px(pad)); 4]),
        margin: Some([
            Some(LengthValue::Px(0.0)),
            Some(LengthValue::Px(4.0)),
            Some(LengthValue::Px(0.0)),
            Some(LengthValue::Px(0.0)),
        ]),
        ..Default::default()
    };
    let btn_visual = VisualStylePatch {
        corner_radii: Some(Edges::all(COMPOSER_BUTTON_RADIUS_PX)),
        background: pill_bg,
        ..Default::default()
    };
    let btn_extra = StyleExtraPatch {
        mouse_cursor: Some(CURSOR_STYLE_POINTING_HAND),
        ..Default::default()
    };
    patch_div_style_with(
        host,
        &mut btn_div,
        patcher,
        tokens,
        &btn_taffy,
        &btn_visual,
        Some(&btn_extra),
    );

    if push_child_into_phoenix_div(host, &mut btn_div, icon_elem).is_err() {
        host.release_any_element(icon_elem);
        let dropped = host.gpui_div_into_any(&mut btn_div);
        host.release_any_element(dropped);
        return None;
    }

    let any = host.gpui_div_into_any(&mut btn_div);
    if any.is_valid() {
        Some(any)
    } else {
        None
    }
}

unsafe fn splice_chatbar_buttons_around_any(
    out: *mut PhoenixAnyElement,
    require_valid_orig: bool,
    anchor_filter: Option<ChatbarAnchor>,
    window: *mut c_void,
    app: *mut c_void,
) {
    if !CHATBAR_BUTTONS_ACTIVE.load(Ordering::Relaxed) || out.is_null() {
        return;
    }
    let orig_any = unsafe { *out };
    let has_orig = orig_any.is_valid();
    if require_valid_orig && !has_orig {
        return;
    }
    let (Some(reg), Some(mat), Some(seams)) = (
        global_chatbar_registry(),
        global_materializer(),
        global_seam_coordinator(),
    ) else {
        return;
    };
    let buttons = match anchor_filter {
        Some(anchor) => reg.list_buttons_for_anchor(anchor),
        None => reg.list_buttons(),
    };
    if buttons.is_empty() {
        return;
    }
    crate::theme_tokens::sync_live_tokens_if_changed();
    let (Some(patcher), Some(tokens)) =
        (seams.style_patcher.try_read(), seams.theme_tokens.try_read())
    else {
        return;
    };

    if is_window_redraw_installed() {
        record_surface_view(RedrawSurface::Chatbar, window);
        if tick_chatbar_animations_now() {
            request_next_frame(window);
        }
    }

    let host = mat.host().as_ref();
    let mut wrapper_div = [0u8; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut wrapper_div);
    host.gpui_div_set_id_str(&mut wrapper_div, "sunrise-chatbar-strip");

    let row_taffy = TaffyPatch {
        display: Some(DisplayValue::Flex),
        flex_direction: Some(FlexDir::Row),
        align_items: Some(AlignValue::Center),
        gap_x: Some(LengthValue::Px(2.0)),
        gap_y: Some(LengthValue::Px(2.0)),
        ..Default::default()
    };
    patch_div_style_with(
        host,
        &mut wrapper_div,
        &patcher,
        &tokens,
        &row_taffy,
        &VisualStylePatch::default(),
        None,
    );

    let mut pushed_any = 0usize;
    for (idx, btn) in buttons.iter().enumerate() {
        let elem = unsafe { build_native_icon_chatbar_button(host, &patcher, &tokens, btn, app) }
            .or_else(|| {
                let ui_node = build_chatbar_button_node(btn, 9000 + idx as u32);
                mat.materialize_tree(&[ui_node], 9000 + idx as u32, &tokens).ok()
            });
        if let Some(elem) = elem {
            if push_child_into_phoenix_div(host, &mut wrapper_div, elem).is_ok() {
                pushed_any += 1;
            } else {
                mat.release_element(elem);
            }
        }
    }

    if pushed_any == 0 {
        let dropped = host.gpui_div_into_any(&mut wrapper_div);
        mat.release_element(dropped);
        return;
    }

    if has_orig {
        let _ = push_child_into_phoenix_div(host, &mut wrapper_div, orig_any);
    }
    let wrapped = host.gpui_div_into_any(&mut wrapper_div);
    if wrapped.is_valid() {
        unsafe {
            *out = wrapped;
        }
        CHATBAR_SPLICE_COUNT.fetch_add(1, Ordering::Relaxed);
    }
}

unsafe fn resolve_app_ptr_from_cx(cx_or_app: *mut c_void) -> *mut c_void {
    let cached = crate::seams::latest_gpui_app_ptr();
    if (cx_or_app as usize) >= 0x10000 {
        if cx_or_app == cached {
            return cx_or_app;
        }
        let inner = unsafe { *(cx_or_app as *const *mut c_void) };
        if !cached.is_null() {
            if inner == cached {
                return inner;
            }
            return cached;
        }
        if (inner as usize) >= 0x10000 {
            return inner;
        }
    }
    cached
}

pub unsafe extern "C" fn sunrise_composer_gift_detour(
    out: *mut PhoenixAnyElement,
    state: *const c_void,
    ctx: *const c_void,
    window: *mut c_void,
    cx: *mut c_void,
) -> *mut PhoenixAnyElement {
    sunrise_abi::ffi_guard!(
        "sunrise_composer_gift_detour",
        {
            let orig_raw = ORIG_COMPOSER_GIFT.load(Ordering::Acquire);
            let ret = if !orig_raw.is_null() {
                let orig: FnComposerGiftRender = unsafe { std::mem::transmute(orig_raw) };
                unsafe { orig(out, state, ctx, window, cx) }
            } else {
                out
            };
            let app_ptr = unsafe { resolve_app_ptr_from_cx(cx) };
            let _ = crate::native_settings::flush_pending_gpui_app_refresh(app_ptr);
            unsafe {
                splice_chatbar_buttons_around_any(
                    ret,
                    // Discord can leave the gift button out. The others stay.
                    false,
                    Some(ChatbarAnchor::LeftOfGift),
                    window,
                    app_ptr,
                )
            };
            ret
        },
        fallback => out
    )
}

pub unsafe extern "C" fn sunrise_composer_apps_detour(
    out: *mut PhoenixAnyElement,
    composer: *const c_void,
    flags: *const u8,
    window: *const c_void,
    cx: *mut c_void,
) -> *mut PhoenixAnyElement {
    sunrise_abi::ffi_guard!(
        "sunrise_composer_apps_detour",
        {
            let orig_raw = ORIG_COMPOSER_APPS.load(Ordering::Acquire);
            let ret = if !orig_raw.is_null() {
                let orig: FnComposerButton = unsafe { std::mem::transmute(orig_raw) };
                unsafe { orig(out, composer, flags, window, cx) }
            } else {
                out
            };
            let app_ptr = unsafe { resolve_app_ptr_from_cx(cx) };
            let filter = if is_composer_gift_hook_installed() {
                Some(ChatbarAnchor::RightOfEmoji)
            } else {
                None
            };
            unsafe {
                splice_chatbar_buttons_around_any(ret, false, filter, window as *mut c_void, app_ptr)
            };
            ret
        },
        fallback => out
    )
}

pub unsafe extern "C" fn sunrise_composer_sticker_detour(
    out: *mut PhoenixAnyElement,
    composer: *const c_void,
    flags: *const u8,
    window: *const c_void,
    cx: *mut c_void,
) -> *mut PhoenixAnyElement {
    sunrise_abi::ffi_guard!(
        "sunrise_composer_sticker_detour",
        {
            let orig_raw = ORIG_COMPOSER_STICKER.load(Ordering::Acquire);
            let ret = if !orig_raw.is_null() {
                let orig: FnComposerButton = unsafe { std::mem::transmute(orig_raw) };
                unsafe { orig(out, composer, flags, window, cx) }
            } else {
                out
            };
            if !is_composer_gift_hook_installed() {
                let app_ptr = unsafe { resolve_app_ptr_from_cx(cx) };
                unsafe {
                    splice_chatbar_buttons_around_any(
                        ret,
                        false,
                        None,
                        window as *mut c_void,
                        app_ptr,
                    )
                };
            }
            ret
        },
        fallback => out
    )
}
