use parking_lot::Mutex;
use serde_json::json;
use std::ffi::c_void;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicPtr, Ordering};
use sunrise_abi::{
    HandlerId, LocatorTable, OFF_MENU_TRANSLATE_MESSAGE, OFF_MESSAGE_TEXT_LEN, UiEvent,
};

use crate::ffi_guard::{bounded_raw_slice, checked_read_at, is_valid_user_ptr};
use crate::interaction::emit_owned_ui_event;

pub type FnCanTranslate =
    unsafe extern "C" fn(translations: *mut c_void, message: *const c_void) -> u8;
pub type FnMenuTranslateClick =
    unsafe extern "C" fn(click: *const c_void, to: *const Language, cx: usize, rest: usize) -> usize;

const MAX_CODE_LEN: usize = 16;

#[repr(C)]
pub struct Language {
    code: *const u8,
    code_len: usize,
    name: *const u8,
    name_len: usize,
}

#[derive(Clone, Copy)]
struct Offsets {
    text_len: usize,
    clicked_message: usize,
}

static OFFSETS: OnceLock<Offsets> = OnceLock::new();
static ORIG_CAN_TRANSLATE: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_CLICK: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static OWNER: Mutex<Option<(String, HandlerId)>> = Mutex::new(None);

pub fn can_translate_hook_target() -> *const c_void {
    sunrise_can_translate_detour as *const c_void
}

pub fn install_can_translate_orig_ptr(orig: *mut c_void) {
    ORIG_CAN_TRANSLATE.store(orig, Ordering::Release);
}

pub fn menu_translate_click_hook_target() -> *const c_void {
    sunrise_menu_translate_click_detour as *const c_void
}

pub fn install_menu_translate_click_orig_ptr(orig: *mut c_void) {
    ORIG_CLICK.store(orig, Ordering::Release);
}

pub fn install_menu_translate_from_locators(locators: &LocatorTable) {
    if let (Some(text_len), Some(clicked_message)) = (
        locators.offset(OFF_MESSAGE_TEXT_LEN),
        locators.offset(OFF_MENU_TRANSLATE_MESSAGE),
    ) {
        let _ = OFFSETS.set(Offsets { text_len, clicked_message });
    }
}

pub fn is_menu_translate_hook_installed() -> bool {
    OFFSETS.get().is_some()
        && [&ORIG_CAN_TRANSLATE, &ORIG_CLICK]
            .iter()
            .all(|orig| !orig.load(Ordering::Acquire).is_null())
}

pub fn show_menu_translate(plugin_id: &str, handler_id: HandlerId) -> Result<(), String> {
    let mut owner = OWNER.lock();
    if let Some((existing, _)) = owner.as_ref()
        && existing != plugin_id
    {
        return Err(format!("menu translate handler is already owned by plugin '{existing}'"));
    }
    *owner = Some((plugin_id.to_owned(), handler_id));
    Ok(())
}

pub fn hide_menu_translate(plugin_id: &str, handler_id: Option<HandlerId>) {
    OWNER.lock().take_if(|(owner, handler)| {
        owner == plugin_id && handler_id.is_none_or(|handler_id| *handler == handler_id)
    });
}

unsafe fn language_code<'a>(to: *const Language) -> Option<&'a str> {
    if !is_valid_user_ptr(to) {
        return None;
    }
    let to = unsafe { to.as_ref() }?;
    let bytes = unsafe { bounded_raw_slice(to.code, to.code_len, MAX_CODE_LEN) }?;
    std::str::from_utf8(bytes).ok()
}

pub unsafe extern "C" fn sunrise_can_translate_detour(
    translations: *mut c_void,
    message: *const c_void,
) -> u8 {
    let ask_discord = || {
        let orig = ORIG_CAN_TRANSLATE.load(Ordering::Acquire);
        if orig.is_null() {
            return 0;
        }
        let orig: FnCanTranslate = unsafe { std::mem::transmute(orig) };
        unsafe { orig(translations, message) }
    };
    sunrise_abi::ffi_guard!(
        "sunrise_can_translate_detour",
        {
            match OFFSETS.get().filter(|_| OWNER.lock().is_some()) {
                Some(offsets) => {
                    match unsafe { checked_read_at::<usize>(message as usize, offsets.text_len) } {
                        Some(len) => u8::from(len > 0),
                        None => 0,
                    }
                }
                None => ask_discord(),
            }
        },
        fallback => 0
    )
}

pub unsafe extern "C" fn sunrise_menu_translate_click_detour(
    click: *const c_void,
    to: *const Language,
    cx: usize,
    rest: usize,
) -> usize {
    sunrise_abi::ffi_guard!(
        "sunrise_menu_translate_click_detour",
        {
            let owner = OWNER.lock().clone();
            if let (Some((plugin_id, handler_id)), Some(offsets)) = (owner, OFFSETS.get()) {
                let Some(message) =
                    (unsafe { checked_read_at::<u64>(click as usize, offsets.clicked_message) })
                else {
                    return 0;
                };
                let to = unsafe { language_code(to) };
                let clicked = json!({ "id": message.to_string(), "language": to });
                let event = UiEvent::Submit(clicked.to_string());
                emit_owned_ui_event(Some(&plugin_id), handler_id, None, None, event);
                return 0;
            }
            let orig = ORIG_CLICK.load(Ordering::Acquire);
            if orig.is_null() {
                return 0;
            }
            let orig: FnMenuTranslateClick = unsafe { std::mem::transmute(orig) };
            unsafe { orig(click, to, cx, rest) }
        },
        fallback => 0
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interaction::register_owned_ui_event_sink;

    const PLUGIN: &str = "menu-translate-test";
    static TEST_LOCK: Mutex<()> = Mutex::new(());
    static SENT: Mutex<Vec<(HandlerId, UiEvent)>> = Mutex::new(Vec::new());
    static DISCORDS_CLICKS: Mutex<usize> = Mutex::new(0);

    #[repr(C)]
    struct Message {
        _text: usize,
        text_len: usize,
    }

    unsafe extern "C" fn discord_cannot(_: *mut c_void, _: *const c_void) -> u8 {
        0
    }

    unsafe extern "C" fn discords_click(
        _: *const c_void,
        _: *const Language,
        _: usize,
        _: usize,
    ) -> usize {
        *DISCORDS_CLICKS.lock() += 1;
        7
    }

    fn is_in_menu(text_len: usize) -> bool {
        let message = Message { _text: 0, text_len };
        let message = (&raw const message).cast();
        unsafe { sunrise_can_translate_detour(std::ptr::null_mut(), message) == 1 }
    }

    #[test]
    fn a_plugin_can_have_the_item_that_discord_hides() {
        let _guard = TEST_LOCK.lock();
        *OWNER.lock() = None;
        let mut locators = LocatorTable::default();
        for (key, off) in [(OFF_MESSAGE_TEXT_LEN, 8), (OFF_MENU_TRANSLATE_MESSAGE, 0x18)] {
            locators.struct_offsets.insert(key.to_owned(), off);
        }
        assert!(!is_menu_translate_hook_installed());
        install_menu_translate_from_locators(&locators);
        install_can_translate_orig_ptr(discord_cannot as *mut c_void);
        install_menu_translate_click_orig_ptr(discords_click as *mut c_void);
        assert!(is_menu_translate_hook_installed());
        register_owned_ui_event_sink(|event| {
            if event.plugin_id == PLUGIN {
                SENT.lock().push((event.handler_id, event.event));
            }
        });
        let click = [0u64, 0, 0, 1_300_000_000_000_000_300];
        let (code, name) = ("es-419", "Español, LATAM");
        let spanish = Language {
            code: code.as_ptr(),
            code_len: code.len(),
            name: name.as_ptr(),
            name_len: name.len(),
        };
        let no_language =
            Language { code: std::ptr::null(), code_len: 0, name: std::ptr::null(), name_len: 0 };
        let press = |to: &Language| unsafe {
            sunrise_menu_translate_click_detour(click.as_ptr().cast(), to, 0, 0)
        };

        assert!(!is_in_menu(5));
        assert_eq!(press(&no_language), 7);
        assert!(show_menu_translate(PLUGIN, 3).is_ok());
        assert!(is_in_menu(5));
        assert!(!is_in_menu(0));

        // Null and below-minimum pointers must be rejected safely without reading memory.
        assert_eq!(
            unsafe { sunrise_can_translate_detour(std::ptr::null_mut(), std::ptr::null()) },
            0
        );
        assert_eq!(
            unsafe { sunrise_can_translate_detour(std::ptr::null_mut(), 0x100 as *const c_void) },
            0
        );
        assert_eq!(
            unsafe { sunrise_menu_translate_click_detour(std::ptr::null(), &spanish, 0, 0) },
            0
        );
        assert_eq!(
            unsafe {
                sunrise_menu_translate_click_detour(0x100 as *const c_void, &spanish, 0, 0)
            },
            0
        );
        assert!(SENT.lock().is_empty());

        press(&no_language);
        press(&spanish);
        let sent = [
            r#"{"id":"1300000000000000300","language":null}"#,
            r#"{"id":"1300000000000000300","language":"es-419"}"#,
        ];
        let sent = sent.map(|clicked| (3, UiEvent::Submit(clicked.to_owned())));
        assert_eq!(std::mem::take(&mut *SENT.lock()), sent);
        assert_eq!(*DISCORDS_CLICKS.lock(), 1);

        hide_menu_translate("another", None);
        hide_menu_translate(PLUGIN, Some(2));
        assert!(is_in_menu(5));
        hide_menu_translate(PLUGIN, None);
        assert!(!is_in_menu(5));
        press(&spanish);
        assert_eq!(*DISCORDS_CLICKS.lock(), 2);
        assert!(SENT.lock().is_empty());
    }

    #[test]
    fn another_plugin_cannot_hijack_the_menu_translate_slot() {
        let _guard = TEST_LOCK.lock();
        *OWNER.lock() = None;
        let mut locators = LocatorTable::default();
        for (key, off) in [(OFF_MESSAGE_TEXT_LEN, 8), (OFF_MENU_TRANSLATE_MESSAGE, 0x18)] {
            locators.struct_offsets.insert(key.to_owned(), off);
        }
        install_menu_translate_from_locators(&locators);

        const PLUGIN_A: &str = "menu-translate-owner-a";
        const PLUGIN_B: &str = "menu-translate-owner-b";
        static CONTENTION_SENT: Mutex<Vec<(String, HandlerId, UiEvent)>> = Mutex::new(Vec::new());
        register_owned_ui_event_sink(|event| {
            if event.plugin_id == PLUGIN_A || event.plugin_id == PLUGIN_B {
                CONTENTION_SENT.lock().push((event.plugin_id, event.handler_id, event.event));
            }
        });

        let click = [0u64, 0, 0, 1_300_000_000_000_000_400];
        let (code, name) = ("fr", "Français");
        let french = Language {
            code: code.as_ptr(),
            code_len: code.len(),
            name: name.as_ptr(),
            name_len: name.len(),
        };
        let press = || unsafe {
            sunrise_menu_translate_click_detour(click.as_ptr().cast(), &french, 0, 0)
        };
        let expected_event =
            UiEvent::Submit(r#"{"id":"1300000000000000400","language":"fr"}"#.to_owned());

        assert!(show_menu_translate(PLUGIN_A, 10).is_ok());
        // Same owning plugin can update its handler_id idempotently.
        assert!(show_menu_translate(PLUGIN_A, 11).is_ok());
        assert_eq!(OWNER.lock().as_ref(), Some(&(PLUGIN_A.to_owned(), 11)));

        // Another plugin must be rejected and cannot overwrite OWNER or intercept clicks.
        let err = show_menu_translate(PLUGIN_B, 20).unwrap_err();
        assert!(err.contains(PLUGIN_A), "unexpected error: {err}");
        assert_eq!(OWNER.lock().as_ref(), Some(&(PLUGIN_A.to_owned(), 11)));

        press();
        assert_eq!(
            std::mem::take(&mut *CONTENTION_SENT.lock()),
            [(PLUGIN_A.to_owned(), 11, expected_event.clone())]
        );

        // Non-owner hide must not release the slot.
        hide_menu_translate(PLUGIN_B, None);
        assert_eq!(OWNER.lock().as_ref(), Some(&(PLUGIN_A.to_owned(), 11)));

        // Owner hide releases the slot so Plugin B can claim it afterward.
        hide_menu_translate(PLUGIN_A, Some(11));
        assert!(OWNER.lock().is_none());
        assert!(show_menu_translate(PLUGIN_B, 20).is_ok());
        assert_eq!(OWNER.lock().as_ref(), Some(&(PLUGIN_B.to_owned(), 20)));

        press();
        assert_eq!(
            std::mem::take(&mut *CONTENTION_SENT.lock()),
            [(PLUGIN_B.to_owned(), 20, expected_event)]
        );

        hide_menu_translate(PLUGIN_B, None);
        assert!(OWNER.lock().is_none());
    }
}
