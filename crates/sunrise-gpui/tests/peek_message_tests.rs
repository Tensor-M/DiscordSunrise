use parking_lot::Mutex;
use std::ffi::c_void;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use sunrise_abi::Shortcut;
use sunrise_gpui::keybinds::{Keybind, set_keybinds};
use sunrise_gpui::wndproc::*;
use windows::Win32::Foundation::{BOOL, HWND, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::*;

static CALLS: AtomicUsize = AtomicUsize::new(0);
unsafe extern "system" fn peek(
    msg: *mut MSG,
    _: HWND,
    _: u32,
    _: u32,
    _: PEEK_MESSAGE_REMOVE_TYPE,
) -> BOOL {
    let n = CALLS.fetch_add(1, Ordering::SeqCst);
    unsafe {
        (*msg).message = WM_KEYDOWN;
        (*msg).wParam = WPARAM([0x75, 0x41][n.min(1)])
    };
    BOOL(1)
}

#[test]
fn a_panicking_shortcut_takes_only_one_message_from_the_queue() {
    register_global_input_router(Arc::new(Mutex::new(InputRouter::new())));
    sunrise_gpui::interaction::register_owned_ui_event_sink(|_| panic!("sunrise's sink panicked"));
    set_keybinds(vec![Keybind {
        plugin_id: "p".into(),
        handler_id: 1,
        shortcut: Shortcut {
            ctrl: false,
            shift: false,
            alt: false,
            key: 0x75,
        },
    }]);
    install_peek_message_orig_ptr(peek as *mut c_void);
    let mut msg = MSG::default();
    let got = unsafe { sunrise_peek_message_w(&mut msg, HWND::default(), 0, 0, PM_REMOVE) };
    assert!(got.as_bool());
    assert_eq!(
        CALLS.load(Ordering::SeqCst),
        1,
        "the first message was lost, key now {:#x}",
        msg.wParam.0
    );
}
