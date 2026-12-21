use egui::{Event, Key, Modifiers, PointerButton, Pos2, Vec2};
use parking_lot::Mutex;
use std::cell::Cell;
use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicPtr, AtomicU32, Ordering};
use std::sync::{Arc, OnceLock};
use sunrise_abi::HandlerId;
use windows::Win32::Foundation::{BOOL, HINSTANCE, HMODULE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::System::LibraryLoader::{
    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
    GetModuleHandleExW,
};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyState, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_BACK,
    VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_HOME, VK_LEFT, VK_MENU, VK_NEXT,
    VK_PRIOR, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CallWindowProcW, GWLP_WNDPROC, GetWindowThreadProcessId, HHOOK, IsIconic,
    KillTimer, MSG, PEEK_MESSAGE_REMOVE_TYPE, PM_REMOVE, PostMessageW, SetTimer, SetWindowLongPtrW,
    SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx, WH_GETMESSAGE, WM_APP, WM_CANCELMODE,
    WM_CHAR, WM_DPICHANGED, WM_KEYDOWN, WM_KEYUP, WM_KILLFOCUS, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NULL,
    WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SIZE, WM_SYSKEYDOWN, WM_TIMER, WNDPROC,
};
use windows::core::PCWSTR;

pub const WM_MOUSELEAVE: u32 = 0x02A3;
pub const WM_SUNRISE_RENDER_OVERLAY: u32 = WM_APP + 0x5352;
pub const WM_SUNRISE_UI_TASK: u32 = WM_APP + 0x5353;
pub const WM_SUNRISE_RESYNC_WPARAM: usize = 0x5352_0000;
pub const SUNRISE_OVERLAY_TIMER_ID: usize = 0x5352_0001;
pub const SUNRISE_CHATBAR_ANIM_TIMER_ID: usize = 0x5352_0002;
pub const CHATBAR_ANIM_TIMER_INTERVAL_MS: u32 = 16;

pub type FnPeekMessageW =
    unsafe extern "system" fn(*mut MSG, HWND, u32, u32, PEEK_MESSAGE_REMOVE_TYPE) -> BOOL;

use crate::dcomp::ClipRectF;
use crate::error::GpuiError;
use crate::picker::read_text_from_windows_clipboard;

static ORIG_WNDPROC: AtomicIsize = AtomicIsize::new(0);
static SUBCLASSED_HWND: AtomicIsize = AtomicIsize::new(0);
static SUBCLASSED_UI_TID: AtomicU32 = AtomicU32::new(0);
static CACHED_DPI_SCALE_BITS: AtomicU32 = AtomicU32::new(0);
static LAST_REAL_MOUSE_LPARAM: AtomicIsize = AtomicIsize::new(0);
static MOUSE_LEAVE_TRACKED: AtomicBool = AtomicBool::new(false);
static CONSUMED_NATIVE_LBUTTON_DOWN: AtomicBool = AtomicBool::new(false);
static GETMSG_HOOK: AtomicIsize = AtomicIsize::new(0);
static ORIG_PEEK_MESSAGE_W: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static OVERLAY_TIMER_RUNNING: AtomicBool = AtomicBool::new(false);
static OVERLAY_TIMER_INTERVAL_MS: AtomicU32 = AtomicU32::new(0);
static CHATBAR_ANIM_TIMER_RUNNING: AtomicBool = AtomicBool::new(false);
static OVERLAY_REDRAW_POSTED: AtomicBool = AtomicBool::new(false);
static GLOBAL_INPUT_ROUTER: OnceLock<Arc<Mutex<InputRouter>>> = OnceLock::new();
static OVERLAY_RENDER_CALLBACK: OnceLock<Mutex<Option<Box<dyn Fn(HWND) -> bool + Send + Sync>>>> =
    OnceLock::new();
static UI_THREAD_TASKS: OnceLock<Mutex<VecDeque<Box<dyn FnOnce(HWND) + Send + 'static>>>> =
    OnceLock::new();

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

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PointerEventData {
    pub x: f32,
    pub y: f32,
    pub button: Option<PointerButton>,
    pub pressed: bool,
    pub wheel_delta: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowInputDecision {
    PassToPhoenix,
    ConsumeByOverlay { synthesize_phoenix_leave: bool },
    ConsumeByStudio { synthesize_phoenix_leave: bool },
}

#[derive(Debug, Default)]
pub struct InputRouter {
    pub drawer_open: bool,
    pub drawer_rect: Option<ClipRectF>,
    pub picker_active: bool,
    pub studio_open: bool,
    pub studio_rect: Option<ClipRectF>,
    pub egui_wants_keyboard: bool,
    pub hit_rects: Vec<OverlayHitRect>,
    pub pointer_in_overlay: bool,
    pub pointer_pos: Pos2,
    pub egui_events: VecDeque<Event>,
    pub pending_hotkeys: VecDeque<HotkeyAction>,
    pub pending_studio_mouse: VecDeque<(u32, f32, f32, i16)>,
    pub pixels_per_point: f32,
}

impl InputRouter {
    pub fn new() -> Self {
        Self {
            drawer_open: false,
            drawer_rect: None,
            picker_active: false,
            studio_open: false,
            studio_rect: None,
            egui_wants_keyboard: false,
            hit_rects: Vec::new(),
            pointer_in_overlay: false,
            pointer_pos: Pos2::ZERO,
            egui_events: VecDeque::new(),
            pending_hotkeys: VecDeque::new(),
            pending_studio_mouse: VecDeque::new(),
            pixels_per_point: 1.0,
        }
    }

    pub fn set_pixels_per_point(&mut self, ppp: f32) {
        self.pixels_per_point = ppp.max(0.5);
    }

    pub fn set_hit_rects(&mut self, rects: Vec<OverlayHitRect>) {
        self.hit_rects = rects;
    }

    pub fn drain_egui_events(&mut self) -> Vec<Event> {
        self.egui_events.drain(..).collect()
    }

    pub fn drain_hotkeys(&mut self) -> Vec<HotkeyAction> {
        self.pending_hotkeys.drain(..).collect()
    }

    pub fn drain_studio_mouse(&mut self) -> Vec<(u32, f32, f32, i16)> {
        self.pending_studio_mouse.drain(..).collect()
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

    pub fn hit_test_studio(&self, x: f32, y: f32) -> bool {
        if !self.studio_open {
            return false;
        }
        self.studio_rect
            .map(|r| point_in_rect(x, y, r))
            .unwrap_or(false)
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
                self.pending_hotkeys.push_back(HotkeyAction::TogglePicker);
                return WindowInputDecision::ConsumeByOverlay {
                    synthesize_phoenix_leave: false,
                };
            }
        }
        if vk == VK_ESCAPE.0 as u32 && (self.picker_active || self.drawer_open || self.studio_open) {
            self.picker_active = false;
            self.drawer_open = false;
            self.studio_open = false;
            self.egui_wants_keyboard = false;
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
        if self.studio_open {
            return WindowInputDecision::ConsumeByStudio {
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
        if self.studio_open {
            return WindowInputDecision::ConsumeByStudio {
                synthesize_phoenix_leave: false,
            };
        }
        WindowInputDecision::PassToPhoenix
    }

    pub fn route_char(&mut self, codepoint: u32) -> WindowInputDecision {
        if !(self.drawer_open && self.egui_wants_keyboard) {
            if self.studio_open {
                return WindowInputDecision::ConsumeByStudio {
                    synthesize_phoenix_leave: false,
                };
            }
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

        if self.hit_test_studio(logical.x, logical.y) {
            let synth = !self.pointer_in_overlay;
            self.pointer_in_overlay = true;
            self.pending_studio_mouse
                .push_back((WM_MOUSEMOVE, x, y, 0));
            return WindowInputDecision::ConsumeByStudio {
                synthesize_phoenix_leave: synth,
            };
        }

        if self.hit_test_overlay(logical.x, logical.y) {
            let synth = !self.pointer_in_overlay;
            self.pointer_in_overlay = true;
            self.egui_events.push_back(Event::PointerMoved(logical));
            return WindowInputDecision::ConsumeByOverlay {
                synthesize_phoenix_leave: synth,
            };
        }

        if self.pointer_in_overlay {
            self.pointer_in_overlay = false;
            self.egui_events.push_back(Event::PointerGone);
        }
        WindowInputDecision::PassToPhoenix
    }

    pub fn route_pointer_button(
        &mut self,
        msg: u32,
        x: f32,
        y: f32,
        button: PointerButton,
        pressed: bool,
        modifiers: Modifiers,
    ) -> WindowInputDecision {
        let ppp = self.pixels_per_point.max(0.5);
        let logical = Pos2::new(x / ppp, y / ppp);
        self.pointer_pos = logical;

        if self.hit_test_studio(logical.x, logical.y) {
            let synth = !self.pointer_in_overlay;
            self.pointer_in_overlay = true;
            self.pending_studio_mouse.push_back((msg, x, y, 0));
            return WindowInputDecision::ConsumeByStudio {
                synthesize_phoenix_leave: synth,
            };
        }

        if self.hit_test_overlay(logical.x, logical.y) {
            let synth = !self.pointer_in_overlay;
            self.pointer_in_overlay = true;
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
            self.egui_wants_keyboard = false;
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

        if self.hit_test_studio(logical.x, logical.y) {
            self.pending_studio_mouse
                .push_back((WM_MOUSEWHEEL, x, y, wheel_delta));
            return WindowInputDecision::ConsumeByStudio {
                synthesize_phoenix_leave: false,
            };
        }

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
            self.pointer_in_overlay = false;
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
    let _ = GLOBAL_INPUT_ROUTER.set(router);
}

pub fn global_input_router() -> Option<Arc<Mutex<InputRouter>>> {
    GLOBAL_INPUT_ROUTER.get().cloned()
}

pub fn register_overlay_render_callback(cb: impl Fn(HWND) -> bool + Send + Sync + 'static) {
    let cell = OVERLAY_RENDER_CALLBACK.get_or_init(|| Mutex::new(None));
    *cell.lock() = Some(Box::new(cb));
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

pub fn post_background_client_click(hwnd: HWND, phys_x: i32, phys_y: i32) -> bool {
    if hwnd.0.is_null() {
        return false;
    }
    let lp = LPARAM(((phys_y as i16 as u16 as usize) << 16 | (phys_x as i16 as u16 as usize)) as isize);
    unsafe {
        let _ = PostMessageW(hwnd, WM_MOUSEMOVE, WPARAM(0), lp);
        let ok_down = PostMessageW(hwnd, WM_LBUTTONDOWN, WPARAM(0x0001), lp).is_ok();
        let ok_up = PostMessageW(hwnd, WM_LBUTTONUP, WPARAM(0), lp).is_ok();
        ok_down && ok_up
    }
}

pub fn post_background_client_dblclick(hwnd: HWND, phys_x: i32, phys_y: i32) -> bool {
    if hwnd.0.is_null() {
        return false;
    }
    let lp = LPARAM(((phys_y as i16 as u16 as usize) << 16 | (phys_x as i16 as u16 as usize)) as isize);
    unsafe {
        let _ = PostMessageW(hwnd, WM_MOUSEMOVE, WPARAM(0), lp);
        let ok_down = PostMessageW(hwnd, WM_LBUTTONDBLCLK, WPARAM(0x0001), lp).is_ok();
        let ok_up = PostMessageW(hwnd, WM_LBUTTONUP, WPARAM(0), lp).is_ok();
        ok_down && ok_up
    }
}

pub fn post_background_client_hover(hwnd: HWND, phys_x: i32, phys_y: i32) -> bool {
    if hwnd.0.is_null() {
        return false;
    }
    let lp = LPARAM(((phys_y as i16 as u16 as usize) << 16 | (phys_x as i16 as u16 as usize)) as isize);
    unsafe { PostMessageW(hwnd, WM_MOUSEMOVE, WPARAM(0), lp).is_ok() }
}

pub fn post_background_client_mouseleave(hwnd: HWND) -> bool {
    if hwnd.0.is_null() {
        return false;
    }
    unsafe { PostMessageW(hwnd, WM_MOUSELEAVE, WPARAM(0), LPARAM(0)).is_ok() }
}

pub fn last_real_mouse_lparam() -> LPARAM {
    LPARAM(LAST_REAL_MOUSE_LPARAM.load(Ordering::Acquire))
}

pub fn set_last_real_mouse_lparam_for_tests(lp: LPARAM) {
    LAST_REAL_MOUSE_LPARAM.store(lp.0, Ordering::Release);
}

pub fn is_on_ui_thread() -> bool {
    let ui_tid = SUBCLASSED_UI_TID.load(Ordering::Acquire);
    ui_tid != 0 && unsafe { GetCurrentThreadId() } == ui_tid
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
                || crate::native_settings::is_settings_animation_active()
            {
                start_chatbar_anim_timer_on_ui_thread(h);
            }
        });
    } else {
        start_chatbar_anim_timer_on_ui_thread(hwnd);
    }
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
    let fallback = if (scale - 1.0).abs() > 0.01 {
        Some((x, y))
    } else {
        None
    };
    let (changed, now_hovered) =
        crate::chatbar::sync_chatbar_hover_from_hit_test(x / scale, y / scale, fallback);
    let mut any_changed = false;
    if changed {
        if now_hovered {
            ensure_mouse_leave_tracking(hwnd);
        }
        start_chatbar_anim_timer_on_ui_thread(hwnd);
        crate::native_settings::invalidate_phoenix_window();
        any_changed = true;
    }
    if crate::native_settings::sync_settings_hover_from_hit_test(x / scale, y / scale, fallback) {
        ensure_mouse_leave_tracking(hwnd);
        crate::native_settings::invalidate_phoenix_window();
        any_changed = true;
    }
    any_changed
}

pub fn handle_native_mouse_leave(hwnd: HWND) -> bool {
    MOUSE_LEAVE_TRACKED.store(false, Ordering::Release);
    LAST_REAL_MOUSE_LPARAM.store(0, Ordering::Release);
    let mut changed = crate::chatbar::set_chatbar_hovered_button(None);
    if changed {
        start_chatbar_anim_timer_on_ui_thread(hwnd);
    }
    if crate::native_settings::clear_settings_hover() {
        changed = true;
    }
    if changed {
        crate::native_settings::invalidate_phoenix_window();
    }
    changed
}

pub fn dispatch_native_pointer_down_at(hwnd: HWND, x: f32, y: f32, dpi_scale: f32) -> bool {
    let scale = dpi_scale.max(0.5);
    let _ = handle_native_mouse_hover_at(hwnd, x, y, scale);
    let _ = crate::prepaint::handle_passive_native_click(x / scale, y / scale)
        || ((scale - 1.0).abs() > 0.01 && crate::prepaint::handle_passive_native_click(x, y));
    let hit = crate::prepaint::dispatch_native_hitbox_click(x / scale, y / scale)
        || ((scale - 1.0).abs() > 0.01 && crate::prepaint::dispatch_native_hitbox_click(x, y));
    if !hit {
        crate::native_settings::clear_settings_focus_on_outside_click();
    }
    hit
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
            let _ = handle_native_mouse_hover_at(hwnd, x, y, dpi_scale);
            false
        }
        WM_MOUSELEAVE => {
            let _ = handle_native_mouse_leave(hwnd);
            false
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            LAST_REAL_MOUSE_LPARAM.store(lparam.0, Ordering::Release);
            let (x, y) = unpack_xy(lparam);
            let hit = dispatch_native_pointer_down_at(hwnd, x, y, dpi_scale);
            if hit {
                CONSUMED_NATIVE_LBUTTON_DOWN.store(true, Ordering::Release);
            }
            hit
        }
        WM_LBUTTONUP => CONSUMED_NATIVE_LBUTTON_DOWN.swap(false, Ordering::AcqRel),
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
    let reentrant = IN_OVERLAY_RENDER.with(|f| {
        if f.get() {
            true
        } else {
            f.set(true);
            false
        }
    });
    if reentrant {
        return;
    }
    let keep_active = if let Some(lock) = OVERLAY_RENDER_CALLBACK.get() {
        if let Some(cb) = lock.lock().as_ref() {
            cb(hwnd)
        } else {
            false
        }
    } else {
        false
    };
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
    IN_OVERLAY_RENDER.with(|f| f.set(false));
}

pub fn peek_message_w_hook_target() -> *const c_void {
    sunrise_peek_message_w as *const c_void
}

pub fn install_peek_message_orig_ptr(orig: *mut c_void) {
    if !orig.is_null() {
        ORIG_PEEK_MESSAGE_W.store(orig, Ordering::Release);
    }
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
    if msg.message == WM_NULL {
        return false;
    }
    if !matches!(
        msg.message,
        WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_CHAR
    ) {
        return false;
    }
    let Some(router_arc) = global_input_router() else {
        return false;
    };

    let mut consumed = false;
    let mut needs_translate = false;
    {
        let mut router = router_arc.lock();
        match msg.message {
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                let is_repeat = (msg.lParam.0 & (1isize << 30)) != 0;
                let vk = msg.wParam.0 as u32;
                let is_hotkey =
                    ctrl && shift && !alt && (vk == b'S' as u32 || vk == b'I' as u32);
                if is_hotkey && is_repeat {
                    consumed = true;
                } else {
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
            WM_KEYUP => {
                if (router.drawer_open && router.egui_wants_keyboard) || router.studio_open {
                    let d = router.route_key_up(msg.wParam.0 as u32, ctrl, shift, alt);
                    consumed = !matches!(d, WindowInputDecision::PassToPhoenix);
                }
            }
            WM_CHAR => {
                if (router.drawer_open && router.egui_wants_keyboard) || router.studio_open {
                    let d = router.route_char(msg.wParam.0 as u32);
                    consumed = !matches!(d, WindowInputDecision::PassToPhoenix);
                }
            }
            _ => {}
        }
    }

    if consumed {
        if needs_translate {
            let _ = unsafe { TranslateMessage(msg) };
        }
        let target_hwnd = subclassed_hwnd().unwrap_or(msg.hwnd);
        msg.message = WM_NULL;
        request_overlay_redraw(target_hwnd);
    } else if crate::native_settings::is_settings_text_input_focused() {
        let handled = match msg.message {
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                let vk = msg.wParam.0 as u32;
                if !ctrl && !alt {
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
            WM_CHAR => crate::native_settings::handle_settings_text_char(msg.wParam.0 as u32),
            WM_KEYUP => true,
            _ => false,
        };
        if handled {
            msg.message = WM_NULL;
            return true;
        }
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
    if code >= 0 && (wparam.0 as u32 & PM_REMOVE.0) != 0 && lparam.0 != 0 {
        let msg_ptr = lparam.0 as *mut MSG;
        if !msg_ptr.is_null() {
            let msg = unsafe { &mut *msg_ptr };
            let _ = intercept_queued_message(msg);
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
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
    if res.as_bool() && !lpmsg.is_null() && (remove_msg.0 & PM_REMOVE.0) != 0 {
        let msg = unsafe { &mut *lpmsg };
        let _ = intercept_queued_message(msg);
    }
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

pub fn subclass_phoenix_window(hwnd: HWND) -> Result<(), GpuiError> {
    if hwnd.0.is_null() {
        return Err(GpuiError::WindowSubclass("null hwnd".to_owned()));
    }
    if SUBCLASSED_HWND.load(Ordering::Acquire) == hwnd.0 as isize {
        return Ok(());
    }
    let prev = unsafe {
        SetWindowLongPtrW(hwnd, GWLP_WNDPROC, sunrise_wndproc as *const c_void as isize)
    };
    if prev == 0 {
        return Err(GpuiError::WindowSubclass(
            "SetWindowLongPtrW returned 0".to_owned(),
        ));
    }
    ORIG_WNDPROC.store(prev, Ordering::Release);
    SUBCLASSED_HWND.store(hwnd.0 as isize, Ordering::Release);
    let tid = unsafe { GetWindowThreadProcessId(hwnd, None) };
    SUBCLASSED_UI_TID.store(tid, Ordering::Release);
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
    Ok(())
}

pub fn unsubclass_phoenix_window() {
    let hook_raw = GETMSG_HOOK.swap(0, Ordering::AcqRel);
    if hook_raw != 0 {
        let _ = unsafe { UnhookWindowsHookEx(HHOOK(hook_raw as *mut c_void)) };
    }
    let hwnd_raw = SUBCLASSED_HWND.swap(0, Ordering::AcqRel);
    let orig = ORIG_WNDPROC.swap(0, Ordering::AcqRel);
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
        if orig != 0 {
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_WNDPROC, orig);
            }
        }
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
    let orig_raw = ORIG_WNDPROC.load(Ordering::Acquire);
    let orig: WNDPROC = if orig_raw != 0 {
        Some(unsafe { std::mem::transmute(orig_raw as usize) })
    } else {
        None
    };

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

    if msg == WM_TIMER && wparam.0 == SUNRISE_CHATBAR_ANIM_TIMER_ID {
        if !hwnd.0.is_null() && unsafe { IsIconic(hwnd) }.as_bool() {
            stop_chatbar_anim_timer(hwnd);
            return LRESULT(0);
        }
        let chatbar_active = crate::chatbar::tick_chatbar_animations_now();
        let settings_active = crate::native_settings::tick_settings_animations_now();
        crate::native_settings::invalidate_phoenix_window();
        if !chatbar_active && !settings_active {
            stop_chatbar_anim_timer(hwnd);
        }
        return LRESULT(0);
    }

    if msg == WM_MOUSEMOVE && wparam.0 == WM_SUNRISE_RESYNC_WPARAM {
        crate::native_settings::clear_phoenix_resync_posted();
        return unsafe { CallWindowProcW(orig, hwnd, WM_MOUSEMOVE, WPARAM(0), lparam) };
    }

    if msg == WM_MOUSEMOVE {
        LAST_REAL_MOUSE_LPARAM.store(lparam.0, Ordering::Release);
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
        CONSUMED_NATIVE_LBUTTON_DOWN.store(false, Ordering::Release);
        let _ = handle_native_mouse_leave(hwnd);
        if let Some(router_arc) = global_input_router() {
            let mut cancel_picker = false;
            {
                let mut router = router_arc.lock();
                if router.picker_active {
                    router.picker_active = false;
                    router.pending_hotkeys.push_back(HotkeyAction::EscapeClose);
                    cancel_picker = true;
                }
            }
            if cancel_picker {
                request_overlay_redraw(hwnd);
            }
        }
    }

    if let Some(router_arc) = global_input_router() {
        let mut should_render_now = false;
        let decision = {
            let mut router = router_arc.lock();
            match msg {
                WM_KEYDOWN | WM_SYSKEYDOWN => {
                    let is_repeat = (lparam.0 & (1isize << 30)) != 0;
                    let vk = wparam.0 as u32;
                    let (ctrl, shift, alt, _) = current_win32_modifiers();
                    let is_hotkey = ctrl && shift && !alt && (vk == b'S' as u32 || vk == b'I' as u32);
                    if is_hotkey && is_repeat {
                        WindowInputDecision::ConsumeByOverlay {
                            synthesize_phoenix_leave: false,
                        }
                    } else {
                        let d = router.route_key_down(vk, ctrl, shift, alt);
                        if !matches!(d, WindowInputDecision::PassToPhoenix) {
                            should_render_now = true;
                        }
                        d
                    }
                }
                WM_KEYUP => {
                    if (router.drawer_open && router.egui_wants_keyboard) || router.studio_open {
                        let (ctrl, shift, alt, _) = current_win32_modifiers();
                        let d = router.route_key_up(wparam.0 as u32, ctrl, shift, alt);
                        if !matches!(d, WindowInputDecision::PassToPhoenix) {
                            should_render_now = true;
                        }
                        d
                    } else {
                        WindowInputDecision::PassToPhoenix
                    }
                }
                WM_CHAR => {
                    if (router.drawer_open && router.egui_wants_keyboard) || router.studio_open {
                        let d = router.route_char(wparam.0 as u32);
                        if !matches!(d, WindowInputDecision::PassToPhoenix) {
                            should_render_now = true;
                        }
                        d
                    } else {
                        WindowInputDecision::PassToPhoenix
                    }
                }
                WM_MOUSEMOVE => {
                    if router.drawer_open
                        || router.picker_active
                        || router.studio_open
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
                }
                WM_LBUTTONDOWN | WM_LBUTTONDBLCLK | WM_LBUTTONUP | WM_RBUTTONDOWN | WM_RBUTTONUP
                | WM_MBUTTONDOWN | WM_MBUTTONUP => {
                    if router.drawer_open
                        || router.picker_active
                        || router.studio_open
                        || !router.hit_rects.is_empty()
                    {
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
                        let d = router.route_pointer_button(msg, x, y, btn, pressed, mods);
                        if !matches!(d, WindowInputDecision::PassToPhoenix) {
                            should_render_now = true;
                        }
                        d
                    } else {
                        WindowInputDecision::PassToPhoenix
                    }
                }
                WM_MOUSEWHEEL => {
                    if router.drawer_open
                        || router.picker_active
                        || router.studio_open
                        || !router.hit_rects.is_empty()
                    {
                        let (sx, sy) = unpack_xy(lparam);
                        let mut pt = POINT {
                            x: sx as i32,
                            y: sy as i32,
                        };
                        let (cx, cy) = if unsafe { ScreenToClient(hwnd, &mut pt) }.as_bool() {
                            (pt.x as f32, pt.y as f32)
                        } else {
                            (sx, sy)
                        };
                        let (_, _, _, mods) = current_win32_modifiers();
                        let delta = ((wparam.0 >> 16) & 0xFFFF) as u16 as i16;
                        let d = router.route_mouse_wheel(cx, cy, delta, mods);
                        if !matches!(d, WindowInputDecision::PassToPhoenix) {
                            should_render_now = true;
                        }
                        d
                    } else {
                        WindowInputDecision::PassToPhoenix
                    }
                }
                WM_MOUSELEAVE => {
                    if router.pointer_in_overlay {
                        router.route_mouse_leave();
                        should_render_now = true;
                    }
                    WindowInputDecision::PassToPhoenix
                }
                _ => WindowInputDecision::PassToPhoenix,
            }
        };

        match decision {
            WindowInputDecision::ConsumeByOverlay {
                synthesize_phoenix_leave,
            }
            | WindowInputDecision::ConsumeByStudio {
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
                            if crate::native_settings::handle_settings_text_char(wparam.0 as u32) {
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
                if matches!(
                    msg,
                    WM_MOUSEMOVE | WM_MOUSELEAVE | WM_LBUTTONDOWN | WM_LBUTTONDBLCLK | WM_LBUTTONUP
                ) {
                    let refresh_dpi = matches!(msg, WM_LBUTTONDOWN | WM_LBUTTONDBLCLK);
                    let scale = cached_or_query_dpi_scale(hwnd, refresh_dpi);
                    if handle_native_pointer_message(hwnd, msg, wparam, lparam, scale) {
                        return LRESULT(0);
                    }
                }
                if should_render_now {
                    request_overlay_redraw(hwnd);
                }
            }
        }
    }

    unsafe { CallWindowProcW(orig, hwnd, msg, wparam, lparam) }
}
