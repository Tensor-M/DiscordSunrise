use egui::{Event, Key, Modifiers, PointerButton, Pos2, Vec2};
use parking_lot::Mutex;
use std::cell::Cell;
use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicPtr, AtomicU8, AtomicU32, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use sunrise_abi::{HandlerId, Shortcut};
use windows::Win32::Foundation::{BOOL, HINSTANCE, HMODULE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::System::LibraryLoader::{
    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
    GetModuleHandleExW,
};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetCapture, GetKeyState, ReleaseCapture, SetCapture, TME_LEAVE,
    TRACKMOUSEEVENT, TrackMouseEvent, VK_BACK, VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE,
    VK_HOME, VK_LEFT, VK_MENU, VK_NEXT, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_SPACE, VK_TAB,
    VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CallWindowProcW, GWLP_WNDPROC, GetWindowLongPtrW, GetWindowThreadProcessId,
    HHOOK, IsIconic, KillTimer, MSG, PEEK_MESSAGE_REMOVE_TYPE, PM_REMOVE, PostMessageW, SetTimer,
    SetWindowLongPtrW, SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx, WH_GETMESSAGE,
    WM_APP, WM_CANCELMODE, WM_CAPTURECHANGED, WM_CHAR, WM_DESTROY, WM_DPICHANGED, WM_ENDSESSION,
    WM_KEYDOWN, WM_KEYUP, WM_KILLFOCUS, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NULL, WM_RBUTTONDOWN,
    WM_RBUTTONUP, WM_SIZE, WM_SYSKEYDOWN, WM_TIMER, WNDPROC,
};
use windows::core::PCWSTR;

pub const WM_MOUSELEAVE: u32 = 0x02A3;
pub const WM_SUNRISE_RENDER_OVERLAY: u32 = WM_APP + 0x5352;
pub const WM_SUNRISE_UI_TASK: u32 = WM_APP + 0x5353;
pub const WM_SUNRISE_RESYNC_WPARAM: usize = 0x5352_0000;
pub const SUNRISE_OVERLAY_TIMER_ID: usize = 0x5352_0001;
pub const SUNRISE_CHATBAR_ANIM_TIMER_ID: usize = 0x5352_0002;
const SUNRISE_TASK_TIMER_ID: usize = 0x5352_0003;
pub const CHATBAR_ANIM_TIMER_INTERVAL_MS: u32 = 16;
const MK_LBUTTON_FLAG: usize = 0x0001;
/// A key code that no key has.
const UNASSIGNED_KEY: usize = 0xE8;
/// Windows leaves this bit of a key message unused.
const FOR_DISCORD_ONLY: isize = 1 << 25;

pub type FnPeekMessageW =
    unsafe extern "system" fn(*mut MSG, HWND, u32, u32, PEEK_MESSAGE_REMOVE_TYPE) -> BOOL;

use crate::dcomp::ClipRectF;
use crate::error::GpuiError;
use crate::picker::read_text_from_windows_clipboard;

static ORIG_WNDPROC: AtomicIsize = AtomicIsize::new(0);
static SUBCLASSED_HWND: AtomicIsize = AtomicIsize::new(0);
static SUBCLASSED_UI_TID: AtomicU32 = AtomicU32::new(0);
static WNDPROC_PASSTHROUGH: AtomicBool = AtomicBool::new(false);
static PASSTHROUGH_HWND: AtomicIsize = AtomicIsize::new(0);
static CACHED_DPI_SCALE_BITS: AtomicU32 = AtomicU32::new(0);
static LAST_REAL_MOUSE_LPARAM: AtomicIsize = AtomicIsize::new(0);
static MOUSE_LEAVE_TRACKED: AtomicBool = AtomicBool::new(false);
static CONSUMED_NATIVE_LBUTTON_DOWN: AtomicBool = AtomicBool::new(false);
static NATIVE_PRESS_CAPTURED: AtomicBool = AtomicBool::new(false);
static GETMSG_HOOK: AtomicIsize = AtomicIsize::new(0);
static ORIG_PEEK_MESSAGE_W: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static OVERLAY_TIMER_RUNNING: AtomicBool = AtomicBool::new(false);
static OVERLAY_TIMER_INTERVAL_MS: AtomicU32 = AtomicU32::new(0);
static CHATBAR_ANIM_TIMER_RUNNING: AtomicBool = AtomicBool::new(false);
static OVERLAY_REDRAW_POSTED: AtomicBool = AtomicBool::new(false);
static GLOBAL_INPUT_ROUTER: OnceLock<Arc<Mutex<InputRouter>>> = OnceLock::new();
static GLOBAL_INPUT_ROUTER_FLAGS: AtomicU8 = AtomicU8::new(0);

const ROUTER_FLAG_DRAWER_OPEN: u8 = 1 << 0;
const ROUTER_FLAG_PICKER_ACTIVE: u8 = 1 << 1;
const ROUTER_FLAG_EGUI_WANTS_KEYBOARD: u8 = 1 << 2;
const ROUTER_FLAG_HAS_HIT_RECTS: u8 = 1 << 3;
const ROUTER_FLAG_POINTER_IN_OVERLAY: u8 = 1 << 4;
const ROUTER_FLAGS_POINTER_ACTIVE: u8 =
    ROUTER_FLAG_DRAWER_OPEN | ROUTER_FLAG_PICKER_ACTIVE | ROUTER_FLAG_HAS_HIT_RECTS;
const ROUTER_FLAGS_POINTER_MOVE: u8 =
    ROUTER_FLAGS_POINTER_ACTIVE | ROUTER_FLAG_POINTER_IN_OVERLAY;
const ROUTER_FLAGS_EGUI_KEYBOARD: u8 =
    ROUTER_FLAG_DRAWER_OPEN | ROUTER_FLAG_EGUI_WANTS_KEYBOARD;
static BEFORE_EXIT_CB: Mutex<Option<Arc<dyn Fn() + Send + Sync>>> = Mutex::new(None);
static OVERLAY_RENDER_CALLBACK: Mutex<Option<Arc<dyn Fn(HWND) -> bool + Send + Sync>>> =
    Mutex::new(None);
static UI_THREAD_TASKS: OnceLock<Mutex<VecDeque<Box<dyn FnOnce(HWND) + Send + 'static>>>> =
    OnceLock::new();
static DELAYED_TASKS: Mutex<Vec<DelayedTask>> = Mutex::new(Vec::new());

struct DelayedTask {
    due: Instant,
    run: Box<dyn FnOnce(HWND) + Send>,
}

thread_local! {
    static IN_OVERLAY_RENDER: Cell<bool> = const { Cell::new(false) };
}

#[derive(Debug, Clone, PartialEq)]
pub struct OverlayHitRect {
    pub slot_id: String,
    pub target_id: u64,
    pub rect: ClipRectF,
    pub z_order: u32,
    pub occluded: bool,
    pub handler_id: Option<HandlerId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyAction {
    ToggleDrawer,
    TogglePicker,
    EscapeClose,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowInputDecision {
    PassToPhoenix,
    ConsumeByOverlay { synthesize_phoenix_leave: bool },
}

#[derive(Debug, Default)]
pub struct InputRouter {
    drawer_open: bool,
    pub drawer_rect: Option<ClipRectF>,
    picker_active: bool,
    egui_wants_keyboard: bool,
    hit_rects: Vec<OverlayHitRect>,
    pointer_in_overlay: bool,
    pub pointer_pos: Pos2,
    pub egui_events: VecDeque<Event>,
    pub pending_hotkeys: VecDeque<HotkeyAction>,
    pub pixels_per_point: f32,
}

impl Drop for InputRouter {
    fn drop(&mut self) {
        if let Some(global) = GLOBAL_INPUT_ROUTER.get() {
            if std::ptr::eq(self as *const Self, global.data_ptr().cast_const()) {
                GLOBAL_INPUT_ROUTER_FLAGS.store(0, Ordering::Release);
            }
        }
    }
}

impl InputRouter {
    pub fn new() -> Self {
        Self {
            drawer_open: false,
            drawer_rect: None,
            picker_active: false,
            egui_wants_keyboard: false,
            hit_rects: Vec::new(),
            pointer_in_overlay: false,
            pointer_pos: Pos2::ZERO,
            egui_events: VecDeque::new(),
            pending_hotkeys: VecDeque::new(),
            pixels_per_point: 1.0,
        }
    }

    fn activity_mask(&self) -> u8 {
        let mut mask = 0u8;
        if self.drawer_open {
            mask |= ROUTER_FLAG_DRAWER_OPEN;
        }
        if self.picker_active {
            mask |= ROUTER_FLAG_PICKER_ACTIVE;
        }
        if self.egui_wants_keyboard {
            mask |= ROUTER_FLAG_EGUI_WANTS_KEYBOARD;
        }
        if !self.hit_rects.is_empty() {
            mask |= ROUTER_FLAG_HAS_HIT_RECTS;
        }
        if self.pointer_in_overlay {
            mask |= ROUTER_FLAG_POINTER_IN_OVERLAY;
        }
        mask
    }

    #[inline]
    fn sync_global_flags(&self) {
        if let Some(global) = GLOBAL_INPUT_ROUTER.get() {
            if std::ptr::eq(self as *const Self, global.data_ptr().cast_const()) {
                GLOBAL_INPUT_ROUTER_FLAGS.store(self.activity_mask(), Ordering::Release);
            }
        }
    }

    pub fn reset(&mut self) {
        self.drawer_open = false;
        self.drawer_rect = None;
        self.picker_active = false;
        self.egui_wants_keyboard = false;
        self.hit_rects.clear();
        self.pointer_in_overlay = false;
        self.pointer_pos = Pos2::ZERO;
        self.egui_events.clear();
        self.pending_hotkeys.clear();
        self.pixels_per_point = 1.0;
        self.sync_global_flags();
    }

    pub fn drawer_open(&self) -> bool {
        self.drawer_open
    }

    pub fn set_drawer_open(&mut self, open: bool) {
        if self.drawer_open != open {
            self.drawer_open = open;
            self.sync_global_flags();
        }
    }

    pub fn picker_active(&self) -> bool {
        self.picker_active
    }

    pub fn set_picker_active(&mut self, active: bool) {
        if self.picker_active != active {
            self.picker_active = active;
            self.sync_global_flags();
        }
    }

    pub fn egui_wants_keyboard(&self) -> bool {
        self.egui_wants_keyboard
    }

    pub fn set_egui_wants_keyboard(&mut self, wants: bool) {
        if self.egui_wants_keyboard != wants {
            self.egui_wants_keyboard = wants;
            self.sync_global_flags();
        }
    }

    pub fn hit_rects(&self) -> &[OverlayHitRect] {
        &self.hit_rects
    }

    pub fn pointer_in_overlay(&self) -> bool {
        self.pointer_in_overlay
    }

    pub fn set_pointer_in_overlay(&mut self, in_overlay: bool) {
        if self.pointer_in_overlay != in_overlay {
            self.pointer_in_overlay = in_overlay;
            self.sync_global_flags();
        }
    }

    pub fn set_pixels_per_point(&mut self, ppp: f32) {
        self.pixels_per_point = ppp.max(0.5);
    }

    pub fn set_hit_rects(&mut self, rects: Vec<OverlayHitRect>) {
        let was_empty = self.hit_rects.is_empty();
        self.hit_rects = rects;
        if was_empty != self.hit_rects.is_empty() {
            self.sync_global_flags();
        }
    }

    pub fn drain_egui_events(&mut self) -> Vec<Event> {
        self.egui_events.drain(..).collect()
    }

    pub fn drain_hotkeys(&mut self) -> Vec<HotkeyAction> {
        self.pending_hotkeys.drain(..).collect()
    }

    pub fn hit_test_overlay(&self, x: f32, y: f32) -> bool {
        if self.picker_active {
            return true;
        }
        if self.drawer_open {
            if let Some(rect) = self.drawer_rect {
                if point_in_rect(x, y, rect) {
                    return true;
                }
            }
        }
        self.hit_rects
            .iter()
            .any(|hr| !hr.occluded && point_in_rect(x, y, hr.rect))
    }

    pub fn route_key_down(
        &mut self,
        vk: u32,
        ctrl: bool,
        shift: bool,
        alt: bool,
    ) -> WindowInputDecision {
        if ctrl && shift && !alt {
            if vk == b'S' as u32 {
                self.drawer_open = !self.drawer_open;
                if self.drawer_open {
                    self.picker_active = false;
                } else {
                    self.egui_wants_keyboard = false;
                }
                self.sync_global_flags();
                self.pending_hotkeys.push_back(HotkeyAction::ToggleDrawer);
                return WindowInputDecision::ConsumeByOverlay {
                    synthesize_phoenix_leave: false,
                };
            }
            if vk == b'I' as u32 {
                self.picker_active = !self.picker_active;
                if self.picker_active {
                    self.drawer_open = false;
                    self.egui_wants_keyboard = false;
                }
                self.sync_global_flags();
                self.pending_hotkeys.push_back(HotkeyAction::TogglePicker);
                return WindowInputDecision::ConsumeByOverlay {
                    synthesize_phoenix_leave: false,
                };
            }
        }
        if vk == VK_ESCAPE.0 as u32 && (self.picker_active || self.drawer_open) {
            self.picker_active = false;
            self.drawer_open = false;
            self.egui_wants_keyboard = false;
            self.sync_global_flags();
            self.pending_hotkeys.push_back(HotkeyAction::EscapeClose);
            return WindowInputDecision::ConsumeByOverlay {
                synthesize_phoenix_leave: false,
            };
        }
        if self.drawer_open && self.egui_wants_keyboard {
            if ctrl && !shift && !alt {
                if vk == b'C' as u32 {
                    self.egui_events.push_back(Event::Copy);
                    return WindowInputDecision::ConsumeByOverlay {
                        synthesize_phoenix_leave: false,
                    };
                }
                if vk == b'X' as u32 {
                    self.egui_events.push_back(Event::Cut);
                    return WindowInputDecision::ConsumeByOverlay {
                        synthesize_phoenix_leave: false,
                    };
                }
                if vk == b'V' as u32 {
                    if let Some(clip) = read_text_from_windows_clipboard() {
                        if !clip.is_empty() {
                            self.egui_events.push_back(Event::Paste(clip));
                        }
                    }
                    return WindowInputDecision::ConsumeByOverlay {
                        synthesize_phoenix_leave: false,
                    };
                }
            }
            if let Some(key) = vk_to_egui_key(vk) {
                self.egui_events.push_back(Event::Key {
                    key,
                    physical_key: Some(key),
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers {
                        alt,
                        ctrl,
                        shift,
                        mac_cmd: false,
                        command: ctrl,
                    },
                });
            }
            return WindowInputDecision::ConsumeByOverlay {
                synthesize_phoenix_leave: false,
            };
        }
        WindowInputDecision::PassToPhoenix
    }

    pub fn route_key_up(
        &mut self,
        vk: u32,
        ctrl: bool,
        shift: bool,
        alt: bool,
    ) -> WindowInputDecision {
        if self.drawer_open && self.egui_wants_keyboard {
            if let Some(key) = vk_to_egui_key(vk) {
                self.egui_events.push_back(Event::Key {
                    key,
                    physical_key: Some(key),
                    pressed: false,
                    repeat: false,
                    modifiers: Modifiers {
                        alt,
                        ctrl,
                        shift,
                        mac_cmd: false,
                        command: ctrl,
                    },
                });
            }
            return WindowInputDecision::ConsumeByOverlay {
                synthesize_phoenix_leave: false,
            };
        }
        WindowInputDecision::PassToPhoenix
    }

    pub fn route_char(&mut self, codepoint: u32) -> WindowInputDecision {
        if !(self.drawer_open && self.egui_wants_keyboard) {
            return WindowInputDecision::PassToPhoenix;
        }
        if let Some(ch) = char::from_u32(codepoint) {
            if !ch.is_control() {
                self.egui_events.push_back(Event::Text(ch.to_string()));
            }
        }
        WindowInputDecision::ConsumeByOverlay {
            synthesize_phoenix_leave: false,
        }
    }

    pub fn route_pointer_move(&mut self, x: f32, y: f32) -> WindowInputDecision {
        let ppp = self.pixels_per_point.max(0.5);
        let logical = Pos2::new(x / ppp, y / ppp);
        self.pointer_pos = logical;

        if self.hit_test_overlay(logical.x, logical.y) {
            let synth = !self.pointer_in_overlay;
            self.set_pointer_in_overlay(true);
            self.egui_events.push_back(Event::PointerMoved(logical));
            return WindowInputDecision::ConsumeByOverlay {
                synthesize_phoenix_leave: synth,
            };
        }

        if self.pointer_in_overlay {
            self.set_pointer_in_overlay(false);
            self.egui_events.push_back(Event::PointerGone);
        }
        WindowInputDecision::PassToPhoenix
    }

    pub fn route_pointer_button(
        &mut self,
        x: f32,
        y: f32,
        button: PointerButton,
        pressed: bool,
        modifiers: Modifiers,
    ) -> WindowInputDecision {
        let ppp = self.pixels_per_point.max(0.5);
        let logical = Pos2::new(x / ppp, y / ppp);
        self.pointer_pos = logical;

        if self.hit_test_overlay(logical.x, logical.y) {
            let synth = !self.pointer_in_overlay;
            self.set_pointer_in_overlay(true);
            self.egui_events.push_back(Event::PointerButton {
                pos: logical,
                button,
                pressed,
                modifiers,
            });
            return WindowInputDecision::ConsumeByOverlay {
                synthesize_phoenix_leave: synth,
            };
        }

        if pressed && self.egui_wants_keyboard {
            self.set_egui_wants_keyboard(false);
            self.egui_events.push_back(Event::PointerGone);
        }
        WindowInputDecision::PassToPhoenix
    }

    pub fn route_mouse_wheel(
        &mut self,
        x: f32,
        y: f32,
        wheel_delta: i16,
        modifiers: Modifiers,
    ) -> WindowInputDecision {
        let ppp = self.pixels_per_point.max(0.5);
        let logical = Pos2::new(x / ppp, y / ppp);

        if self.hit_test_overlay(logical.x, logical.y) {
            let lines = (wheel_delta as f32) / 120.0;
            self.egui_events.push_back(Event::MouseWheel {
                unit: egui::MouseWheelUnit::Line,
                delta: Vec2::new(0.0, lines * 3.0),
                modifiers,
            });
            return WindowInputDecision::ConsumeByOverlay {
                synthesize_phoenix_leave: false,
            };
        }

        WindowInputDecision::PassToPhoenix
    }

    pub fn route_mouse_leave(&mut self) {
        if self.pointer_in_overlay {
            self.set_pointer_in_overlay(false);
            self.egui_events.push_back(Event::PointerGone);
        }
    }
}

fn point_in_rect(x: f32, y: f32, rect: ClipRectF) -> bool {
    x >= rect.left && x <= rect.right && y >= rect.top && y <= rect.bottom
}

fn vk_to_egui_key(vk: u32) -> Option<Key> {
    if (b'A' as u32..=b'Z' as u32).contains(&vk) {
        let offset = (vk - b'A' as u32) as usize;
        const LETTERS: [Key; 26] = [
            Key::A, Key::B, Key::C, Key::D, Key::E, Key::F, Key::G, Key::H, Key::I, Key::J,
            Key::K, Key::L, Key::M, Key::N, Key::O, Key::P, Key::Q, Key::R, Key::S, Key::T,
            Key::U, Key::V, Key::W, Key::X, Key::Y, Key::Z,
        ];
        return Some(LETTERS[offset]);
    }
    if (b'0' as u32..=b'9' as u32).contains(&vk) {
        let offset = (vk - b'0' as u32) as usize;
        const DIGITS: [Key; 10] = [
            Key::Num0, Key::Num1, Key::Num2, Key::Num3, Key::Num4,
            Key::Num5, Key::Num6, Key::Num7, Key::Num8, Key::Num9,
        ];
        return Some(DIGITS[offset]);
    }
    match vk as u16 {
        x if x == VK_BACK.0 => Some(Key::Backspace),
        x if x == VK_TAB.0 => Some(Key::Tab),
        x if x == VK_RETURN.0 => Some(Key::Enter),
        x if x == VK_ESCAPE.0 => Some(Key::Escape),
        x if x == VK_SPACE.0 => Some(Key::Space),
        x if x == VK_PRIOR.0 => Some(Key::PageUp),
        x if x == VK_NEXT.0 => Some(Key::PageDown),
        x if x == VK_END.0 => Some(Key::End),
        x if x == VK_HOME.0 => Some(Key::Home),
        x if x == VK_LEFT.0 => Some(Key::ArrowLeft),
        x if x == VK_UP.0 => Some(Key::ArrowUp),
        x if x == VK_RIGHT.0 => Some(Key::ArrowRight),
        x if x == VK_DOWN.0 => Some(Key::ArrowDown),
        x if x == VK_DELETE.0 => Some(Key::Delete),
        _ => None,
    }
}

pub fn register_global_input_router(router: Arc<Mutex<InputRouter>>) {
    let mask = router.lock().activity_mask();
    if GLOBAL_INPUT_ROUTER.set(router).is_ok() {
        GLOBAL_INPUT_ROUTER_FLAGS.store(mask, Ordering::Release);
    }
}

pub fn global_input_router() -> Option<Arc<Mutex<InputRouter>>> {
    GLOBAL_INPUT_ROUTER.get().cloned()
}

#[inline]
fn global_input_router_ref() -> Option<&'static Arc<Mutex<InputRouter>>> {
    GLOBAL_INPUT_ROUTER.get()
}

#[inline]
fn global_input_router_flags() -> u8 {
    GLOBAL_INPUT_ROUTER_FLAGS.load(Ordering::Acquire)
}

#[inline]
fn is_router_handled_message(msg: u32) -> bool {
    matches!(
        msg,
        WM_KEYDOWN
            | WM_SYSKEYDOWN
            | WM_KEYUP
            | WM_CHAR
            | WM_MOUSEMOVE
            | WM_LBUTTONDOWN
            | WM_LBUTTONDBLCLK
            | WM_LBUTTONUP
            | WM_RBUTTONDOWN
            | WM_RBUTTONUP
            | WM_MBUTTONDOWN
            | WM_MBUTTONUP
            | WM_MOUSEWHEEL
            | WM_MOUSELEAVE
    )
}

pub fn register_overlay_render_callback(cb: impl Fn(HWND) -> bool + Send + Sync + 'static) {
    *OVERLAY_RENDER_CALLBACK.lock() = Some(Arc::new(cb));
}

pub fn request_overlay_redraw(hwnd: HWND) {
    if !hwnd.0.is_null() && !OVERLAY_REDRAW_POSTED.swap(true, Ordering::AcqRel) {
        if unsafe { PostMessageW(hwnd, WM_SUNRISE_RENDER_OVERLAY, WPARAM(0), LPARAM(0)) }.is_err() {
            OVERLAY_REDRAW_POSTED.store(false, Ordering::Release);
        }
    }
}

pub fn post_ui_thread_task(hwnd: HWND, task: impl FnOnce(HWND) + Send + 'static) -> bool {
    if hwnd.0.is_null() {
        return false;
    }
    let queue = UI_THREAD_TASKS.get_or_init(|| Mutex::new(VecDeque::new()));
    queue.lock().push_back(Box::new(task));
    unsafe { PostMessageW(hwnd, WM_SUNRISE_UI_TASK, WPARAM(0), LPARAM(0)) }.is_ok()
}

/// Closes what Discord has open. Sunrise leaves the key alone, as its own dialog could be open.
pub fn press_escape_in_discord() -> bool {
    subclassed_hwnd().is_some_and(|main| {
        [(WM_KEYDOWN, 1), (WM_KEYUP, 0xC000_0001)].into_iter().all(|(msg, state)| {
            let escape = WPARAM(usize::from(VK_ESCAPE.0));
            unsafe { PostMessageW(main, msg, escape, LPARAM(state | FOR_DISCORD_ONLY)) }.is_ok()
        })
    })
}

fn is_for_discord_only(msg: u32, lparam: LPARAM) -> bool {
    matches!(msg, WM_KEYDOWN | WM_KEYUP) && lparam.0 & FOR_DISCORD_ONLY != 0
}

pub fn post_ui_thread_task_after(
    hwnd: HWND,
    delay: Duration,
    task: impl FnOnce(HWND) + Send + 'static,
) -> bool {
    if delay.is_zero() {
        return post_ui_thread_task(hwnd, task);
    }
    DELAYED_TASKS.lock().push(DelayedTask {
        due: Instant::now() + delay,
        run: Box::new(task),
    });
    post_ui_thread_task(hwnd, start_task_timer)
}

fn start_task_timer(hwnd: HWND) {
    let next = DELAYED_TASKS.lock().iter().map(|task| task.due).min();
    unsafe {
        let _ = match next {
            Some(due) => {
                let wait = due.saturating_duration_since(Instant::now()).as_millis() as u32 + 1;
                SetTimer(hwnd, SUNRISE_TASK_TIMER_ID, wait, None) != 0
            }
            None => KillTimer(hwnd, SUNRISE_TASK_TIMER_ID).is_ok(),
        };
    }
}

fn run_due_tasks(hwnd: HWND) {
    let now = Instant::now();
    let due: Vec<DelayedTask> = DELAYED_TASKS
        .lock()
        .extract_if(.., |task| task.due <= now)
        .collect();
    for task in due {
        (task.run)(hwnd);
    }
    start_task_timer(hwnd);
}

pub fn last_real_mouse_lparam() -> LPARAM {
    LPARAM(LAST_REAL_MOUSE_LPARAM.load(Ordering::Acquire))
}

pub fn is_on_ui_thread() -> bool {
    let ui_tid = SUBCLASSED_UI_TID.load(Ordering::Acquire);
    ui_tid != 0 && unsafe { GetCurrentThreadId() } == ui_tid
}

#[cfg(test)]
pub(crate) fn set_ui_thread_for_tests(on_current_thread: bool) {
    let tid = if on_current_thread {
        unsafe { GetCurrentThreadId() }
    } else {
        0
    };
    SUBCLASSED_UI_TID.store(tid, Ordering::Release);
}

pub fn is_chatbar_anim_timer_running() -> bool {
    CHATBAR_ANIM_TIMER_RUNNING.load(Ordering::Acquire)
}

fn ensure_mouse_leave_tracking(hwnd: HWND) {
    if hwnd.0.is_null() || MOUSE_LEAVE_TRACKED.swap(true, Ordering::AcqRel) {
        return;
    }
    let mut tme = TRACKMOUSEEVENT {
        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
        dwFlags: TME_LEAVE,
        hwndTrack: hwnd,
        dwHoverTime: 0,
    };
    if unsafe { TrackMouseEvent(&mut tme) }.is_err() {
        MOUSE_LEAVE_TRACKED.store(false, Ordering::Release);
    }
}

fn start_chatbar_anim_timer_on_ui_thread(hwnd: HWND) {
    if hwnd.0.is_null() || unsafe { IsIconic(hwnd) }.as_bool() {
        return;
    }
    if !CHATBAR_ANIM_TIMER_RUNNING.swap(true, Ordering::AcqRel) {
        let ok = unsafe {
            SetTimer(
                hwnd,
                SUNRISE_CHATBAR_ANIM_TIMER_ID,
                CHATBAR_ANIM_TIMER_INTERVAL_MS,
                None,
            )
        } != 0;
        if !ok {
            CHATBAR_ANIM_TIMER_RUNNING.store(false, Ordering::Release);
        }
    }
}

fn stop_chatbar_anim_timer(hwnd: HWND) {
    if CHATBAR_ANIM_TIMER_RUNNING.swap(false, Ordering::AcqRel) && !hwnd.0.is_null() {
        unsafe {
            let _ = KillTimer(hwnd, SUNRISE_CHATBAR_ANIM_TIMER_ID);
        }
    }
}

pub fn request_chatbar_anim_timer_start() {
    let Some(hwnd) = subclassed_hwnd() else {
        return;
    };
    if !is_on_ui_thread() {
        let _ = post_ui_thread_task(hwnd, |h| {
            if crate::chatbar::is_chatbar_animation_active()
                || crate::animations::global_motion_engine().lock().has_active_tracks()
            {
                start_chatbar_anim_timer_on_ui_thread(h);
            }
        });
    } else {
        start_chatbar_anim_timer_on_ui_thread(hwnd);
    }
}

/// `cb` runs on the UI thread while Discord's window is closing for good.
pub fn register_before_exit_callback(cb: impl Fn() + Send + Sync + 'static) {
    *BEFORE_EXIT_CB.lock() = Some(Arc::new(cb));
}

fn cached_or_query_dpi_scale(hwnd: HWND, refresh: bool) -> f32 {
    if !refresh {
        let bits = CACHED_DPI_SCALE_BITS.load(Ordering::Relaxed);
        if bits != 0 {
            return f32::from_bits(bits).max(0.5);
        }
    }
    let (_, _, scale) = crate::live_overlay::query_hwnd_metrics(hwnd);
    let clamped = scale.max(0.5);
    CACHED_DPI_SCALE_BITS.store(clamped.to_bits(), Ordering::Relaxed);
    clamped
}

pub fn handle_native_mouse_hover_at(hwnd: HWND, x: f32, y: f32, dpi_scale: f32) -> bool {
    let scale = dpi_scale.max(0.5);
    let (lx, ly) = (x / scale, y / scale);

    let (chatbar_changed, chatbar_hovered) =
        crate::chatbar::sync_chatbar_hover_from_hit_test(lx, ly);
    if chatbar_changed {
        crate::chatbar::redraw_chatbar();
    }
    crate::prepaint::check_chat_hitboxes_at(lx, ly);
    let hovered = crate::prepaint::hit_test_native_clickable(lx, ly);
    let hover_changed = crate::interaction::set_hovered_element(hovered.as_deref());
    if hover_changed {
        crate::animations::request_animation_frame_pace();
    }
    if chatbar_hovered || hovered.is_some() {
        ensure_mouse_leave_tracking(hwnd);
    }
    chatbar_changed || hover_changed
}

/// Elements can move away from under a pointer that rests, for example while scrolling.
pub(crate) fn recheck_hover_after_frame() {
    let lparam = LAST_REAL_MOUSE_LPARAM.load(Ordering::Acquire);
    let Some(hwnd) = subclassed_hwnd().filter(|_| lparam != 0) else {
        return;
    };
    let scale = cached_or_query_dpi_scale(hwnd, false);
    let (x, y) = unpack_xy(LPARAM(lparam));
    let now_over = crate::prepaint::hit_test_native_clickable(x / scale, y / scale);
    if now_over != crate::interaction::hovered_element_id() {
        let _ = post_ui_thread_task(hwnd, move |hwnd| {
            if LAST_REAL_MOUSE_LPARAM.load(Ordering::Acquire) == lparam {
                handle_native_mouse_hover_at(hwnd, x, y, scale);
            }
        });
    }
}

pub fn handle_native_mouse_leave(_hwnd: HWND) -> bool {
    MOUSE_LEAVE_TRACKED.store(false, Ordering::Release);
    LAST_REAL_MOUSE_LPARAM.store(0, Ordering::Release);
    crate::prepaint::note_pointer_left_window();
    let chatbar_changed = crate::chatbar::set_chatbar_hovered_button(None);
    if chatbar_changed {
        crate::chatbar::redraw_chatbar();
    }
    let hover_changed = crate::interaction::set_hovered_element(None);
    if hover_changed {
        crate::animations::request_animation_frame_pace();
    }
    chatbar_changed || hover_changed
}

/// Forgets a press or drag whose button-up we will not get.
fn cancel_native_press(hwnd: HWND) {
    CONSUMED_NATIVE_LBUTTON_DOWN.store(false, Ordering::Release);
    release_native_capture(hwnd);
    let dragged = crate::interaction::end_active_slider_drag();
    if crate::interaction::set_pressed_element(None) && !dragged {
        crate::animations::request_animation_frame_pace();
    }
}

/// Keeps the button-up coming to us when the pointer is released outside the window. Phoenix
/// did not see the button go down, so it does not capture the mouse itself.
fn capture_native_press(hwnd: HWND) {
    if !hwnd.0.is_null() && !NATIVE_PRESS_CAPTURED.swap(true, Ordering::AcqRel) {
        unsafe { SetCapture(hwnd) };
    }
}

fn release_native_capture(hwnd: HWND) {
    if NATIVE_PRESS_CAPTURED.swap(false, Ordering::AcqRel) && unsafe { GetCapture() } == hwnd {
        unsafe {
            let _ = ReleaseCapture();
        }
    }
}

/// Buttons run when the pointer is released over them, like Phoenix's own. Sliders and text
/// inputs react on the way down.
fn press_native_element_at(hwnd: HWND, x: f32, y: f32, dpi_scale: f32) -> bool {
    let scale = dpi_scale.max(0.5);
    let (lx, ly) = (x / scale, y / scale);
    let _ = handle_native_mouse_hover_at(hwnd, x, y, scale);
    let _ = crate::prepaint::handle_passive_native_click(lx, ly);

    let hit = crate::prepaint::hit_test_native_clickable(lx, ly);
    let keeps_focus = hit
        .as_deref()
        .is_some_and(crate::interaction::is_text_input_target);
    if !keeps_focus {
        crate::native_settings::clear_settings_focus_on_outside_click();
        crate::interaction::set_focused_input_key(None);
    }
    if let Some(open_select) = crate::interaction::open_select_overlay_id() {
        if !hit.as_deref().is_some_and(|id| id.starts_with(&open_select)) {
            crate::interaction::set_open_select_overlay(None);
        }
    }
    let is_disabled = hit.as_deref().is_some_and(crate::interaction::is_disabled);
    crate::ui_kit::select::focus_pressed(hit.as_deref().filter(|_| !is_disabled));
    let Some(id) = hit else {
        return false;
    };
    capture_native_press(hwnd);
    if is_disabled {
        return true;
    }
    if crate::interaction::acts_on_press(&id) {
        return crate::prepaint::dispatch_native_hitbox_id_at(&id, lx);
    }
    if crate::interaction::set_pressed_element(Some(&id)) {
        crate::animations::request_animation_frame_pace();
    }
    true
}

fn release_native_element_at(hwnd: HWND, x: f32, y: f32, dpi_scale: f32) -> bool {
    let scale = dpi_scale.max(0.5);
    let (lx, ly) = (x / scale, y / scale);
    release_native_capture(hwnd);
    let consumed_down = CONSUMED_NATIVE_LBUTTON_DOWN.swap(false, Ordering::AcqRel);
    let dragged = crate::interaction::end_active_slider_drag();
    let pressed = crate::interaction::pressed_element_id();
    if let Some(id) = pressed {
        crate::interaction::set_pressed_element(None);
        crate::animations::request_animation_frame_pace();
        if crate::prepaint::hit_test_native_clickable(lx, ly).as_deref() == Some(id.as_str()) {
            crate::ui_kit::select::note_click(&id);
            let _ = crate::prepaint::dispatch_native_hitbox_id_at(&id, lx);
        }
    }
    dragged || consumed_down
}

fn wheel_position(hwnd: HWND, lparam: LPARAM) -> (f32, f32) {
    let (x, y) = unpack_xy(lparam);
    let mut pt = POINT {
        x: x as i32,
        y: y as i32,
    };
    if unsafe { ScreenToClient(hwnd, &mut pt) }.as_bool() {
        (pt.x as f32, pt.y as f32)
    } else {
        (x, y)
    }
}

pub fn handle_native_pointer_message(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    dpi_scale: f32,
) -> bool {
    match msg {
        WM_MOUSEMOVE => {
            if wparam.0 == WM_SUNRISE_RESYNC_WPARAM {
                crate::native_settings::clear_phoenix_resync_posted();
                return false;
            }
            LAST_REAL_MOUSE_LPARAM.store(lparam.0, Ordering::Release);
            crate::native_settings::clear_phoenix_resync_posted();
            let (x, y) = unpack_xy(lparam);
            let button_held = wparam.0 & MK_LBUTTON_FLAG != 0;
            if crate::interaction::is_slider_dragging() {
                if button_held {
                    crate::interaction::update_active_slider_drag(x / dpi_scale.max(0.5));
                } else {
                    cancel_native_press(hwnd);
                }
            } else if !button_held && crate::interaction::pressed_element_id().is_some() {
                cancel_native_press(hwnd);
            }
            let _ = handle_native_mouse_hover_at(hwnd, x, y, dpi_scale);
            false
        }
        WM_MOUSEWHEEL => {
            if crate::ui_kit::select::scroll_rows((wparam.0 >> 16) as u16 as i16) {
                return true;
            }
            crate::smooth_scroll::note_wheel();
            let scale = dpi_scale.max(0.5);
            let (x, y) = wheel_position(hwnd, lparam);
            crate::native_settings::is_dialog_open()
                && crate::native_settings::is_outside_pane(x / scale, y / scale)
        }
        WM_MOUSELEAVE => {
            let _ = handle_native_mouse_leave(hwnd);
            false
        }
        WM_CAPTURECHANGED => {
            if NATIVE_PRESS_CAPTURED.swap(false, Ordering::AcqRel) && lparam.0 != hwnd.0 as isize {
                cancel_native_press(hwnd);
            }
            false
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            LAST_REAL_MOUSE_LPARAM.store(lparam.0, Ordering::Release);
            let (x, y) = unpack_xy(lparam);
            crate::prepaint::note_click();
            crate::title_bar_buttons::note_mouse_button(true);
            let hit = press_native_element_at(hwnd, x, y, dpi_scale);
            if hit {
                CONSUMED_NATIVE_LBUTTON_DOWN.store(true, Ordering::Release);
            }
            hit
        }
        WM_LBUTTONUP => {
            crate::title_bar_buttons::note_mouse_button(false);
            let (x, y) = unpack_xy(lparam);
            release_native_element_at(hwnd, x, y, dpi_scale)
        }
        _ => false,
    }
}

fn drain_ui_thread_tasks(hwnd: HWND) {
    let Some(queue) = UI_THREAD_TASKS.get() else {
        return;
    };
    let tasks: Vec<Box<dyn FnOnce(HWND) + Send + 'static>> = queue.lock().drain(..).collect();
    for task in tasks {
        task(hwnd);
    }
}

pub fn subclassed_hwnd() -> Option<HWND> {
    let raw = SUBCLASSED_HWND.load(Ordering::Acquire);
    if raw == 0 {
        None
    } else {
        Some(HWND(raw as *mut c_void))
    }
}

fn stop_overlay_timer(hwnd: HWND) {
    OVERLAY_TIMER_INTERVAL_MS.store(0, Ordering::Release);
    if OVERLAY_TIMER_RUNNING.swap(false, Ordering::AcqRel) && !hwnd.0.is_null() {
        unsafe {
            let _ = KillTimer(hwnd, SUNRISE_OVERLAY_TIMER_ID);
        }
    }
}

fn trigger_overlay_render_sync(hwnd: HWND) {
    if !hwnd.0.is_null() && unsafe { IsIconic(hwnd) }.as_bool() {
        stop_overlay_timer(hwnd);
        return;
    }
    let Some(_render_guard) = sunrise_abi::ThreadLocalFlagGuard::try_enter(&IN_OVERLAY_RENDER)
    else {
        return;
    };
    let callback = OVERLAY_RENDER_CALLBACK.lock().clone();
    let keep_active = callback.is_some_and(|render| render(hwnd));
    let next_ms = crate::live_overlay::desired_timer_interval_ms();
    if keep_active && next_ms > 0 {
        let prev_ms = OVERLAY_TIMER_INTERVAL_MS.swap(next_ms, Ordering::AcqRel);
        let was_running = OVERLAY_TIMER_RUNNING.swap(true, Ordering::AcqRel);
        if !was_running || prev_ms != next_ms {
            unsafe {
                let _ = SetTimer(hwnd, SUNRISE_OVERLAY_TIMER_ID, next_ms, None);
            }
        }
    } else {
        stop_overlay_timer(hwnd);
    }
}

pub fn peek_message_w_hook_target() -> *const c_void {
    sunrise_peek_message_w as *const c_void
}

pub fn install_peek_message_orig_ptr(orig: *mut c_void) {
    if !orig.is_null() {
        ORIG_PEEK_MESSAGE_W.store(orig, Ordering::Release);
    }
}

fn route_key_to_select(msg: &MSG) -> bool {
    use crate::ui_kit::select;
    if !select::takes_keyboard() {
        return false;
    }
    let code = msg.wParam.0 as u32;
    match msg.message {
        WM_KEYDOWN if select::handle_key_down(code) => true,
        WM_KEYDOWN => {
            // Letters, digits, the number pad and punctuation arrive again as WM_CHAR.
            let is_typing = matches!(code, 0x30..=0x5A | 0x60..=0x6F | 0xBA..=0xE2);
            if is_typing {
                let _ = unsafe { TranslateMessage(msg) };
            }
            is_typing
        }
        WM_CHAR => {
            select::handle_char(code);
            true
        }
        _ => false,
    }
}

fn scrolls_behind_dialog(msg: &MSG) -> bool {
    let key = msg.wParam.0 as u16;
    msg.message == WM_KEYDOWN
        && (key == VK_HOME.0 || key == VK_END.0)
        && crate::native_settings::is_dialog_open()
}

pub fn intercept_queued_message(msg: &mut MSG) -> bool {
    if !matches!(
        msg.message,
        WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_CHAR
    ) {
        return false;
    }
    let (ctrl, shift, alt, _) = current_win32_modifiers();
    intercept_queued_message_with_mods(msg, ctrl, shift, alt)
}

pub fn intercept_queued_message_with_mods(
    msg: &mut MSG,
    ctrl: bool,
    shift: bool,
    alt: bool,
) -> bool {
    if msg.message == WM_NULL || is_for_discord_only(msg.message, msg.lParam) {
        return false;
    }
    if !matches!(
        msg.message,
        WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_CHAR
    ) {
        return false;
    }
    let Some(router_arc) = global_input_router_ref() else {
        return false;
    };

    let mut consumed = false;
    let mut needs_translate = false;
    let flags = global_input_router_flags();
    match msg.message {
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let is_repeat = (msg.lParam.0 & (1isize << 30)) != 0;
            let vk = msg.wParam.0 as u32;
            let is_hotkey = ctrl && shift && !alt && (vk == b'S' as u32 || vk == b'I' as u32);
            if is_hotkey && is_repeat {
                consumed = true;
            } else {
                let may_escape = vk == VK_ESCAPE.0 as u32
                    && (flags & (ROUTER_FLAG_PICKER_ACTIVE | ROUTER_FLAG_DRAWER_OPEN)) != 0;
                let may_route_to_egui =
                    (flags & ROUTER_FLAGS_EGUI_KEYBOARD) == ROUTER_FLAGS_EGUI_KEYBOARD;
                if is_hotkey || may_escape || may_route_to_egui {
                    let mut router = router_arc.lock();
                    let was_typing_target = (router.drawer_open && router.egui_wants_keyboard)
                        && !is_hotkey
                        && vk != VK_ESCAPE.0 as u32
                        && !ctrl
                        && !alt;
                    let d = router.route_key_down(vk, ctrl, shift, alt);
                    if !matches!(d, WindowInputDecision::PassToPhoenix) {
                        consumed = true;
                        needs_translate = was_typing_target;
                    }
                }
            }
        }
        WM_KEYUP => {
            if (flags & ROUTER_FLAGS_EGUI_KEYBOARD) == ROUTER_FLAGS_EGUI_KEYBOARD {
                let mut router = router_arc.lock();
                if router.drawer_open && router.egui_wants_keyboard {
                    let d = router.route_key_up(msg.wParam.0 as u32, ctrl, shift, alt);
                    consumed = !matches!(d, WindowInputDecision::PassToPhoenix);
                }
            }
        }
        WM_CHAR => {
            if (flags & ROUTER_FLAGS_EGUI_KEYBOARD) == ROUTER_FLAGS_EGUI_KEYBOARD {
                let mut router = router_arc.lock();
                if router.drawer_open && router.egui_wants_keyboard {
                    let d = router.route_char(msg.wParam.0 as u32);
                    consumed = !matches!(d, WindowInputDecision::PassToPhoenix);
                }
            }
        }
        _ => {}
    }

    if !consumed && matches!(msg.message, WM_KEYDOWN | WM_SYSKEYDOWN) {
        let pressed = Shortcut {
            ctrl,
            shift,
            alt,
            key: msg.wParam.0 as u32,
        };
        let is_repeat = (msg.lParam.0 & (1isize << 30)) != 0;
        if crate::keybinds::press(pressed, is_repeat) {
            match msg.message {
                // Windows opens the window's menu when Alt is released and no other key came.
                WM_SYSKEYDOWN => msg.wParam = WPARAM(UNASSIGNED_KEY),
                _ => msg.message = WM_NULL,
            }
            return true;
        }
    }

    if consumed {
        if needs_translate {
            let _ = unsafe { TranslateMessage(msg) };
        }
        let target_hwnd = subclassed_hwnd().unwrap_or(msg.hwnd);
        msg.message = WM_NULL;
        request_overlay_redraw(target_hwnd);
    } else if subclassed_hwnd().is_some_and(|main| main != msg.hwnd) {
        // Another window of Discord has the keyboard, such as a call that was popped out.
    } else if crate::native_settings::is_settings_text_input_focused()
        || crate::interaction::is_text_input_focused()
    {
        let handled = match msg.message {
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                let vk = msg.wParam.0 as u32;
                if crate::interaction::is_text_input_focused()
                    && !alt
                    && crate::interaction::handle_focused_input_key_down(vk, ctrl)
                {
                    true
                } else if !ctrl && !alt {
                    if crate::native_settings::handle_settings_text_key_down(vk) {
                        true
                    } else {
                        let _ = unsafe { TranslateMessage(msg) };
                        true
                    }
                } else {
                    false
                }
            }
            WM_CHAR => {
                crate::interaction::handle_focused_input_char(msg.wParam.0 as u32)
                    || crate::native_settings::handle_settings_text_char(msg.wParam.0 as u32)
            }
            WM_KEYUP => true,
            _ => false,
        };
        if handled {
            msg.message = WM_NULL;
            return true;
        }
    } else if !ctrl && !alt && (route_key_to_select(msg) || scrolls_behind_dialog(msg)) {
        msg.message = WM_NULL;
        return true;
    } else if msg.wParam.0 as u32 != VK_ESCAPE.0 as u32
        && matches!(msg.message, WM_KEYDOWN | WM_CHAR)
        && crate::native_settings::is_window_dialog_open()
    {
        // It would go into the message box behind the dialog.
        msg.message = WM_NULL;
        return true;
    } else if matches!(msg.message, WM_KEYDOWN | WM_SYSKEYDOWN)
        && (msg.wParam.0 as u32) == VK_ESCAPE.0 as u32
    {
        if crate::native_settings::dismiss_active_settings_overlay_on_escape() {
            msg.message = WM_NULL;
            return true;
        }
        crate::native_settings::deactivate_sunrise_settings_page();
    }
    consumed
}

pub unsafe extern "system" fn sunrise_getmsg_hook(
    code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    sunrise_abi::ffi_guard!(
        "sunrise_getmsg_hook",
        {
            if code >= 0 && (wparam.0 as u32 & PM_REMOVE.0) != 0 && lparam.0 != 0 {
                let msg_ptr = lparam.0 as *mut MSG;
                if !msg_ptr.is_null() {
                    let msg = unsafe { &mut *msg_ptr };
                    let _ = intercept_queued_message(msg);
                }
            }
            unsafe { CallNextHookEx(None, code, wparam, lparam) }
        },
        fallback => unsafe { CallNextHookEx(None, code, wparam, lparam) }
    )
}

pub unsafe extern "system" fn sunrise_peek_message_w(
    lpmsg: *mut MSG,
    hwnd: HWND,
    msg_filter_min: u32,
    msg_filter_max: u32,
    remove_msg: PEEK_MESSAGE_REMOVE_TYPE,
) -> BOOL {
    let orig_raw = ORIG_PEEK_MESSAGE_W.load(Ordering::Acquire);
    if orig_raw.is_null() {
        return BOOL(0);
    }
    let orig: FnPeekMessageW = unsafe { std::mem::transmute(orig_raw) };
    let res = unsafe { orig(lpmsg, hwnd, msg_filter_min, msg_filter_max, remove_msg) };
    sunrise_abi::ffi_guard!(
        "sunrise_peek_message_w",
        if res.as_bool() && !lpmsg.is_null() && (remove_msg.0 & PM_REMOVE.0) != 0 {
            let msg = unsafe { &mut *lpmsg };
            let _ = intercept_queued_message(msg);
        },
        fallback => ()
    );
    res
}

fn current_module_hinstance() -> HINSTANCE {
    let mut hmod = HMODULE::default();
    let ok = unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            PCWSTR(sunrise_getmsg_hook as *const c_void as *const u16),
            &mut hmod,
        )
    }
    .is_ok();
    if ok {
        HINSTANCE(hmod.0)
    } else {
        HINSTANCE::default()
    }
}

fn install_wndproc_subclass_with(
    hwnd: HWND,
    get_wndproc: impl FnOnce(HWND) -> isize,
    set_wndproc: impl FnOnce(HWND, isize) -> isize,
) -> Result<(), GpuiError> {
    let hwnd_raw = hwnd.0 as isize;
    let our_proc = sunrise_wndproc as *const c_void as isize;

    if WNDPROC_PASSTHROUGH.load(Ordering::Acquire)
        && PASSTHROUGH_HWND.load(Ordering::Acquire) == hwnd_raw
        && ORIG_WNDPROC.load(Ordering::Acquire) != 0
    {
        WNDPROC_PASSTHROUGH.store(false, Ordering::Release);
        PASSTHROUGH_HWND.store(0, Ordering::Release);
        return Ok(());
    }

    let current_proc = get_wndproc(hwnd);
    if current_proc == our_proc && ORIG_WNDPROC.load(Ordering::Acquire) != 0 {
        WNDPROC_PASSTHROUGH.store(false, Ordering::Release);
        PASSTHROUGH_HWND.store(0, Ordering::Release);
        return Ok(());
    }

    WNDPROC_PASSTHROUGH.store(false, Ordering::Release);
    PASSTHROUGH_HWND.store(0, Ordering::Release);
    ORIG_WNDPROC.store(current_proc, Ordering::Release);

    let prev = set_wndproc(hwnd, our_proc);
    if prev == 0 {
        ORIG_WNDPROC.store(0, Ordering::Release);
        return Err(GpuiError::WindowSubclass(
            "SetWindowLongPtrW returned 0".to_owned(),
        ));
    }
    if prev != current_proc && prev != our_proc {
        ORIG_WNDPROC.store(prev, Ordering::Release);
    }
    Ok(())
}

pub fn subclass_phoenix_window(hwnd: HWND) -> Result<(), GpuiError> {
    if hwnd.0.is_null() {
        return Err(GpuiError::WindowSubclass("null hwnd".to_owned()));
    }
    if SUBCLASSED_HWND.load(Ordering::Acquire) == hwnd.0 as isize {
        return Ok(());
    }
    install_wndproc_subclass_with(
        hwnd,
        |h| unsafe { GetWindowLongPtrW(h, GWLP_WNDPROC) },
        |h, proc_ptr| unsafe { SetWindowLongPtrW(h, GWLP_WNDPROC, proc_ptr) },
    )?;
    SUBCLASSED_HWND.store(hwnd.0 as isize, Ordering::Release);
    let tid = unsafe { GetWindowThreadProcessId(hwnd, None) };
    SUBCLASSED_UI_TID.store(tid, Ordering::Release);
    crate::share_activity::window_opened();
    let _ = cached_or_query_dpi_scale(hwnd, true);

    if GETMSG_HOOK.load(Ordering::Acquire) == 0 {
        if tid != 0 {
            let installed = unsafe {
                SetWindowsHookExW(WH_GETMESSAGE, Some(sunrise_getmsg_hook), None, tid)
            }
            .or_else(|_| unsafe {
                SetWindowsHookExW(
                    WH_GETMESSAGE,
                    Some(sunrise_getmsg_hook),
                    current_module_hinstance(),
                    tid,
                )
            });
            if let Ok(hhook) = installed {
                GETMSG_HOOK.store(hhook.0 as isize, Ordering::Release);
            }
        }
    }
    crate::toast::show_waiting_notices();
    Ok(())
}

pub fn unsubclass_phoenix_window() {
    let hook_raw = GETMSG_HOOK.swap(0, Ordering::AcqRel);
    if hook_raw != 0 {
        let _ = unsafe { UnhookWindowsHookEx(HHOOK(hook_raw as *mut c_void)) };
    }
    let hwnd_raw = SUBCLASSED_HWND.swap(0, Ordering::AcqRel);
    SUBCLASSED_UI_TID.store(0, Ordering::Release);
    CACHED_DPI_SCALE_BITS.store(0, Ordering::Release);
    LAST_REAL_MOUSE_LPARAM.store(0, Ordering::Release);
    MOUSE_LEAVE_TRACKED.store(false, Ordering::Release);
    CONSUMED_NATIVE_LBUTTON_DOWN.store(false, Ordering::Release);
    if hwnd_raw != 0 {
        let hwnd = HWND(hwnd_raw as *mut c_void);
        if OVERLAY_TIMER_RUNNING.swap(false, Ordering::AcqRel) {
            let _ = unsafe { KillTimer(hwnd, SUNRISE_OVERLAY_TIMER_ID) };
        }
        stop_chatbar_anim_timer(hwnd);
        DELAYED_TASKS.lock().clear();
        let _ = unsafe { KillTimer(hwnd, SUNRISE_TASK_TIMER_ID) };
        let orig = ORIG_WNDPROC.load(Ordering::Acquire);
        if orig != 0 {
            let our_proc = sunrise_wndproc as *const c_void as isize;
            let current_proc = unsafe { GetWindowLongPtrW(hwnd, GWLP_WNDPROC) };
            if current_proc == our_proc {
                WNDPROC_PASSTHROUGH.store(true, Ordering::Release);
                let prev = unsafe { SetWindowLongPtrW(hwnd, GWLP_WNDPROC, orig) };
                if prev == our_proc {
                    ORIG_WNDPROC.store(0, Ordering::Release);
                    WNDPROC_PASSTHROUGH.store(false, Ordering::Release);
                    PASSTHROUGH_HWND.store(0, Ordering::Release);
                } else if prev != 0 {
                    // Another subclass raced ahead of us; restore it and stay in pass-through mode.
                    unsafe {
                        SetWindowLongPtrW(hwnd, GWLP_WNDPROC, prev);
                    }
                    PASSTHROUGH_HWND.store(hwnd_raw, Ordering::Release);
                } else {
                    PASSTHROUGH_HWND.store(hwnd_raw, Ordering::Release);
                }
            } else if current_proc != 0 {
                // Another subclass sits ahead of sunrise_wndproc; keep GWLP_WNDPROC and ORIG_WNDPROC intact.
                PASSTHROUGH_HWND.store(hwnd_raw, Ordering::Release);
                WNDPROC_PASSTHROUGH.store(true, Ordering::Release);
            } else {
                ORIG_WNDPROC.store(0, Ordering::Release);
                WNDPROC_PASSTHROUGH.store(false, Ordering::Release);
                PASSTHROUGH_HWND.store(0, Ordering::Release);
            }
        }
    } else if !WNDPROC_PASSTHROUGH.load(Ordering::Acquire) {
        ORIG_WNDPROC.store(0, Ordering::Release);
    }
}

fn current_win32_modifiers() -> (bool, bool, bool, Modifiers) {
    let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) < 0 || GetAsyncKeyState(VK_CONTROL.0 as i32) < 0 };
    let shift = unsafe { GetKeyState(VK_SHIFT.0 as i32) < 0 || GetAsyncKeyState(VK_SHIFT.0 as i32) < 0 };
    let alt = unsafe { GetKeyState(VK_MENU.0 as i32) < 0 || GetAsyncKeyState(VK_MENU.0 as i32) < 0 };
    let mods = Modifiers {
        alt,
        ctrl,
        shift,
        mac_cmd: false,
        command: ctrl,
    };
    (ctrl, shift, alt, mods)
}

fn unpack_xy(lparam: LPARAM) -> (f32, f32) {
    let raw = lparam.0 as u32;
    let x = (raw & 0xFFFF) as i16 as f32;
    let y = ((raw >> 16) & 0xFFFF) as i16 as f32;
    (x, y)
}

pub unsafe extern "system" fn sunrise_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    sunrise_abi::ffi_guard!(
        "sunrise_wndproc",
        {
            let orig_raw = ORIG_WNDPROC.load(Ordering::Acquire);
            let orig: WNDPROC = if orig_raw != 0 {
                Some(unsafe { std::mem::transmute(orig_raw as usize) })
            } else {
                None
            };

    if WNDPROC_PASSTHROUGH.load(Ordering::Acquire) || is_for_discord_only(msg, lparam) {
        return unsafe { CallWindowProcW(orig, hwnd, msg, wparam, lparam) };
    }

    if msg == WM_DESTROY || (msg == WM_ENDSESSION && wparam.0 != 0) {
        let callback = BEFORE_EXIT_CB.lock().clone();
        if let Some(callback) = callback {
            callback();
        }
    }

    if msg == WM_SUNRISE_RENDER_OVERLAY {
        OVERLAY_REDRAW_POSTED.store(false, Ordering::Release);
        trigger_overlay_render_sync(hwnd);
        return LRESULT(0);
    }

    if msg == WM_SUNRISE_UI_TASK {
        drain_ui_thread_tasks(hwnd);
        return LRESULT(0);
    }

    if msg == WM_TIMER && wparam.0 == SUNRISE_OVERLAY_TIMER_ID {
        trigger_overlay_render_sync(hwnd);
        return LRESULT(0);
    }

    if msg == WM_TIMER && wparam.0 == SUNRISE_TASK_TIMER_ID {
        run_due_tasks(hwnd);
        return LRESULT(0);
    }

    if msg == WM_TIMER && wparam.0 == SUNRISE_CHATBAR_ANIM_TIMER_ID {
        if !hwnd.0.is_null() && unsafe { IsIconic(hwnd) }.as_bool() {
            stop_chatbar_anim_timer(hwnd);
            return LRESULT(0);
        }
        let chatbar_active = crate::chatbar::tick_chatbar_animations_now();
        let motion_active = crate::animations::global_motion_engine().lock().step_now();
        if !crate::redraw::redraw_sunrise_views() {
            crate::native_settings::invalidate_phoenix_window();
        }
        if !chatbar_active && !motion_active {
            stop_chatbar_anim_timer(hwnd);
        }
        return LRESULT(0);
    }

    if msg == WM_MOUSEMOVE && wparam.0 == WM_SUNRISE_RESYNC_WPARAM {
        crate::native_settings::clear_phoenix_resync_posted();
        return unsafe { CallWindowProcW(orig, hwnd, WM_MOUSEMOVE, WPARAM(0), lparam) };
    }

    if msg == WM_MOUSEMOVE {
        // Windows also sends this when something under a resting mouse changes.
        if LAST_REAL_MOUSE_LPARAM.swap(lparam.0, Ordering::AcqRel) != lparam.0 {
            crate::ui_kit::select::forget_highlight();
        }
        crate::native_settings::clear_phoenix_resync_posted();
    }

    if msg == WM_SIZE || msg == WM_DPICHANGED {
        let _ = cached_or_query_dpi_scale(hwnd, true);
    }

    if msg == WM_SIZE && crate::live_overlay::is_live_overlay_active_fast() {
        let res = unsafe { CallWindowProcW(orig, hwnd, msg, wparam, lparam) };
        request_overlay_redraw(hwnd);
        return res;
    }

    if msg == WM_KILLFOCUS || msg == WM_CANCELMODE {
        cancel_native_press(hwnd);
        let _ = handle_native_mouse_leave(hwnd);
        if (global_input_router_flags() & ROUTER_FLAG_PICKER_ACTIVE) != 0 {
            if let Some(router_arc) = global_input_router_ref() {
                let mut cancel_picker = false;
                {
                    let mut router = router_arc.lock();
                    if router.picker_active {
                        router.set_picker_active(false);
                        router.pending_hotkeys.push_back(HotkeyAction::EscapeClose);
                        cancel_picker = true;
                    }
                }
                if cancel_picker {
                    request_overlay_redraw(hwnd);
                }
            }
        }
    }

    if is_router_handled_message(msg) {
        if let Some(router_arc) = global_input_router_ref() {
            let mut should_render_now = false;
            let flags = global_input_router_flags();
            let decision = match msg {
                WM_KEYDOWN | WM_SYSKEYDOWN => {
                    let vk = wparam.0 as u32;
                    let may_be_hotkey = vk == b'S' as u32 || vk == b'I' as u32;
                    let may_escape = vk == VK_ESCAPE.0 as u32
                        && (flags & (ROUTER_FLAG_PICKER_ACTIVE | ROUTER_FLAG_DRAWER_OPEN)) != 0;
                    let may_route_to_egui =
                        (flags & ROUTER_FLAGS_EGUI_KEYBOARD) == ROUTER_FLAGS_EGUI_KEYBOARD;
                    if !may_be_hotkey && !may_escape && !may_route_to_egui {
                        WindowInputDecision::PassToPhoenix
                    } else {
                        let is_repeat = (lparam.0 & (1isize << 30)) != 0;
                        let (ctrl, shift, alt, _) = current_win32_modifiers();
                        let is_hotkey = may_be_hotkey && ctrl && shift && !alt;
                        if is_hotkey && is_repeat {
                            WindowInputDecision::ConsumeByOverlay {
                                synthesize_phoenix_leave: false,
                            }
                        } else if is_hotkey || may_escape || may_route_to_egui {
                            let mut router = router_arc.lock();
                            let d = router.route_key_down(vk, ctrl, shift, alt);
                            if !matches!(d, WindowInputDecision::PassToPhoenix) {
                                should_render_now = true;
                            }
                            d
                        } else {
                            WindowInputDecision::PassToPhoenix
                        }
                    }
                }
                WM_KEYUP => {
                    if (flags & ROUTER_FLAGS_EGUI_KEYBOARD) == ROUTER_FLAGS_EGUI_KEYBOARD {
                        let (ctrl, shift, alt, _) = current_win32_modifiers();
                        let mut router = router_arc.lock();
                        if router.drawer_open && router.egui_wants_keyboard {
                            let d = router.route_key_up(wparam.0 as u32, ctrl, shift, alt);
                            if !matches!(d, WindowInputDecision::PassToPhoenix) {
                                should_render_now = true;
                            }
                            d
                        } else {
                            WindowInputDecision::PassToPhoenix
                        }
                    } else {
                        WindowInputDecision::PassToPhoenix
                    }
                }
                WM_CHAR => {
                    if (flags & ROUTER_FLAGS_EGUI_KEYBOARD) == ROUTER_FLAGS_EGUI_KEYBOARD {
                        let mut router = router_arc.lock();
                        if router.drawer_open && router.egui_wants_keyboard {
                            let d = router.route_char(wparam.0 as u32);
                            if !matches!(d, WindowInputDecision::PassToPhoenix) {
                                should_render_now = true;
                            }
                            d
                        } else {
                            WindowInputDecision::PassToPhoenix
                        }
                    } else {
                        WindowInputDecision::PassToPhoenix
                    }
                }
                WM_MOUSEMOVE => {
                    if (flags & ROUTER_FLAGS_POINTER_MOVE) != 0 {
                        let mut router = router_arc.lock();
                        if router.drawer_open
                            || router.picker_active
                            || !router.hit_rects.is_empty()
                            || router.pointer_in_overlay
                        {
                            let (x, y) = unpack_xy(lparam);
                            let d = router.route_pointer_move(x, y);
                            if !matches!(d, WindowInputDecision::PassToPhoenix) {
                                should_render_now = true;
                            }
                            d
                        } else {
                            WindowInputDecision::PassToPhoenix
                        }
                    } else {
                        WindowInputDecision::PassToPhoenix
                    }
                }
                WM_LBUTTONDOWN | WM_LBUTTONDBLCLK | WM_LBUTTONUP | WM_RBUTTONDOWN | WM_RBUTTONUP
                | WM_MBUTTONDOWN | WM_MBUTTONUP => {
                    if (flags & ROUTER_FLAGS_POINTER_ACTIVE) != 0 {
                        let (x, y) = unpack_xy(lparam);
                        let (_, _, _, mods) = current_win32_modifiers();
                        let (btn, pressed) = match msg {
                            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => (PointerButton::Primary, true),
                            WM_LBUTTONUP => (PointerButton::Primary, false),
                            WM_RBUTTONDOWN => (PointerButton::Secondary, true),
                            WM_RBUTTONUP => (PointerButton::Secondary, false),
                            WM_MBUTTONDOWN => (PointerButton::Middle, true),
                            _ => (PointerButton::Middle, false),
                        };
                        let mut router = router_arc.lock();
                        if router.drawer_open
                            || router.picker_active
                            || !router.hit_rects.is_empty()
                        {
                            let d = router.route_pointer_button(x, y, btn, pressed, mods);
                            if !matches!(d, WindowInputDecision::PassToPhoenix) {
                                should_render_now = true;
                            }
                            d
                        } else {
                            WindowInputDecision::PassToPhoenix
                        }
                    } else {
                        WindowInputDecision::PassToPhoenix
                    }
                }
                WM_MOUSEWHEEL => {
                    if (flags & ROUTER_FLAGS_POINTER_ACTIVE) != 0 {
                        let (cx, cy) = wheel_position(hwnd, lparam);
                        let (_, _, _, mods) = current_win32_modifiers();
                        let delta = ((wparam.0 >> 16) & 0xFFFF) as u16 as i16;
                        let mut router = router_arc.lock();
                        if router.drawer_open
                            || router.picker_active
                            || !router.hit_rects.is_empty()
                        {
                            let d = router.route_mouse_wheel(cx, cy, delta, mods);
                            if !matches!(d, WindowInputDecision::PassToPhoenix) {
                                should_render_now = true;
                            }
                            d
                        } else {
                            WindowInputDecision::PassToPhoenix
                        }
                    } else {
                        WindowInputDecision::PassToPhoenix
                    }
                }
                WM_MOUSELEAVE => {
                    if (flags & ROUTER_FLAG_POINTER_IN_OVERLAY) != 0 {
                        let mut router = router_arc.lock();
                        if router.pointer_in_overlay {
                            router.route_mouse_leave();
                            should_render_now = true;
                        }
                    }
                    WindowInputDecision::PassToPhoenix
                }
                _ => WindowInputDecision::PassToPhoenix,
            };

            match decision {
                WindowInputDecision::ConsumeByOverlay {
                    synthesize_phoenix_leave,
                } => {
                    if synthesize_phoenix_leave {
                        let _ = handle_native_mouse_leave(hwnd);
                        let _ = unsafe {
                            CallWindowProcW(orig, hwnd, WM_MOUSELEAVE, WPARAM(0), LPARAM(0))
                        };
                    }
                    if should_render_now {
                        request_overlay_redraw(hwnd);
                    }
                    return LRESULT(0);
                }
                WindowInputDecision::PassToPhoenix => {
                    if matches!(msg, WM_KEYDOWN | WM_SYSKEYDOWN | WM_CHAR) {
                        if crate::interaction::is_text_input_focused() {
                            match msg {
                                WM_KEYDOWN | WM_SYSKEYDOWN => {
                                    let (ctrl, _, alt, _) = current_win32_modifiers();
                                    if !alt
                                        && crate::interaction::handle_focused_input_key_down(
                                            wparam.0 as u32,
                                            ctrl,
                                        )
                                    {
                                        return LRESULT(0);
                                    }
                                }
                                WM_CHAR => {
                                    if crate::interaction::handle_focused_input_char(
                                        wparam.0 as u32,
                                    ) {
                                        return LRESULT(0);
                                    }
                                }
                                _ => {}
                            }
                        }
                        if crate::native_settings::is_settings_text_input_focused() {
                            match msg {
                                WM_KEYDOWN | WM_SYSKEYDOWN => {
                                    let (ctrl, _, alt, _) = current_win32_modifiers();
                                    if !ctrl
                                        && !alt
                                        && crate::native_settings::handle_settings_text_key_down(
                                            wparam.0 as u32,
                                        )
                                    {
                                        return LRESULT(0);
                                    }
                                }
                                WM_CHAR => {
                                    if crate::native_settings::handle_settings_text_char(
                                        wparam.0 as u32,
                                    ) {
                                        return LRESULT(0);
                                    }
                                }
                                _ => {}
                            }
                        }
                        if matches!(msg, WM_KEYDOWN | WM_SYSKEYDOWN)
                            && (wparam.0 as u32) == VK_ESCAPE.0 as u32
                        {
                            if crate::native_settings::dismiss_active_settings_overlay_on_escape() {
                                return LRESULT(0);
                            }
                            crate::native_settings::deactivate_sunrise_settings_page();
                        }
                    }
                    if matches!(
                        msg,
                        WM_MOUSEMOVE
                            | WM_MOUSELEAVE
                            | WM_MOUSEWHEEL
                            | WM_LBUTTONDOWN
                            | WM_LBUTTONDBLCLK
                            | WM_LBUTTONUP
                    ) {
                        let is_press = matches!(msg, WM_LBUTTONDOWN | WM_LBUTTONDBLCLK);
                        let scale = cached_or_query_dpi_scale(hwnd, is_press);
                        if handle_native_pointer_message(hwnd, msg, wparam, lparam, scale) {
                            return LRESULT(0);
                        }
                        if is_press
                            && crate::chat_delete::is_key_held()
                            && crate::chat_delete::delete_hovered()
                        {
                            CONSUMED_NATIVE_LBUTTON_DOWN.store(true, Ordering::Release);
                            return LRESULT(0);
                        }
                    }
                    if should_render_now {
                        request_overlay_redraw(hwnd);
                    }
                }
            }
        }
    } else if msg == WM_CAPTURECHANGED && global_input_router_ref().is_some() {
        let scale = cached_or_query_dpi_scale(hwnd, false);
        if handle_native_pointer_message(hwnd, msg, wparam, lparam, scale) {
            return LRESULT(0);
        }
    }

            unsafe { CallWindowProcW(orig, hwnd, msg, wparam, lparam) }
        },
        fallback => {
            let orig_raw = ORIG_WNDPROC.load(Ordering::Acquire);
            let orig: WNDPROC = if orig_raw != 0 {
                Some(unsafe { std::mem::transmute(orig_raw as usize) })
            } else {
                None
            };
            unsafe { CallWindowProcW(orig, hwnd, msg, wparam, lparam) }
        }
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, HWND_MESSAGE, SendMessageW,
        WINDOW_EX_STYLE, WINDOW_STYLE,
    };
    use windows::core::w;

    static WNDPROC_TEST_LOCK: Mutex<()> = Mutex::new(());
    static BASE_MSG_COUNT: AtomicUsize = AtomicUsize::new(0);
    static FOREIGN_MSG_COUNT: AtomicUsize = AtomicUsize::new(0);
    static FOREIGN_PREV_WNDPROC: AtomicIsize = AtomicIsize::new(0);

    const WM_TEST_PING: u32 = WM_APP + 0x101;

    unsafe extern "system" fn test_base_wndproc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == WM_TEST_PING || msg == WM_SUNRISE_RENDER_OVERLAY {
            BASE_MSG_COUNT.fetch_add(1, Ordering::AcqRel);
            return LRESULT(42);
        }
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }

    unsafe extern "system" fn test_noop_wndproc(
        _hwnd: HWND,
        _msg: u32,
        _wparam: WPARAM,
        _lparam: LPARAM,
    ) -> LRESULT {
        LRESULT(0)
    }

    unsafe extern "system" fn test_foreign_wndproc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == WM_TEST_PING || msg == WM_SUNRISE_RENDER_OVERLAY {
            FOREIGN_MSG_COUNT.fetch_add(1, Ordering::AcqRel);
        }
        let prev_raw = FOREIGN_PREV_WNDPROC.load(Ordering::Acquire);
        let prev: WNDPROC = if prev_raw != 0 {
            Some(unsafe { std::mem::transmute(prev_raw as usize) })
        } else {
            None
        };
        unsafe { CallWindowProcW(prev, hwnd, msg, wparam, lparam) }
    }

    fn reset_wndproc_test_state() {
        WNDPROC_PASSTHROUGH.store(false, Ordering::Release);
        PASSTHROUGH_HWND.store(0, Ordering::Release);
        SUBCLASSED_HWND.store(0, Ordering::Release);
        ORIG_WNDPROC.store(0, Ordering::Release);
        SUBCLASSED_UI_TID.store(0, Ordering::Release);
        BASE_MSG_COUNT.store(0, Ordering::Release);
        FOREIGN_MSG_COUNT.store(0, Ordering::Release);
        FOREIGN_PREV_WNDPROC.store(0, Ordering::Release);
    }

    fn create_test_message_window() -> HWND {
        unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                w!("SunriseWndProcTest"),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                None,
                None,
                None,
            )
        }
        .expect("create test message window")
    }

    #[test]
    fn install_wndproc_prepublishes_updates_and_clears_on_failure() {
        let _guard = WNDPROC_TEST_LOCK.lock();
        reset_wndproc_test_state();

        let fake_hwnd = HWND(0x1234 as *mut c_void);
        let initial_proc = 0x1111_0000isize;
        let updated_proc = 0x2222_0000isize;

        // 1. Pre-published ORIG_WNDPROC is already visible when SetWindowLongPtrW runs,
        //    and updated if SetWindowLongPtrW returns a different previous pointer.
        let mut observed_during_set = 0isize;
        install_wndproc_subclass_with(
            fake_hwnd,
            |_| initial_proc,
            |_, _| {
                observed_during_set = ORIG_WNDPROC.load(Ordering::Acquire);
                updated_proc
            },
        )
        .expect("install with updated previous proc");
        assert_eq!(observed_during_set, initial_proc);
        assert_eq!(ORIG_WNDPROC.load(Ordering::Acquire), updated_proc);
        assert!(!WNDPROC_PASSTHROUGH.load(Ordering::Acquire));

        // 2. If SetWindowLongPtrW fails (returns 0), pre-published ORIG_WNDPROC is cleared.
        reset_wndproc_test_state();
        let mut observed_before_fail = 0isize;
        let err = install_wndproc_subclass_with(
            fake_hwnd,
            |_| initial_proc,
            |_, _| {
                observed_before_fail = ORIG_WNDPROC.load(Ordering::Acquire);
                0
            },
        );
        assert!(err.is_err());
        assert_eq!(observed_before_fail, initial_proc);
        assert_eq!(ORIG_WNDPROC.load(Ordering::Acquire), 0);

        reset_wndproc_test_state();
    }

    #[test]
    fn normal_subclass_install_and_unsubclass_restores_original_wndproc() {
        let _guard = WNDPROC_TEST_LOCK.lock();
        reset_wndproc_test_state();

        let hwnd = create_test_message_window();
        let base_addr = test_base_wndproc as *const c_void as isize;
        let our_addr = sunrise_wndproc as *const c_void as isize;
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_WNDPROC, base_addr);
        }

        subclass_phoenix_window(hwnd).expect("subclass");
        assert_eq!(unsafe { GetWindowLongPtrW(hwnd, GWLP_WNDPROC) }, our_addr);
        assert_eq!(ORIG_WNDPROC.load(Ordering::Acquire), base_addr);
        assert!(!WNDPROC_PASSTHROUGH.load(Ordering::Acquire));

        let res = unsafe { SendMessageW(hwnd, WM_TEST_PING, WPARAM(0), LPARAM(0)) };
        assert_eq!(res, LRESULT(42));
        assert_eq!(BASE_MSG_COUNT.load(Ordering::Acquire), 1);

        unsubclass_phoenix_window();
        assert_eq!(unsafe { GetWindowLongPtrW(hwnd, GWLP_WNDPROC) }, base_addr);
        assert_eq!(ORIG_WNDPROC.load(Ordering::Acquire), 0);
        assert_eq!(SUBCLASSED_HWND.load(Ordering::Acquire), 0);
        assert!(!WNDPROC_PASSTHROUGH.load(Ordering::Acquire));

        let res_after = unsafe { SendMessageW(hwnd, WM_TEST_PING, WPARAM(0), LPARAM(0)) };
        assert_eq!(res_after, LRESULT(42));
        assert_eq!(BASE_MSG_COUNT.load(Ordering::Acquire), 2);

        unsafe { DestroyWindow(hwnd) }.expect("destroy test window");
        reset_wndproc_test_state();
    }

    #[test]
    fn unsubclass_preserves_foreign_subclass_chain_via_passthrough() {
        let _guard = WNDPROC_TEST_LOCK.lock();
        reset_wndproc_test_state();

        let hwnd = create_test_message_window();
        let base_addr = test_base_wndproc as *const c_void as isize;
        let foreign_addr = test_foreign_wndproc as *const c_void as isize;
        let our_addr = sunrise_wndproc as *const c_void as isize;
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_WNDPROC, base_addr);
        }

        subclass_phoenix_window(hwnd).expect("subclass");
        let prev = unsafe { SetWindowLongPtrW(hwnd, GWLP_WNDPROC, foreign_addr) };
        assert_eq!(prev, our_addr);
        FOREIGN_PREV_WNDPROC.store(prev, Ordering::Release);

        // Teardown while foreign subclass sits ahead of sunrise_wndproc.
        unsubclass_phoenix_window();
        assert_eq!(unsafe { GetWindowLongPtrW(hwnd, GWLP_WNDPROC) }, foreign_addr);
        assert_eq!(ORIG_WNDPROC.load(Ordering::Acquire), base_addr);
        assert_eq!(SUBCLASSED_HWND.load(Ordering::Acquire), 0);
        assert!(WNDPROC_PASSTHROUGH.load(Ordering::Acquire));

        // Both ordinary messages and Sunrise-internal messages must pass through to base_wndproc.
        let ping_res = unsafe { SendMessageW(hwnd, WM_TEST_PING, WPARAM(0), LPARAM(0)) };
        assert_eq!(ping_res, LRESULT(42));
        let overlay_res =
            unsafe { SendMessageW(hwnd, WM_SUNRISE_RENDER_OVERLAY, WPARAM(0), LPARAM(0)) };
        assert_eq!(overlay_res, LRESULT(42));
        assert_eq!(FOREIGN_MSG_COUNT.load(Ordering::Acquire), 2);
        assert_eq!(BASE_MSG_COUNT.load(Ordering::Acquire), 2);

        // Repeated unsubclass during pass-through must not clobber ORIG_WNDPROC.
        unsubclass_phoenix_window();
        assert_eq!(ORIG_WNDPROC.load(Ordering::Acquire), base_addr);
        let ping_res2 = unsafe { SendMessageW(hwnd, WM_TEST_PING, WPARAM(0), LPARAM(0)) };
        assert_eq!(ping_res2, LRESULT(42));
        assert_eq!(FOREIGN_MSG_COUNT.load(Ordering::Acquire), 3);
        assert_eq!(BASE_MSG_COUNT.load(Ordering::Acquire), 3);

        // Re-subclassing the same window re-activates without creating a cycle.
        subclass_phoenix_window(hwnd).expect("re-subclass from passthrough");
        assert_eq!(unsafe { GetWindowLongPtrW(hwnd, GWLP_WNDPROC) }, foreign_addr);
        assert_eq!(ORIG_WNDPROC.load(Ordering::Acquire), base_addr);
        assert!(!WNDPROC_PASSTHROUGH.load(Ordering::Acquire));
        let ping_res3 = unsafe { SendMessageW(hwnd, WM_TEST_PING, WPARAM(0), LPARAM(0)) };
        assert_eq!(ping_res3, LRESULT(42));
        assert_eq!(FOREIGN_MSG_COUNT.load(Ordering::Acquire), 4);
        assert_eq!(BASE_MSG_COUNT.load(Ordering::Acquire), 4);

        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_WNDPROC, base_addr);
            DestroyWindow(hwnd).expect("destroy test window");
        }
        reset_wndproc_test_state();
    }

    #[test]
    fn router_handled_message_prefilter_matches_only_14_input_messages() {
        use windows::Win32::UI::WindowsAndMessaging::{
            WM_NCHITTEST, WM_PAINT, WM_SETCURSOR, WM_WINDOWPOSCHANGING,
        };

        let handled = [
            WM_KEYDOWN,
            WM_SYSKEYDOWN,
            WM_KEYUP,
            WM_CHAR,
            WM_MOUSEMOVE,
            WM_LBUTTONDOWN,
            WM_LBUTTONDBLCLK,
            WM_LBUTTONUP,
            WM_RBUTTONDOWN,
            WM_RBUTTONUP,
            WM_MBUTTONDOWN,
            WM_MBUTTONUP,
            WM_MOUSEWHEEL,
            WM_MOUSELEAVE,
        ];
        assert_eq!(handled.len(), 14);
        for msg in handled {
            assert!(
                is_router_handled_message(msg),
                "expected message {msg:#x} to be handled by InputRouter"
            );
        }

        let unhandled = [
            WM_PAINT,
            WM_NCHITTEST,
            WM_SETCURSOR,
            WM_WINDOWPOSCHANGING,
            WM_CAPTURECHANGED,
            WM_KILLFOCUS,
            WM_CANCELMODE,
            WM_SIZE,
            WM_DPICHANGED,
            WM_TIMER,
            WM_NULL,
            WM_TEST_PING,
        ];
        for msg in unhandled {
            assert!(
                !is_router_handled_message(msg),
                "expected message {msg:#x} to bypass InputRouter"
            );
        }
    }

    #[test]
    fn input_router_atomic_flags_stay_in_sync_with_setters_and_routing() {
        let _guard = WNDPROC_TEST_LOCK.lock();

        let router = global_input_router().unwrap_or_else(|| {
            let r = Arc::new(Mutex::new(InputRouter::new()));
            register_global_input_router(r.clone());
            r
        });
        router.lock().reset();
        assert_eq!(global_input_router_flags(), 0);

        // Local non-global routers must not clobber global atomic flags.
        let mut local = InputRouter::new();
        local.set_drawer_open(true);
        local.set_picker_active(true);
        assert_eq!(global_input_router_flags(), 0);

        // Direct setters on the global router update the atomic bitmask immediately.
        router.lock().set_drawer_open(true);
        assert_eq!(global_input_router_flags(), ROUTER_FLAG_DRAWER_OPEN);

        router.lock().set_egui_wants_keyboard(true);
        assert_eq!(
            global_input_router_flags(),
            ROUTER_FLAG_DRAWER_OPEN | ROUTER_FLAG_EGUI_WANTS_KEYBOARD
        );

        router.lock().set_hit_rects(vec![OverlayHitRect {
            slot_id: "slot".to_owned(),
            target_id: 1,
            rect: ClipRectF::new(0.0, 0.0, 100.0, 100.0),
            z_order: 1,
            occluded: false,
            handler_id: None,
        }]);
        assert_ne!(global_input_router_flags() & ROUTER_FLAG_HAS_HIT_RECTS, 0);

        let move_decision = router.lock().route_pointer_move(10.0, 10.0);
        assert!(matches!(
            move_decision,
            WindowInputDecision::ConsumeByOverlay { .. }
        ));
        assert_ne!(
            global_input_router_flags() & ROUTER_FLAG_POINTER_IN_OVERLAY,
            0
        );

        router.lock().route_mouse_leave();
        assert_eq!(
            global_input_router_flags() & ROUTER_FLAG_POINTER_IN_OVERLAY,
            0
        );

        // Hotkey transitions update the bitmask atomically.
        let _ = router
            .lock()
            .route_key_down(b'I' as u32, true, true, false);
        assert_eq!(
            global_input_router_flags(),
            ROUTER_FLAG_PICKER_ACTIVE | ROUTER_FLAG_HAS_HIT_RECTS
        );

        let _ = router
            .lock()
            .route_key_down(VK_ESCAPE.0 as u32, false, false, false);
        assert_eq!(global_input_router_flags(), ROUTER_FLAG_HAS_HIT_RECTS);

        router.lock().reset();
        assert_eq!(global_input_router_flags(), 0);
    }

    #[test]
    fn sunrise_wndproc_does_not_block_under_lock_contention_when_idle() {
        use std::sync::mpsc;
        use windows::Win32::UI::WindowsAndMessaging::{
            WM_NCHITTEST, WM_PAINT, WM_SETCURSOR, WM_WINDOWPOSCHANGING,
        };

        let _guard = WNDPROC_TEST_LOCK.lock();
        reset_wndproc_test_state();

        let router = global_input_router().unwrap_or_else(|| {
            let r = Arc::new(Mutex::new(InputRouter::new()));
            register_global_input_router(r.clone());
            r
        });
        router.lock().reset();

        crate::interaction::set_focused_input_key(None);
        let _ = crate::interaction::set_hovered_element(None);
        let _ = crate::interaction::set_pressed_element(None);
        crate::interaction::set_open_select_overlay(None);
        let _ = crate::interaction::end_active_slider_drag();
        crate::prepaint::clear_committed_hitboxes();

        let hwnd = create_test_message_window();
        let base_addr = test_base_wndproc as *const c_void as isize;
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_WNDPROC, test_noop_wndproc as *const c_void as isize);
        }
        subclass_phoenix_window(hwnd).expect("subclass");

        let (ready_tx, ready_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let router_for_holder = router.clone();
        let holder = std::thread::spawn(move || {
            let _router_lock = router_for_holder.lock();
            let _interaction_lock = crate::interaction::lock_interaction_store_write_for_tests();
            ready_tx.send(()).expect("signal locks held");
            let _ = release_rx.recv();
        });
        ready_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("helper thread acquired locks");

        let hwnd_raw = hwnd.0 as usize;
        let (done_tx, done_rx) = mpsc::channel();
        let dispatcher = std::thread::spawn(move || {
            let h = HWND(hwnd_raw as *mut c_void);
            let messages = [
                (WM_PAINT, WPARAM(0), LPARAM(0)),
                (WM_NCHITTEST, WPARAM(0), LPARAM(0)),
                (WM_SETCURSOR, WPARAM(0), LPARAM(0)),
                (WM_WINDOWPOSCHANGING, WPARAM(0), LPARAM(0)),
                (WM_MOUSEMOVE, WPARAM(0), LPARAM((25 << 16) | 40)),
                (WM_LBUTTONDOWN, WPARAM(0), LPARAM((25 << 16) | 40)),
                (WM_CHAR, WPARAM('a' as usize), LPARAM(0)),
                (WM_KEYDOWN, WPARAM(b'A' as usize), LPARAM(0)),
                (WM_KEYUP, WPARAM(b'A' as usize), LPARAM(0)),
                (WM_MOUSEWHEEL, WPARAM(120usize << 16), LPARAM(0)),
                (WM_MOUSELEAVE, WPARAM(0), LPARAM(0)),
                (WM_KILLFOCUS, WPARAM(0), LPARAM(0)),
                (WM_CANCELMODE, WPARAM(0), LPARAM(0)),
            ];
            for (msg, wp, lp) in messages {
                let _ = unsafe { sunrise_wndproc(h, msg, wp, lp) };
            }
            let _ = done_tx.send(());
        });

        let dispatch_result = done_rx.recv_timeout(Duration::from_millis(500));
        let _ = release_tx.send(());
        let _ = holder.join();
        let _ = dispatcher.join();

        unsubclass_phoenix_window();
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_WNDPROC, base_addr);
            DestroyWindow(hwnd).expect("destroy test window");
        }
        reset_wndproc_test_state();

        assert!(
            dispatch_result.is_ok(),
            "sunrise_wndproc blocked while InputRouter.lock() and INTERACTION_STORE.write() were held"
        );
    }

    #[test]
    fn sunrise_wndproc_wm_killfocus_cancels_active_picker_and_clears_flag() {
        let _guard = WNDPROC_TEST_LOCK.lock();
        reset_wndproc_test_state();

        let router = global_input_router().unwrap_or_else(|| {
            let r = Arc::new(Mutex::new(InputRouter::new()));
            register_global_input_router(r.clone());
            r
        });
        router.lock().reset();
        router.lock().set_picker_active(true);
        assert_ne!(global_input_router_flags() & ROUTER_FLAG_PICKER_ACTIVE, 0);

        let hwnd = create_test_message_window();
        let base_addr = test_base_wndproc as *const c_void as isize;
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_WNDPROC, base_addr);
        }
        subclass_phoenix_window(hwnd).expect("subclass");

        let _ = unsafe { sunrise_wndproc(hwnd, WM_KILLFOCUS, WPARAM(0), LPARAM(0)) };
        assert!(!router.lock().picker_active());
        assert_eq!(global_input_router_flags() & ROUTER_FLAG_PICKER_ACTIVE, 0);
        let hotkeys = router.lock().drain_hotkeys();
        assert!(hotkeys.contains(&HotkeyAction::EscapeClose));

        unsubclass_phoenix_window();
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_WNDPROC, base_addr);
            DestroyWindow(hwnd).expect("destroy test window");
        }
        router.lock().reset();
        reset_wndproc_test_state();
    }
}
