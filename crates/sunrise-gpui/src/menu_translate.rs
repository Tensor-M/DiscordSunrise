use parking_lot::Mutex;
use serde_json::json;
use std::ffi::c_void;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicPtr, Ordering};
use sunrise_abi::{
    HandlerId, LocatorTable, OFF_MENU_TRANSLATE_MESSAGE, OFF_MESSAGE_TEXT_LEN, UiEvent,
};

use crate::interaction::emit_owned_ui_event;
use crate::redraw::read_at;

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

pub fn show_menu_translate(plugin_id: &str, handler_id: HandlerId) {
    *OWNER.lock() = Some((plugin_id.to_owned(), handler_id));
}

pub fn hide_menu_translate(plugin_id: &str, handler_id: Option<HandlerId>) {
    OWNER.lock().take_if(|(owner, handler)| {
        owner == plugin_id && handler_id.is_none_or(|handler_id| *handler == handler_id)
    });
}

unsafe fn language_code<'a>(to: *const Language) -> Option<&'a str> {
    let to = unsafe { to.as_ref() }?;
    if to.code.is_null() || to.code_len > MAX_CODE_LEN {
        return None;
    }
    std::str::from_utf8(unsafe { std::slice::from_raw_parts(to.code, to.code_len) }).ok()
}

pub unsafe extern "C" fn sunrise_can_translate_detour(
    translations: *mut c_void,
    message: *const c_void,
) -> u8 {
    sunrise_abi::ffi_guard!(
        "sunrise_can_translate_detour",
        {
            let ask_discord = || {
                let orig = ORIG_CAN_TRANSLATE.load(Ordering::Acquire);
                if orig.is_null() {
                    return 0;
                }
                let orig: FnCanTranslate = unsafe { std::mem::transmute(orig) };
                unsafe { orig(translations, message) }
            };
            match OFFSETS.get().filter(|_| OWNER.lock().is_some()) {
                Some(offsets) => {
                    let len: usize = unsafe { read_at(message as usize, offsets.text_len) };
                    u8::from(len > 0)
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
                let message: u64 = unsafe { read_at(click as usize, offsets.clicked_message) };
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
        show_menu_translate(PLUGIN, 3);
        assert!(is_in_menu(5));
        assert!(!is_in_menu(0));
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
}
