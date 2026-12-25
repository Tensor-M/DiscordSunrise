use parking_lot::{Mutex, RwLock};
use rustc_hash::{FxHashMap, FxHashSet};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use sunrise_abi::{BindTarget, HandlerId, OwnedUiEvent, UiEvent};

use crate::dcomp::ClipRectF;
use crate::picker::copy_text_to_windows_clipboard;
use crate::zoom::zoomed;

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum PaintLayer {
    #[default]
    Base = 0,
    ElevatedCard = 1,
    OverlayScrim = 2,
    ModalContent = 3,
    FloatingPopover = 4,
    Tooltip = 5,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SliderDragSpec {
    pub min: f32,
    pub max: f32,
    pub step: f32,
    pub value: f32,
    pub numeric_only: bool,
}

#[derive(Clone)]
pub struct InteractiveTargetSpec {
    pub element_id: String,
    pub node_key: String,
    pub layer: PaintLayer,
    pub plugin_id: Option<String>,
    pub surface_id: Option<String>,
    pub handler_id: Option<HandlerId>,
    pub bind: Option<BindTarget>,
    pub on_click: Option<Arc<dyn Fn() + Send + Sync>>,
    pub on_change: Option<Arc<dyn Fn(UiEvent) + Send + Sync>>,
    pub slider: Option<SliderDragSpec>,
    pub focus_input_key: Option<String>,
    pub focus_numeric: bool,
    pub focus_secret: bool,
    pub focus_initial_value: Option<String>,
}

impl Default for InteractiveTargetSpec {
    fn default() -> Self {
        Self {
            element_id: String::new(),
            node_key: String::new(),
            layer: PaintLayer::Base,
            plugin_id: None,
            surface_id: None,
            handler_id: None,
            bind: None,
            on_click: None,
            on_change: None,
            slider: None,
            focus_input_key: None,
            focus_numeric: false,
            focus_secret: false,
            focus_initial_value: None,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct TextInputBuffer {
    pub value: String,
    pub cursor_byte: usize,
    pub numeric_only: bool,
    pub secret: bool,
    pub max_len: usize,
    pub plugin_id: Option<String>,
    pub surface_id: Option<String>,
    pub handler_id: Option<HandlerId>,
    pub bind: Option<BindTarget>,
    pub on_change_cb_key: Option<String>,
}

impl TextInputBuffer {
    pub fn clamp_cursor(&mut self) {
        if self.cursor_byte > self.value.len() {
            self.cursor_byte = self.value.len();
        }
        while self.cursor_byte > 0 && !self.value.is_char_boundary(self.cursor_byte) {
            self.cursor_byte -= 1;
        }
    }

    pub fn insert_char(&mut self, ch: char) -> bool {
        if ch.is_control() {
            return false;
        }
        if self.numeric_only && !matches!(ch, '0'..='9' | '.' | '-') {
            return false;
        }
        if self.max_len > 0 && self.value.chars().count() >= self.max_len {
            return false;
        }
        self.clamp_cursor();
        let idx = self.cursor_byte;
        self.value.insert(idx, ch);
        self.cursor_byte = idx + ch.len_utf8();
        true
    }

    pub fn insert_str(&mut self, s: &str) -> bool {
        let mut changed = false;
        for ch in s.chars() {
            if self.insert_char(ch) {
                changed = true;
            }
        }
        changed
    }

    pub fn backspace(&mut self) -> bool {
        self.clamp_cursor();
        if self.cursor_byte == 0 {
            return false;
        }
        let mut prev = self.cursor_byte - 1;
        while prev > 0 && !self.value.is_char_boundary(prev) {
            prev -= 1;
        }
        self.value.drain(prev..self.cursor_byte);
        self.cursor_byte = prev;
        true
    }

    pub fn delete_forward(&mut self) -> bool {
        self.clamp_cursor();
        if self.cursor_byte >= self.value.len() {
            return false;
        }
        let mut next = self.cursor_byte + 1;
        while next < self.value.len() && !self.value.is_char_boundary(next) {
            next += 1;
        }
        self.value.drain(self.cursor_byte..next);
        true
    }

    pub fn move_left(&mut self) {
        self.clamp_cursor();
        if self.cursor_byte > 0 {
            let mut prev = self.cursor_byte - 1;
            while prev > 0 && !self.value.is_char_boundary(prev) {
                prev -= 1;
            }
            self.cursor_byte = prev;
        }
    }

    pub fn move_right(&mut self) {
        self.clamp_cursor();
        if self.cursor_byte < self.value.len() {
            let mut next = self.cursor_byte + 1;
            while next < self.value.len() && !self.value.is_char_boundary(next) {
                next += 1;
            }
            self.cursor_byte = next;
        }
    }
}

#[derive(Debug, Clone)]
pub struct ScrollContainerState {
    pub offset_y: f32,
    pub velocity_y: f32,
    pub viewport_h: f32,
    pub content_h: f32,
}

impl Default for ScrollContainerState {
    fn default() -> Self {
        Self {
            offset_y: 0.0,
            velocity_y: 0.0,
            viewport_h: 0.0,
            content_h: 0.0,
        }
    }
}

impl ScrollContainerState {
    pub fn apply_wheel(&mut self, delta_px: f32) -> bool {
        let max_scroll = (self.content_h - self.viewport_h).max(0.0);
        let prev = self.offset_y;
        self.offset_y = (self.offset_y - delta_px).clamp(0.0, max_scroll);
        self.velocity_y = -delta_px * 4.0;
        (self.offset_y - prev).abs() > 0.1
    }

    pub fn step(&mut self, dt_secs: f32) -> bool {
        if self.velocity_y.abs() < 0.5 {
            self.velocity_y = 0.0;
            return false;
        }
        let max_scroll = (self.content_h - self.viewport_h).max(0.0);
        let next = (self.offset_y + self.velocity_y * dt_secs).clamp(0.0, max_scroll);
        self.offset_y = next;
        self.velocity_y *= (-10.0 * dt_secs).exp();
        if self.velocity_y.abs() < 0.5 {
            self.velocity_y = 0.0;
            false
        } else {
            true
        }
    }
}

#[derive(Debug, Clone)]
pub struct ActiveSliderDrag {
    pub element_id: String,
    pub rect: ClipRectF,
    pub spec: SliderDragSpec,
    /// How far from the thumb's middle the pointer took hold of it.
    pub grab_offset: f32,
    pub moved: bool,
}

/// What a control shows after the user changed it, until the host has applied the change.
#[derive(Debug, Clone, PartialEq)]
pub enum ControlValue {
    Bool(bool),
    Number(f32),
    Text(String),
}

const MAX_ANCHORS: usize = 1024;
const MAX_CLIP_DEPTH: usize = 8;
/// How long a control looks pressed at least. A quick click is over before a frame shows it.
const MIN_PRESS_SHOWN: Duration = Duration::from_millis(100);
/// Pressing this close to the middle of a slider's thumb picks the thumb up where it is.
const SLIDER_THUMB_RADIUS: f32 = 8.0;
const PENDING_VALUE_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Default)]
pub struct InteractionStore {
    pub targets: FxHashMap<String, InteractiveTargetSpec>,
    pub anchors: FxHashMap<String, ClipRectF>,
    pub handler_owners: FxHashMap<HandlerId, String>,
    pub inputs: FxHashMap<String, TextInputBuffer>,
    pub focused_input: Option<String>,
    pub active_slider: Option<ActiveSliderDrag>,
    pub open_select_id: Option<String>,
    pub scrolls: FxHashMap<String, ScrollContainerState>,
    pub local_bools: FxHashMap<(String, String), bool>,
    pub local_strings: FxHashMap<(String, String), String>,
    pub local_numbers: FxHashMap<(String, String), f32>,
    hovered: Option<String>,
    pressed: Option<String>,
    pressed_since: Option<Instant>,
    released: Option<(String, Instant)>,
    /// Which scrolling or cropping element each element sits in.
    clip_containers: FxHashMap<String, String>,
    pointer_sensitive: FxHashSet<String>,
    inert: FxHashSet<String>,
    disabled: FxHashSet<String>,
    pending_values: FxHashMap<String, (ControlValue, Instant)>,
}

type OwnedEventSink = Arc<dyn Fn(OwnedUiEvent) + Send + Sync>;
type SettingMutator = Arc<dyn Fn(&str, &str, &str) + Send + Sync>;

static INTERACTION_STORE: OnceLock<RwLock<InteractionStore>> = OnceLock::new();
static OWNED_EVENT_SINKS: OnceLock<Mutex<Vec<OwnedEventSink>>> = OnceLock::new();
static LOCAL_SETTINGS_MUTATOR: Mutex<Option<SettingMutator>> = Mutex::new(None);
static CONTROL_STATE_VERSION: AtomicU64 = AtomicU64::new(1);

#[inline]
fn bump_control_state_version() {
    CONTROL_STATE_VERSION.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn control_state_version() -> u64 {
    CONTROL_STATE_VERSION.load(Ordering::Acquire)
}

fn store() -> &'static RwLock<InteractionStore> {
    INTERACTION_STORE.get_or_init(|| RwLock::new(InteractionStore::default()))
}

fn event_sinks() -> &'static Mutex<Vec<OwnedEventSink>> {
    OWNED_EVENT_SINKS.get_or_init(|| Mutex::new(Vec::new()))
}

pub fn register_owned_ui_event_sink(cb: impl Fn(OwnedUiEvent) + Send + Sync + 'static) {
    event_sinks().lock().push(Arc::new(cb));
}

pub fn register_setting_bind_mutator(cb: impl Fn(&str, &str, &str) + Send + Sync + 'static) {
    *LOCAL_SETTINGS_MUTATOR.lock() = Some(Arc::new(cb));
}

pub fn register_handler_owner(handler_id: HandlerId, plugin_id: impl Into<String>) {
    store().write().handler_owners.insert(handler_id, plugin_id.into());
}

pub fn unregister_handler_owner(handler_id: HandlerId, plugin_id: &str) {
    let mut guard = store().write();
    if guard.handler_owners.get(&handler_id).is_some_and(|owner| owner == plugin_id) {
        guard.handler_owners.remove(&handler_id);
    }
}

pub fn unregister_handler_owners_for_plugin(plugin_id: &str) {
    let mut guard = store().write();
    guard.handler_owners.retain(|_, owner| owner != plugin_id);
    guard.targets.retain(|_, t| t.plugin_id.as_deref() != Some(plugin_id));
    guard.inputs.retain(|_, b| b.plugin_id.as_deref() != Some(plugin_id));
}

pub fn lookup_handler_owner(handler_id: HandlerId) -> Option<String> {
    store().read().handler_owners.get(&handler_id).cloned()
}

pub fn emit_owned_ui_event(
    plugin_id: Option<&str>,
    handler_id: HandlerId,
    surface_id: Option<&str>,
    node_key: Option<&str>,
    event: UiEvent,
) {
    let resolved_plugin = plugin_id
        .map(str::to_owned)
        .or_else(|| lookup_handler_owner(handler_id))
        .unwrap_or_default();
    let owned = OwnedUiEvent {
        plugin_id: resolved_plugin,
        handler_id,
        surface_id: surface_id.map(str::to_owned),
        node_key: node_key.map(str::to_owned),
        event,
    };
    let sinks = event_sinks().lock().clone();
    for sink in sinks {
        sink(owned.clone());
    }
}

pub fn apply_bind_target_event(bind: &BindTarget, event: &UiEvent) {
    match (bind, event) {
        (BindTarget::Local { surface_id, key }, UiEvent::Toggle(b)) => {
            store()
                .write()
                .local_bools
                .insert((surface_id.clone(), key.clone()), *b);
        }
        (BindTarget::Local { surface_id, key }, UiEvent::Input(s) | UiEvent::Select(s) | UiEvent::TabChange(s) | UiEvent::Radio(s) | UiEvent::Submit(s)) => {
            store()
                .write()
                .local_strings
                .insert((surface_id.clone(), key.clone()), s.clone());
        }
        (BindTarget::Local { surface_id, key }, UiEvent::Slider(v)) => {
            store()
                .write()
                .local_numbers
                .insert((surface_id.clone(), key.clone()), *v);
        }
        (BindTarget::Setting { plugin_id, key }, ev) => {
            let json = match ev {
                UiEvent::Toggle(b) => Some(if *b { "true".to_owned() } else { "false".to_owned() }),
                UiEvent::Input(s) | UiEvent::Select(s) | UiEvent::TabChange(s) | UiEvent::Radio(s) | UiEvent::Submit(s) => {
                    serde_json::to_string(s).ok()
                }
                UiEvent::Slider(v) => Some(if (v - v.round()).abs() < 1e-4 {
                    format!("{}", v.round() as i64)
                } else {
                    format!("{v:.3}")
                }),
                _ => None,
            };
            let mutator = LOCAL_SETTINGS_MUTATOR.lock().clone();
            if let (Some(j), Some(cb)) = (json, mutator) {
                cb(plugin_id, key, &j);
            }
        }
        _ => {}
    }
}

pub fn get_local_bind_bool(surface_id: &str, key: &str) -> Option<bool> {
    store()
        .read()
        .local_bools
        .get(&(surface_id.to_owned(), key.to_owned()))
        .copied()
}

pub fn get_local_bind_string(surface_id: &str, key: &str) -> Option<String> {
    store()
        .read()
        .local_strings
        .get(&(surface_id.to_owned(), key.to_owned()))
        .cloned()
}

pub fn get_local_bind_number(surface_id: &str, key: &str) -> Option<f32> {
    store()
        .read()
        .local_numbers
        .get(&(surface_id.to_owned(), key.to_owned()))
        .copied()
}

fn register_interactive_target_locked(guard: &mut InteractionStore, spec: InteractiveTargetSpec) {
    if spec.element_id.is_empty() {
        return;
    }
    if let (Some(hid), Some(pid)) = (spec.handler_id, spec.plugin_id.as_ref()) {
        guard.handler_owners.insert(hid, pid.clone());
    }
    if let Some(input_key) = spec.focus_input_key.as_ref() {
        let existing = guard.inputs.contains_key(input_key);
        if !existing {
            let initial = spec.focus_initial_value.clone().unwrap_or_default();
            let cur = initial.len();
            guard.inputs.insert(
                input_key.clone(),
                TextInputBuffer {
                    value: initial,
                    cursor_byte: cur,
                    numeric_only: spec.focus_numeric,
                    secret: spec.focus_secret,
                    max_len: 512,
                    plugin_id: spec.plugin_id.clone(),
                    surface_id: spec.surface_id.clone(),
                    handler_id: spec.handler_id,
                    bind: spec.bind.clone(),
                    on_change_cb_key: Some(spec.element_id.clone()),
                },
            );
        } else {
            let focused_match = guard.focused_input.as_deref() == Some(input_key.as_str());
            if let Some(buf) = guard.inputs.get_mut(input_key) {
                if let Some(ref val) = spec.focus_initial_value {
                    if !focused_match && &buf.value != val {
                        buf.value = val.clone();
                        buf.cursor_byte = buf.value.len();
                        bump_control_state_version();
                    }
                }
                buf.handler_id = spec.handler_id;
                buf.bind = spec.bind.clone();
                buf.on_change_cb_key = Some(spec.element_id.clone());
            }
        }
    }
    guard.targets.insert(spec.element_id.clone(), spec);
}

pub fn register_interactive_target(spec: InteractiveTargetSpec) {
    if spec.element_id.is_empty() {
        return;
    }
    let mut guard = store().write();
    register_interactive_target_locked(&mut guard, spec);
}

pub(crate) struct PointerSnapshot {
    pub hovered: Option<String>,
    pub dragged: Option<String>,
    pub pressed: Option<String>,
    pub is_press_over: bool,
}

/// Captures hovered, dragged, and pressed element IDs under a single read lock.
pub(crate) fn pointer_snapshot() -> PointerSnapshot {
    let guard = store().read();
    let (pressed, is_press_over) = if guard.pressed.is_some() {
        (guard.pressed.clone(), false)
    } else {
        match &guard.released {
            Some((id, until)) if Instant::now() < *until => (Some(id.clone()), true),
            _ => (None, false),
        }
    };
    PointerSnapshot {
        hovered: guard.hovered.clone(),
        dragged: guard.active_slider.as_ref().map(|d| d.element_id.clone()),
        pressed,
        is_press_over,
    }
}

pub(crate) struct NodeRegistration {
    pub element_id: String,
    pub target: Option<InteractiveTargetSpec>,
    pub clip: Option<String>,
    pub inert: bool,
    pub disabled: bool,
    pub pointer_sensitive: bool,
}

pub(crate) struct BorrowedRegistration<'a> {
    pub element_id: &'a str,
    pub layer: PaintLayer,
    pub plugin_id: Option<&'a str>,
    pub surface_id: Option<&'a str>,
    pub handler_id: Option<HandlerId>,
    pub bind: Option<&'a BindTarget>,
    pub on_click: Option<&'a Arc<dyn Fn() + Send + Sync>>,
    pub on_change: Option<&'a Arc<dyn Fn(UiEvent) + Send + Sync>>,
    pub slider: Option<SliderDragSpec>,
    pub focus_input: Option<&'a (String, bool, bool, Option<String>)>,
    pub needs_target: bool,
    pub clip: Option<Rc<str>>,
    pub inert: bool,
    pub disabled: bool,
    pub pointer_sensitive: bool,
}

fn target_matches_borrowed(
    existing: &InteractiveTargetSpec,
    reg: &BorrowedRegistration<'_>,
) -> bool {
    let on_click_eq = match (&existing.on_click, reg.on_click) {
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        (None, None) => true,
        _ => false,
    };
    let on_change_eq = match (&existing.on_change, reg.on_change) {
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        (None, None) => true,
        _ => false,
    };
    let focus_eq = match reg.focus_input {
        Some((key, numeric, secret, value)) => {
            existing.focus_input_key.as_deref() == Some(key.as_str())
                && existing.focus_numeric == *numeric
                && existing.focus_secret == *secret
                && existing.focus_initial_value.as_deref() == value.as_deref()
        }
        None => {
            existing.focus_input_key.is_none()
                && !existing.focus_numeric
                && !existing.focus_secret
                && existing.focus_initial_value.is_none()
        }
    };
    existing.layer == reg.layer
        && existing.plugin_id.as_deref() == reg.plugin_id
        && existing.surface_id.as_deref() == reg.surface_id
        && existing.handler_id == reg.handler_id
        && existing.bind.as_ref() == reg.bind
        && on_click_eq
        && on_change_eq
        && existing.slider == reg.slider
        && focus_eq
}

/// Applies all per-node interaction registrations from a borrowed render pass under one write lock,
/// skipping allocations for entries already matching the store.
pub(crate) fn flush_borrowed_interaction_batch(batch: &[BorrowedRegistration<'_>]) {
    if batch.is_empty() {
        return;
    }
    let mut guard = store().write();
    for reg in batch {
        if reg.needs_target {
            let skip = guard
                .targets
                .get(reg.element_id)
                .is_some_and(|existing| target_matches_borrowed(existing, reg))
                && reg.handler_id.is_none_or(|h| {
                    guard.handler_owners.get(&h).map(String::as_str) == Some(reg.element_id)
                });
            if !skip {
                let (focus_key, focus_numeric, focus_secret, focus_value) = match reg.focus_input {
                    Some((key, numeric, secret, value)) => {
                        (Some(key.clone()), *numeric, *secret, value.clone())
                    }
                    None => (None, false, false, None),
                };
                let id = reg.element_id.to_owned();
                register_interactive_target_locked(
                    &mut guard,
                    InteractiveTargetSpec {
                        element_id: id.clone(),
                        node_key: id,
                        layer: reg.layer,
                        plugin_id: reg.plugin_id.map(str::to_owned),
                        surface_id: reg.surface_id.map(str::to_owned),
                        handler_id: reg.handler_id,
                        bind: reg.bind.cloned(),
                        on_click: reg.on_click.cloned(),
                        on_change: reg.on_change.cloned(),
                        slider: reg.slider,
                        focus_input_key: focus_key,
                        focus_numeric,
                        focus_secret,
                        focus_initial_value: focus_value,
                    },
                );
            }
        }
        match reg.clip.as_deref() {
            Some(container) => {
                if guard.clip_containers.get(reg.element_id).map(String::as_str) != Some(container) {
                    guard
                        .clip_containers
                        .insert(reg.element_id.to_owned(), container.to_owned());
                }
            }
            None => {
                if guard.clip_containers.contains_key(reg.element_id) {
                    guard.clip_containers.remove(reg.element_id);
                }
            }
        }
        if reg.inert {
            if !guard.inert.contains(reg.element_id) {
                guard.inert.insert(reg.element_id.to_owned());
            }
        } else if guard.inert.contains(reg.element_id) {
            guard.inert.remove(reg.element_id);
        }
        if reg.disabled {
            if !guard.disabled.contains(reg.element_id) {
                guard.disabled.insert(reg.element_id.to_owned());
            }
        } else if guard.disabled.contains(reg.element_id) {
            guard.disabled.remove(reg.element_id);
        }
        if reg.pointer_sensitive && !guard.pointer_sensitive.contains(reg.element_id) {
            guard.pointer_sensitive.insert(reg.element_id.to_owned());
        }
    }
}

/// Applies all per-node interaction registrations from a single render pass under one write lock.
pub(crate) fn flush_interaction_batch(batch: Vec<NodeRegistration>) {
    if batch.is_empty() {
        return;
    }
    let mut guard = store().write();
    for reg in batch {
        if let Some(spec) = reg.target {
            let skip = guard.targets.get(&spec.element_id).is_some_and(|existing| {
                let on_click_eq = match (&existing.on_click, &spec.on_click) {
                    (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                    (None, None) => true,
                    _ => false,
                };
                let on_change_eq = match (&existing.on_change, &spec.on_change) {
                    (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                    (None, None) => true,
                    _ => false,
                };
                existing.layer == spec.layer
                    && existing.plugin_id == spec.plugin_id
                    && existing.surface_id == spec.surface_id
                    && existing.handler_id == spec.handler_id
                    && existing.bind == spec.bind
                    && on_click_eq
                    && on_change_eq
                    && existing.slider == spec.slider
                    && existing.focus_input_key == spec.focus_input_key
                    && existing.focus_numeric == spec.focus_numeric
                    && existing.focus_secret == spec.focus_secret
                    && existing.focus_initial_value == spec.focus_initial_value
            }) && spec.handler_id.is_none_or(|h| {
                guard.handler_owners.get(&h).map(String::as_str) == Some(spec.element_id.as_str())
            });
            if !skip {
                register_interactive_target_locked(&mut guard, spec);
            }
        }
        match reg.clip {
            Some(container) => {
                if guard.clip_containers.get(&reg.element_id).map(String::as_str)
                    != Some(container.as_str())
                {
                    guard.clip_containers.insert(reg.element_id.clone(), container);
                }
            }
            None => {
                if guard.clip_containers.contains_key(&reg.element_id) {
                    guard.clip_containers.remove(&reg.element_id);
                }
            }
        }
        if reg.inert {
            if !guard.inert.contains(&reg.element_id) {
                guard.inert.insert(reg.element_id.clone());
            }
        } else if guard.inert.contains(&reg.element_id) {
            guard.inert.remove(&reg.element_id);
        }
        if reg.disabled {
            if !guard.disabled.contains(&reg.element_id) {
                guard.disabled.insert(reg.element_id.clone());
            }
        } else if guard.disabled.contains(&reg.element_id) {
            guard.disabled.remove(&reg.element_id);
        }
        if reg.pointer_sensitive && !guard.pointer_sensitive.contains(&reg.element_id) {
            guard.pointer_sensitive.insert(reg.element_id);
        }
    }
}

/// The control under the pointer. Rendering reads this to pick hover colours.
pub fn hovered_element_id() -> Option<String> {
    store().read().hovered.clone()
}

/// The control the primary button went down on and has not been released from.
pub fn pressed_element_id() -> Option<String> {
    store().read().pressed.clone()
}

/// Returns true if an element that looks different while hovered was entered or left.
pub fn set_hovered_element(id: Option<&str>) -> bool {
    let mut guard = store().write();
    if guard.hovered.as_deref() == id {
        return false;
    }
    let left = std::mem::replace(&mut guard.hovered, id.map(str::to_owned));
    let sensitive = |id: Option<&str>| id.is_some_and(|i| guard.pointer_sensitive.contains(i));
    sensitive(left.as_deref()) || sensitive(id)
}

pub fn set_pressed_element(id: Option<&str>) -> bool {
    let mut guard = store().write();
    if guard.pressed.as_deref() == id {
        return false;
    }
    let was_pressed = std::mem::replace(&mut guard.pressed, id.map(str::to_owned));
    let since = guard.pressed_since.take();
    guard.pressed_since = id.map(|_| Instant::now());
    guard.released = was_pressed
        .filter(|_| id.is_none())
        .zip(since.map(|at| at + MIN_PRESS_SHOWN));
    true
}

/// Whether the part of `id` at this point has scrolled out of view.
pub(crate) fn is_clipped_at(id: &str, x: f32, y: f32) -> bool {
    let guard = store().read();
    let mut current = id;
    for _ in 0..MAX_CLIP_DEPTH {
        let Some(container) = guard.clip_containers.get(current) else {
            return false;
        };
        if let Some(r) = guard.anchors.get(container) {
            if x < r.left || x > r.right || y < r.top || y > r.bottom {
                return true;
            }
        }
        current = container;
    }
    false
}

/// Marks elements whose look depends on the pointer, so moving across plain content does not
/// cause a redraw.
pub fn mark_pointer_sensitive(id: &str) {
    if id.is_empty() || store().read().pointer_sensitive.contains(id) {
        return;
    }
    store().write().pointer_sensitive.insert(id.to_owned());
}

/// Plain content has ids too, but the pointer goes through it to whatever is behind. Ids that
/// were never marked can be hit.
pub fn set_inert(id: &str, inert: bool) {
    if id.is_empty() || store().read().inert.contains(id) == inert {
        return;
    }
    let mut guard = store().write();
    if inert {
        guard.inert.insert(id.to_owned());
    } else {
        guard.inert.remove(id);
    }
}

pub fn is_inert(id: &str) -> bool {
    store().read().inert.contains(id)
}

/// A disabled control still takes the click, so that nothing behind it reacts instead.
pub fn set_disabled(id: &str, disabled: bool) {
    if id.is_empty() || store().read().disabled.contains(id) == disabled {
        return;
    }
    let mut guard = store().write();
    if disabled {
        guard.disabled.insert(id.to_owned());
    } else {
        guard.disabled.remove(id);
    }
}

pub fn is_disabled(id: &str) -> bool {
    store().read().disabled.contains(id)
}

pub fn is_text_input_target(id: &str) -> bool {
    crate::native_settings::is_settings_text_field(id)
        || store()
            .read()
            .targets
            .get(id)
            .is_some_and(|t| t.focus_input_key.is_some())
}

/// Targets that act on the way down because the pointer keeps controlling them, or because they
/// only move focus.
pub fn acts_on_press(id: &str) -> bool {
    is_text_input_target(id)
        || store()
            .read()
            .targets
            .get(id)
            .is_some_and(|t| t.slider.is_some())
}

/// Shows `value` right away. The host applies the change in the background, and the control
/// would otherwise snap back until the next snapshot arrives.
pub fn set_pending_value(id: &str, value: ControlValue) {
    store()
        .write()
        .pending_values
        .insert(id.to_owned(), (value, Instant::now()));
    bump_control_state_version();
}

/// The value `id` should show, given what the host last reported.
pub fn shown_value(id: &str, reported: ControlValue) -> ControlValue {
    let pending = store().read().pending_values.get(id).cloned();
    let Some((value, since)) = pending else {
        return reported;
    };
    if since.elapsed() > PENDING_VALUE_TIMEOUT {
        store().write().pending_values.remove(id);
        bump_control_state_version();
        return reported;
    }
    value
}

pub fn shown_bool(id: &str, reported: bool) -> bool {
    match shown_value(id, ControlValue::Bool(reported)) {
        ControlValue::Bool(b) => b,
        _ => reported,
    }
}

pub fn shown_number(id: &str, reported: f32) -> f32 {
    let dragged = {
        let guard = store().read();
        guard
            .active_slider
            .as_ref()
            .filter(|d| d.element_id == id)
            .map(|d| d.spec.value)
    };
    if let Some(value) = dragged {
        return value;
    }
    match shown_value(id, ControlValue::Number(reported)) {
        ControlValue::Number(n) => n,
        _ => reported,
    }
}

pub fn shown_text(id: &str, reported: &str) -> String {
    match shown_value(id, ControlValue::Text(reported.to_owned())) {
        ControlValue::Text(t) => t,
        _ => reported.to_owned(),
    }
}

/// The host calls this once it has worked through every queued change and reported the result.
/// Controls go back to showing what it reported, which also undoes changes that failed. Values
/// set after `started`, when the host began its last change, still wait for their turn.
/// Returns whether anything settled.
pub fn settle_pending_values(started: Instant) -> bool {
    let mut guard = store().write();
    let before = guard.pending_values.len();
    guard.pending_values.retain(|_, (_, since)| *since > started);
    let settled = guard.pending_values.len() != before;
    if settled {
        bump_control_state_version();
    }
    settled
}

pub(crate) fn has_pending_values() -> bool {
    !store().read().pending_values.is_empty()
}

pub fn forget_pending_values() {
    store().write().pending_values.clear();
    bump_control_state_version();
}

pub fn clear_retained_targets_for_surface(surface_prefix: &str) {
    store()
        .write()
        .targets
        .retain(|_, spec| spec.surface_id.as_deref() != Some(surface_prefix));
    forget_elements(|id| id.starts_with(surface_prefix));
}

/// For leaving the settings page. The chat bar and plugin slots stay on screen.
pub(crate) fn forget_settings_page_elements() {
    forget_elements(crate::prepaint::is_settings_page_element);
}

fn forget_elements(is_gone: impl Fn(&str) -> bool) {
    let mut guard = store().write();
    guard.targets.retain(|id, _| !is_gone(id));
    guard.pointer_sensitive.retain(|id| !is_gone(id));
    guard.inert.retain(|id| !is_gone(id));
    guard.disabled.retain(|id| !is_gone(id));
    guard.clip_containers.retain(|id, _| !is_gone(id));
}

pub fn layer_for_element(element_id: &str) -> Option<PaintLayer> {
    store().read().targets.get(element_id).map(|t| t.layer)
}

pub fn record_measured_anchor(element_id: &str, rect: ClipRectF) {
    if store().read().anchors.get(element_id) == Some(&rect) {
        return;
    }
    let mut guard = store().write();
    if guard.anchors.len() > MAX_ANCHORS && !guard.anchors.contains_key(element_id) {
        guard.anchors.clear();
    }
    guard.anchors.insert(element_id.to_owned(), rect);
}

pub fn get_measured_anchor(element_id: &str) -> Option<ClipRectF> {
    store().read().anchors.get(element_id).copied()
}

pub fn set_open_select_overlay(select_id: Option<&str>) {
    {
        let mut guard = store().write();
        if guard.open_select_id.as_deref() == select_id {
            return;
        }
        guard.open_select_id = select_id.map(str::to_owned);
    }
    crate::animations::request_animation_frame_pace();
}

pub fn open_select_overlay_id() -> Option<String> {
    store().read().open_select_id.clone()
}

pub fn is_text_input_focused() -> bool {
    store().read().focused_input.is_some()
}

pub fn focused_input_key() -> Option<String> {
    store().read().focused_input.clone()
}

pub fn set_focused_input_key(key: Option<&str>) {
    {
        let mut guard = store().write();
        if guard.focused_input.as_deref() == key {
            return;
        }
        guard.focused_input = key.map(str::to_owned);
    }
    bump_control_state_version();
    crate::animations::request_animation_frame_pace();
}

pub fn text_input_value(key: &str) -> Option<String> {
    store().read().inputs.get(key).map(|b| b.value.clone())
}

/// The text being edited in `key` and the byte offset of the caret, while it has the focus.
pub fn text_input_caret(key: &str) -> Option<(String, usize)> {
    let guard = store().read();
    if guard.focused_input.as_deref() != Some(key) {
        return None;
    }
    guard.inputs.get(key).map(|buf| {
        let mut caret = buf.cursor_byte.min(buf.value.len());
        while !buf.value.is_char_boundary(caret) {
            caret -= 1;
        }
        (buf.value.clone(), caret)
    })
}

pub fn set_text_input_value(key: &str, value: impl Into<String>) {
    let mut guard = store().write();
    let val = value.into();
    let len = val.len();
    let entry = guard.inputs.entry(key.to_owned()).or_default();
    entry.value = val;
    entry.cursor_byte = len;
    bump_control_state_version();
}

pub fn handle_focused_input_char(codepoint: u32) -> bool {
    let Some(ch) = char::from_u32(codepoint) else {
        return false;
    };
    let (changed, next_val, bind, hid, pid, sid, cb_key) = {
        let mut guard = store().write();
        let Some(fkey) = guard.focused_input.clone() else {
            return false;
        };
        let Some(buf) = guard.inputs.get_mut(&fkey) else {
            return false;
        };
        let changed = buf.insert_char(ch);
        (
            changed,
            buf.value.clone(),
            buf.bind.clone(),
            buf.handler_id,
            buf.plugin_id.clone(),
            buf.surface_id.clone(),
            buf.on_change_cb_key.clone(),
        )
    };
    if changed {
        bump_control_state_version();
        dispatch_input_mutation(
            cb_key.as_deref(),
            bind.as_ref(),
            hid,
            pid.as_deref(),
            sid.as_deref(),
            UiEvent::Input(next_val),
        );
        crate::animations::request_animation_frame_pace();
    }
    true
}

pub fn handle_focused_input_key_down(vk: u32, ctrl: bool) -> bool {
    const VK_BACK: u32 = 0x08;
    const VK_RETURN: u32 = 0x0D;
    const VK_ESCAPE: u32 = 0x1B;
    const VK_LEFT: u32 = 0x25;
    const VK_RIGHT: u32 = 0x27;
    const VK_HOME: u32 = 0x24;
    const VK_END: u32 = 0x23;
    const VK_DELETE: u32 = 0x2E;
    const VK_C: u32 = 0x43;

    let mut clear_focus = false;
    let mut submit = false;
    let mut caret_moved = false;
    let (mut changed, mut next_val, mut bind, mut hid, mut pid, mut sid, mut cb_key) =
        (false, String::new(), None, None, None, None, None);

    {
        let mut guard = store().write();
        let Some(fkey) = guard.focused_input.clone() else {
            return false;
        };
        if vk == VK_ESCAPE {
            clear_focus = true;
        } else if let Some(buf) = guard.inputs.get_mut(&fkey) {
            if ctrl && vk == VK_C {
                let _ = copy_text_to_windows_clipboard(&buf.value);
                return true;
            }
            let caret_before = buf.cursor_byte;
            match vk {
                VK_BACK => changed = buf.backspace(),
                VK_DELETE => changed = buf.delete_forward(),
                VK_LEFT => buf.move_left(),
                VK_RIGHT => buf.move_right(),
                VK_HOME => buf.cursor_byte = 0,
                VK_END => buf.cursor_byte = buf.value.len(),
                VK_RETURN => {
                    submit = true;
                    clear_focus = true;
                }
                _ => return false,
            }
            caret_moved = buf.cursor_byte != caret_before;
            next_val = buf.value.clone();
            bind = buf.bind.clone();
            hid = buf.handler_id;
            pid = buf.plugin_id.clone();
            sid = buf.surface_id.clone();
            cb_key = buf.on_change_cb_key.clone();
        }
        if clear_focus {
            guard.focused_input = None;
        }
    }

    if changed {
        dispatch_input_mutation(
            cb_key.as_deref(),
            bind.as_ref(),
            hid,
            pid.as_deref(),
            sid.as_deref(),
            UiEvent::Input(next_val.clone()),
        );
    }
    if submit {
        dispatch_input_mutation(
            cb_key.as_deref(),
            bind.as_ref(),
            hid,
            pid.as_deref(),
            sid.as_deref(),
            UiEvent::Submit(next_val),
        );
    }
    if changed || caret_moved || clear_focus || submit {
        bump_control_state_version();
        crate::animations::request_animation_frame_pace();
    }
    true
}

fn dispatch_input_mutation(
    cb_key: Option<&str>,
    bind: Option<&BindTarget>,
    hid: Option<HandlerId>,
    pid: Option<&str>,
    sid: Option<&str>,
    event: UiEvent,
) {
    if let Some(b) = bind {
        apply_bind_target_event(b, &event);
    }
    let change_cb = cb_key.and_then(|k| {
        store()
            .read()
            .targets
            .get(k)
            .and_then(|t| t.on_change.clone())
    });
    if let Some(cb) = change_cb {
        cb(event.clone());
    }
    if let Some(handler_id) = hid {
        emit_owned_ui_event(pid, handler_id, sid, cb_key, event);
    }
}

pub fn begin_slider_drag_at(element_id: &str, rect: ClipRectF, logical_x: f32) -> bool {
    let slider_spec = store()
        .read()
        .targets
        .get(element_id)
        .and_then(|t| t.slider);
    let Some(spec) = slider_spec else {
        return false;
    };
    {
        let mut guard = store().write();
        guard.active_slider = Some(ActiveSliderDrag {
            element_id: element_id.to_owned(),
            rect,
            spec,
            grab_offset: grab_offset(&spec, rect, logical_x),
            moved: false,
        });
    }
    bump_control_state_version();
    update_active_slider_drag(logical_x)
}

/// Where the thumb's middle can go, as the left end and the length of the way.
fn slider_travel(rect: ClipRectF) -> (f32, f32) {
    let inset = zoomed(crate::ui_kit::SLIDER_THUMB_INSET).min(rect.width() * 0.25);
    (rect.left + inset, (rect.width() - 2.0 * inset).max(1.0))
}

fn grab_offset(spec: &SliderDragSpec, rect: ClipRectF, x: f32) -> f32 {
    let (left, length) = slider_travel(rect);
    let ratio = (spec.value - spec.min) / (spec.max - spec.min).max(1e-4);
    let from_thumb = x - (left + ratio.clamp(0.0, 1.0) * length);
    if from_thumb.abs() <= zoomed(SLIDER_THUMB_RADIUS) {
        from_thumb
    } else {
        0.0
    }
}

pub fn update_active_slider_drag(logical_x: f32) -> bool {
    let Some(drag) = store().read().active_slider.clone() else {
        return false;
    };
    let spec = drag.spec;
    let (left, length) = slider_travel(drag.rect);
    let ratio = ((logical_x - drag.grab_offset - left) / length).clamp(0.0, 1.0);
    let step = spec.step.max(1e-4);
    let raw = spec.min + ratio * (spec.max - spec.min);
    let snapped = (spec.min + ((raw - spec.min) / step).round() * step)
        .max(spec.min)
        .min(spec.max);
    if (snapped - spec.value).abs() < 1e-5 {
        return true;
    }
    {
        let mut guard = store().write();
        if let Some(active) = guard.active_slider.as_mut() {
            active.spec.value = snapped;
            active.moved = true;
        }
        if let Some(slider) = guard
            .targets
            .get_mut(&drag.element_id)
            .and_then(|t| t.slider.as_mut())
        {
            slider.value = snapped;
        }
    }
    bump_control_state_version();
    emit_slider_value(&drag.element_id, snapped, SliderPhase::Dragging);
    crate::animations::request_animation_frame_pace();
    true
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SliderPhase {
    Dragging,
    Released,
}

/// Plugins hear every step of a drag. Stored settings are only written once, on release.
fn emit_slider_value(element_id: &str, value: f32, phase: SliderPhase) {
    let Some(target) = store().read().targets.get(element_id).cloned() else {
        return;
    };
    let event = UiEvent::Slider(value);
    let is_stored = matches!(target.bind, Some(BindTarget::Setting { .. }));
    if let Some(bind) = target.bind.as_ref() {
        if !is_stored || phase == SliderPhase::Released {
            apply_bind_target_event(bind, &event);
        }
    }
    if phase == SliderPhase::Released {
        if let Some(cb) = target.on_change.as_ref() {
            cb(event);
        }
        return;
    }
    if let Some(handler_id) = target.handler_id {
        emit_owned_ui_event(
            target.plugin_id.as_deref(),
            handler_id,
            target.surface_id.as_deref(),
            Some(&target.node_key),
            event,
        );
    }
}

pub fn end_active_slider_drag() -> bool {
    let Some(drag) = store().write().active_slider.take() else {
        return false;
    };
    bump_control_state_version();
    if drag.moved {
        // Only if letting go gives the host something to do, because that is what settles it.
        let is_saved = store().read().targets.get(&drag.element_id).is_some_and(|t| {
            t.on_change.is_some() || matches!(t.bind, Some(BindTarget::Setting { .. }))
        });
        if is_saved {
            set_pending_value(&drag.element_id, ControlValue::Number(drag.spec.value));
        }
        emit_slider_value(&drag.element_id, drag.spec.value, SliderPhase::Released);
    }
    crate::animations::request_animation_frame_pace();
    true
}

pub fn is_slider_dragging() -> bool {
    store().read().active_slider.is_some()
}

pub fn is_slider_dragged(element_id: &str) -> bool {
    store()
        .read()
        .active_slider
        .as_ref()
        .is_some_and(|d| d.element_id == element_id)
}

pub fn dispatch_registered_target(element_id: &str, measured_rect: Option<ClipRectF>) -> bool {
    if let Some(r) = measured_rect {
        if begin_slider_drag_at(element_id, r, r.left + r.width() * 0.5) {
            return end_active_slider_drag();
        }
    }
    let target_opt = store().read().targets.get(element_id).cloned();
    let Some(target) = target_opt else {
        return false;
    };
    if let Some(ref input_key) = target.focus_input_key {
        set_focused_input_key(Some(input_key));
    }
    if let Some(ref cb) = target.on_click {
        cb();
    }
    if let Some(ref cb) = target.on_change {
        let ev = if let Some(slider) = target.slider {
            UiEvent::Slider(slider.value)
        } else {
            UiEvent::Click
        };
        if let Some(ref b) = target.bind {
            apply_bind_target_event(b, &ev);
        }
        cb(ev);
    }
    let reports_clicks = target.slider.is_none() && target.focus_input_key.is_none();
    if let Some(hid) = target.handler_id.filter(|_| reports_clicks) {
        emit_owned_ui_event(
            target.plugin_id.as_deref(),
            hid,
            target.surface_id.as_deref(),
            Some(&target.node_key),
            UiEvent::Click,
        );
        return true;
    }
    target.on_click.is_some()
        || target.on_change.is_some()
        || target.focus_input_key.is_some()
}

pub fn dispatch_registered_click_at(
    element_id: &str,
    measured_rect: ClipRectF,
    logical_x: f32,
) -> bool {
    if begin_slider_drag_at(element_id, measured_rect, logical_x) {
        return true;
    }
    dispatch_registered_target(element_id, Some(measured_rect))
}

pub fn update_scroll_container(key: &str, viewport_h: f32, content_h: f32) -> f32 {
    let mut guard = store().write();
    let entry = guard.scrolls.entry(key.to_owned()).or_default();
    entry.viewport_h = viewport_h;
    entry.content_h = content_h;
    let max_scroll = (content_h - viewport_h).max(0.0);
    entry.offset_y = entry.offset_y.clamp(0.0, max_scroll);
    entry.offset_y
}

pub fn scroll_container_wheel(key: &str, delta_px: f32) -> bool {
    let mut guard = store().write();
    if let Some(entry) = guard.scrolls.get_mut(key) {
        return entry.apply_wheel(delta_px);
    }
    false
}
