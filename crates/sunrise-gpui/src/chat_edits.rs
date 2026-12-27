use parking_lot::Mutex;
use std::cell::RefCell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
use sunrise_abi::{
    LocatorTable, OFF_APP_ENTITIES, OFF_CHAT_BOX_TEXT, OFF_CHAT_STATE, OFF_CHAT_STATE_EDIT,
    RVA_APP_ENTITY, RVA_EDIT_HAS_BLANK, RVA_EDIT_PLAN, RVA_EDIT_SAVE,
};

use crate::ffi_guard::{checked_read_at, is_valid_user_addr, is_valid_user_ptr};
use crate::slash_commands::{
    FnAppEntity, StaticStr, TypedCommand, ViewContext, hand_to_plugins, hold_text,
    is_holding_messages, wants_messages,
};

const CHAT_WITH_CHANNEL: u32 = 1;

pub type FnSaveEdit = unsafe extern "C" fn(
    chat: *mut c_void,
    window: *mut c_void,
    cx: *mut ViewContext,
) -> u64;
pub type FnPlanEdit = unsafe extern "C" fn(
    answer: *mut c_void,
    store: *mut c_void,
    channel_id: u64,
    message_id: u64,
    text: *const u8,
    text_len: usize,
) -> *mut c_void;
type FnHasBlank = unsafe extern "C" fn(
    message_box: *const c_void,
    window: *mut c_void,
    app: *mut c_void,
) -> u8;

#[derive(Clone, Copy)]
struct Bindings {
    entity: FnAppEntity,
    has_blank: FnHasBlank,
    entities_off: usize,
    text_off: usize,
    state_off: usize,
    edit_off: usize,
}

static BINDINGS: Mutex<Option<Bindings>> = Mutex::new(None);
static ORIG_SAVE: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_PLAN: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ARE_BOTH_HOOKED: AtomicBool = AtomicBool::new(false);

struct Saving {
    message_id: u64,
    content: String,
    is_done: bool,
}

struct SavingGuard {
    outer: Option<Saving>,
    active: bool,
}

impl SavingGuard {
    fn enter(saving: Saving) -> Self {
        let outer = SAVING.replace(Some(saving));
        Self {
            outer,
            active: true,
        }
    }

    fn finish(mut self) -> bool {
        self.active = false;
        SAVING
            .replace(self.outer.take())
            .is_some_and(|saving| saving.is_done)
    }
}

impl Drop for SavingGuard {
    fn drop(&mut self) {
        if self.active {
            SAVING.replace(self.outer.take());
        }
    }
}

thread_local! {
    static SAVING: RefCell<Option<Saving>> = const { RefCell::new(None) };
}

pub fn save_edit_hook_target() -> *const c_void {
    sunrise_save_edit_detour as *const c_void
}

pub fn plan_edit_hook_target() -> *const c_void {
    sunrise_plan_edit_detour as *const c_void
}

pub fn install_save_edit_orig_ptr(orig: *mut c_void) {
    ORIG_SAVE.store(orig, Ordering::Release);
}

pub fn install_plan_edit_orig_ptr(orig: *mut c_void) {
    ORIG_PLAN.store(orig, Ordering::Release);
}

pub fn set_chat_edits_hooked(are_both_hooked: bool) {
    ARE_BOTH_HOOKED.store(are_both_hooked, Ordering::Release);
}

fn bindings() -> Option<Bindings> {
    let bindings = *BINDINGS.lock();
    bindings.filter(|_| ARE_BOTH_HOOKED.load(Ordering::Acquire))
}

pub fn is_chat_edits_hook_installed() -> bool {
    bindings().is_some()
}

pub fn install_chat_edits_from_locators(
    module_base: usize,
    locators: &LocatorTable,
    wrap: impl Fn(usize) -> usize,
) -> bool {
    let function = |key: &str| {
        locators
            .rva(key)
            .filter(|rva| *rva > 0)
            .map(|rva| wrap(module_base.saturating_add(rva as usize)))
    };
    let find = || {
        locators.rva(RVA_EDIT_SAVE).and(locators.rva(RVA_EDIT_PLAN))?;
        let (entity, has_blank) = (function(RVA_APP_ENTITY)?, function(RVA_EDIT_HAS_BLANK)?);
        Some(Bindings {
            entity: unsafe { std::mem::transmute::<usize, FnAppEntity>(entity) },
            has_blank: unsafe { std::mem::transmute::<usize, FnHasBlank>(has_blank) },
            entities_off: locators.offset(OFF_APP_ENTITIES)?,
            text_off: locators.offset(OFF_CHAT_BOX_TEXT)?,
            state_off: locators.offset(OFF_CHAT_STATE)?,
            edit_off: locators.offset(OFF_CHAT_STATE_EDIT)?,
        })
    };
    let found = find();
    let is_found = found.is_some();
    *BINDINGS.lock() = found;
    is_found
}

struct Edit<'a> {
    channel_id: u64,
    message_id: u64,
    message_box: *const c_void,
    text: &'a str,
}

unsafe fn open_edit<'a>(bindings: Bindings, chat: *mut c_void, app: usize) -> Option<Edit<'a>> {
    if !is_valid_user_ptr(chat) || !is_valid_user_addr(app) {
        return None;
    }
    unsafe {
        let chat = chat as usize;
        if checked_read_at::<u32>(chat, 0)? != CHAT_WITH_CHANNEL {
            return None;
        }
        let state: usize = checked_read_at(chat, bindings.state_off)?;
        if !is_valid_user_addr(state) {
            return None;
        }
        let box_off = bindings.edit_off.checked_add(8)?;
        let [index, generation]: [u32; 2] = checked_read_at(state, box_off)?;
        if index == 0 {
            return None;
        }
        let entities_addr = app.checked_add(bindings.entities_off)?;
        if !is_valid_user_addr(entities_addr) {
            return None;
        }
        let message_box = (bindings.entity)(entities_addr as *mut c_void, index, generation);
        if !is_valid_user_ptr(message_box) {
            return None;
        }
        let text: StaticStr = checked_read_at(message_box as usize, bindings.text_off)?;
        let message_box_ref = state.checked_add(box_off)?;
        if !is_valid_user_addr(message_box_ref) {
            return None;
        }
        Some(Edit {
            channel_id: checked_read_at(chat, 8)?,
            message_id: checked_read_at(state, bindings.edit_off)?,
            message_box: message_box_ref as *const c_void,
            text: text.as_str()?,
        })
    }
}

pub unsafe extern "C" fn sunrise_save_edit_detour(
    chat: *mut c_void,
    window: *mut c_void,
    cx: *mut ViewContext,
) -> u64 {
    sunrise_abi::ffi_guard!(
        "sunrise_save_edit_detour",
        {
            let orig = ORIG_SAVE.load(Ordering::Acquire);
            if orig.is_null() {
                return 0;
            }
            let is_saving = SAVING.with_borrow(Option::is_some);
            if !is_saving && unsafe { take_edit(chat, window, cx) } {
                return 0;
            }
            let orig: FnSaveEdit = unsafe { std::mem::transmute(orig) };
            unsafe { orig(chat, window, cx) }
        },
        fallback => {
            let orig = ORIG_SAVE.load(Ordering::Acquire);
            if orig.is_null() {
                0
            } else {
                let orig: FnSaveEdit = unsafe { std::mem::transmute(orig) };
                unsafe { orig(chat, window, cx) }
            }
        }
    )
}

unsafe fn take_edit(chat: *mut c_void, window: *mut c_void, cx: *mut ViewContext) -> bool {
    let is_holding = is_holding_messages();
    if !is_holding && !wants_messages() {
        return false;
    }
    if !is_valid_user_ptr(cx) {
        return false;
    }
    unsafe {
        let Some(cx) = checked_read_at::<ViewContext>(cx as usize, 0) else {
            return false;
        };
        let Some(bindings) = bindings() else {
            return false;
        };
        let Some(edit) = open_edit(bindings, chat, cx.app()) else {
            return false;
        };
        let app = cx.app() as *mut c_void;
        if edit.text.trim().is_empty() || (bindings.has_blank)(edit.message_box, window, app) != 0 {
            return false;
        }
        if wants_messages() {
            let edited = Some(edit.message_id);
            hand_to_plugins(TypedCommand::typed(edit.text, edit.channel_id, window, 0, cx, edited));
        } else {
            hold_text(edit.text);
        }
        true
    }
}

pub(crate) unsafe fn save(
    chat: *mut c_void,
    window: *mut c_void,
    cx: *mut ViewContext,
    message_id: u64,
    text: &str,
    content: &str,
) -> bool {
    let orig = ORIG_SAVE.load(Ordering::Acquire);
    if orig.is_null() {
        return false;
    }
    if !is_valid_user_ptr(cx) {
        return false;
    }
    let Some(cx_val) = (unsafe { checked_read_at::<ViewContext>(cx as usize, 0) }) else {
        return false;
    };
    let Some(bindings) = bindings() else {
        return false;
    };
    let is_same = unsafe { open_edit(bindings, chat, cx_val.app()) }
        .is_some_and(|edit| edit.message_id == message_id && edit.text == text);
    if !is_same {
        return false;
    }
    if is_holding_messages() {
        hold_text(content);
        return true;
    }
    let guard = SavingGuard::enter(Saving {
        message_id,
        content: content.to_owned(),
        is_done: false,
    });
    type FnSaveEditUnwind = unsafe extern "C-unwind" fn(
        chat: *mut c_void,
        window: *mut c_void,
        cx: *mut ViewContext,
    ) -> u64;
    let orig: FnSaveEditUnwind = unsafe { std::mem::transmute(orig) };
    unsafe { orig(chat, window, cx) };
    guard.finish()
}

pub unsafe extern "C" fn sunrise_plan_edit_detour(
    answer: *mut c_void,
    store: *mut c_void,
    channel_id: u64,
    message_id: u64,
    text: *const u8,
    text_len: usize,
) -> *mut c_void {
    sunrise_abi::ffi_guard!(
        "sunrise_plan_edit_detour",
        {
            let orig = ORIG_PLAN.load(Ordering::Acquire);
            if orig.is_null() {
                return answer;
            }
            let orig: FnPlanEdit = unsafe { std::mem::transmute(orig) };
            let content = SAVING.with_borrow_mut(|saving| {
                let saving = saving.as_mut()?;
                let is_first = saving.message_id == message_id && !saving.is_done;
                saving.is_done |= is_first;
                is_first.then(|| saving.content.clone())
            });
            let (text, text_len) = match &content {
                Some(content) => (content.as_ptr(), content.len()),
                None => (text, text_len),
            };
            unsafe { orig(answer, store, channel_id, message_id, text, text_len) }
        },
        fallback => {
            let orig = ORIG_PLAN.load(Ordering::Acquire);
            if orig.is_null() {
                answer
            } else {
                let orig: FnPlanEdit = unsafe { std::mem::transmute(orig) };
                unsafe { orig(answer, store, channel_id, message_id, text, text_len) }
            }
        }
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::slash_commands::{CommandHost, hold_messages, held_messages, register_command_host};
    use crate::slash_commands::tests::{ONE_AT_A_TIME, install_orig_ptrs, view_context};
    use std::sync::Arc;
    use sunrise_abi::CommandDef;

    const WINDOW: *mut c_void = 0x8000 as *mut c_void;
    const CHANNEL: u64 = 200;
    const MESSAGE: u64 = 300;

    #[derive(Default)]
    struct Discord {
        text: String,
        has_blank: bool,
        saved: Vec<String>,
        saves: usize,
    }

    #[repr(C)]
    struct State {
        message_id: u64,
        message_box: [u32; 2],
    }

    #[repr(C)]
    struct Chat {
        has_channel: u32,
        channel_id: u64,
        state: *mut State,
    }

    thread_local! {
        static DISCORD: RefCell<Discord> = RefCell::new(Discord::default());
        static CHAT: *mut Chat = Box::leak(Box::new(Chat {
            has_channel: CHAT_WITH_CHANNEL,
            channel_id: CHANNEL,
            state: Box::leak(Box::new(State {
                message_id: MESSAGE,
                message_box: [8, 5],
            })),
        }));
    }

    fn chat() -> *mut c_void {
        CHAT.with(|chat| chat.cast())
    }

    fn state() -> &'static mut State {
        CHAT.with(|chat| unsafe { &mut *(**chat).state })
    }

    unsafe extern "C" fn discord_entity(
        _entities: *mut c_void,
        index: u32,
        generation: u32,
    ) -> *mut c_void {
        assert_eq!((index, generation), (8, 5));
        let text = DISCORD.with_borrow(|discord| discord.text.clone());
        let text = StaticStr::from(&*Box::leak(text.into_boxed_str()));
        Box::leak(Box::new(text)) as *mut StaticStr as *mut c_void
    }

    unsafe extern "C" fn discord_has_blank(
        message_box: *const c_void,
        window: *mut c_void,
        _app: *mut c_void,
    ) -> u8 {
        assert_eq!(unsafe { *(message_box as *const [u32; 2]) }, [8, 5]);
        assert_eq!(window, WINDOW);
        DISCORD.with_borrow(|discord| discord.has_blank.into())
    }

    unsafe extern "C" fn discord_save(
        _chat: *mut c_void,
        _window: *mut c_void,
        _cx: *mut ViewContext,
    ) -> u64 {
        let text = DISCORD.with_borrow_mut(|discord| {
            discord.saves += 1;
            discord.text.clone()
        });
        let id = state().message_id;
        let none = std::ptr::null_mut();
        unsafe { sunrise_plan_edit_detour(none, none, CHANNEL, id, text.as_ptr(), text.len()) };
        1
    }

    unsafe extern "C" fn discord_plan(
        answer: *mut c_void,
        _store: *mut c_void,
        channel_id: u64,
        message_id: u64,
        text: *const u8,
        text_len: usize,
    ) -> *mut c_void {
        assert_eq!((channel_id, message_id), (CHANNEL, state().message_id));
        let text = unsafe { std::slice::from_raw_parts(text, text_len) };
        let text = String::from_utf8(text.to_vec()).unwrap();
        DISCORD.with_borrow_mut(|discord| discord.saved.push(text));
        answer
    }

    #[derive(Default)]
    struct Plugins {
        messages: Mutex<Vec<TypedCommand>>,
    }

    impl CommandHost for Plugins {
        fn is_command(&self, _text: &str) -> bool {
            false
        }
        fn is_complete(&self, _text: &str) -> bool {
            true
        }
        fn run(&self, _command: TypedCommand) {}
        fn commands(&self) -> Vec<CommandDef> {
            Vec::new()
        }
        fn wants_messages(&self) -> bool {
            true
        }
        fn check_message(&self, message: TypedCommand) {
            self.messages.lock().push(message);
        }
    }

    fn start_discord(text: &str) -> Arc<Plugins> {
        install_orig_ptrs();
        install_save_edit_orig_ptr(discord_save as *mut c_void);
        install_plan_edit_orig_ptr(discord_plan as *mut c_void);
        *BINDINGS.lock() = Some(Bindings {
            entity: discord_entity,
            has_blank: discord_has_blank,
            entities_off: 0,
            text_off: 0,
            state_off: std::mem::offset_of!(Chat, state),
            edit_off: 0,
        });
        set_chat_edits_hooked(true);
        state().message_id = MESSAGE;
        DISCORD.set(Discord {
            text: text.to_owned(),
            ..Discord::default()
        });
        let plugins = Arc::new(Plugins::default());
        register_command_host(plugins.clone());
        plugins
    }

    fn press_enter() {
        unsafe { sunrise_save_edit_detour(chat(), WINDOW, &mut view_context()) };
    }

    fn finish(message: &TypedCommand, content: &str) -> bool {
        let (id, text) = (message.edited.unwrap(), &message.text);
        unsafe { save(chat(), WINDOW, &mut view_context(), id, text, content) }
    }

    fn saved() -> Vec<String> {
        DISCORD.with_borrow(|discord| discord.saved.clone())
    }

    #[test]
    fn an_edit_waits_for_the_plugins_and_is_saved_once() {
        let _lock = ONE_AT_A_TIME.lock();
        let plugins = start_discord("grüner Hund");
        press_enter();
        press_enter();
        let messages = plugins.messages.lock().clone();
        assert_eq!(messages.len(), 1);
        let edit = &messages[0];
        assert_eq!((edit.text.as_str(), edit.channel_id), ("grüner Hund", CHANNEL));
        assert_eq!(edit.edited, Some(MESSAGE));
        assert_eq!(saved(), Vec::<String>::new());

        assert!(finish(edit, "green dog"));
        assert_eq!(saved(), ["green dog"]);
        assert_eq!(plugins.messages.lock().len(), 1);
    }

    #[test]
    fn nothing_is_saved_if_the_edit_changed_meanwhile() {
        let _lock = ONE_AT_A_TIME.lock();
        let plugins = start_discord("one");
        press_enter();
        let edit = plugins.messages.lock().remove(0);
        DISCORD.with_borrow_mut(|discord| discord.text = "one more".to_owned());
        assert!(!finish(&edit, "eins"));
        DISCORD.with_borrow_mut(|discord| discord.text = "one".to_owned());
        state().message_id = MESSAGE + 1;
        assert!(!finish(&edit, "eins"));
        assert_eq!(DISCORD.with_borrow(|discord| discord.saves), 0);
    }

    #[test]
    fn discord_handles_what_is_not_a_new_text() {
        let _lock = ONE_AT_A_TIME.lock();
        let plugins = start_discord("  ");
        press_enter();
        DISCORD.with_borrow_mut(|discord| {
            discord.text = "to fill in".to_owned();
            discord.has_blank = true;
        });
        press_enter();
        DISCORD.with_borrow_mut(|discord| discord.has_blank = false);
        set_chat_edits_hooked(false);
        press_enter();
        assert!(plugins.messages.lock().is_empty());
        assert_eq!(saved(), ["  ", "to fill in", "to fill in"]);
    }

    #[test]
    fn edits_are_held_too() {
        let _lock = ONE_AT_A_TIME.lock();
        let plugins = start_discord("one");
        hold_messages(true);
        press_enter();
        let edit = plugins.messages.lock().remove(0);
        assert!(finish(&edit, "eins"));
        assert_eq!(held_messages(), ["eins"]);
        hold_messages(false);
        assert_eq!(saved(), Vec::<String>::new());
    }

    #[test]
    fn save_returns_false_when_orig_save_is_null() {
        let _lock = ONE_AT_A_TIME.lock();
        let _plugins = start_discord("hello");
        install_save_edit_orig_ptr(std::ptr::null_mut());

        let result = unsafe { save(chat(), WINDOW, &mut view_context(), MESSAGE, "hello", "world") };
        install_save_edit_orig_ptr(discord_save as *mut c_void);

        assert!(!result);
        assert_eq!(DISCORD.with_borrow(|discord| discord.saves), 0);
        assert_eq!(saved(), Vec::<String>::new());
    }

    #[test]
    fn save_and_take_edit_reject_null_and_low_address_host_pointers() {
        let _lock = ONE_AT_A_TIME.lock();
        let _plugins = start_discord("hello");
        let low_cx = 0x100 as *mut ViewContext;
        let low_chat = 0x100 as *mut c_void;
        let mut valid_cx = view_context();

        assert!(!unsafe {
            save(chat(), WINDOW, std::ptr::null_mut(), MESSAGE, "hello", "world")
        });
        assert!(!unsafe { save(chat(), WINDOW, low_cx, MESSAGE, "hello", "world") });
        assert!(!unsafe {
            save(std::ptr::null_mut(), WINDOW, &mut valid_cx, MESSAGE, "hello", "world")
        });
        assert!(!unsafe { save(low_chat, WINDOW, &mut valid_cx, MESSAGE, "hello", "world") });

        // Zeroed ViewContext has app == 0 (invalid user address).
        let mut zero_app_cx: ViewContext = unsafe { std::mem::zeroed() };
        assert!(!unsafe { save(chat(), WINDOW, &mut zero_app_cx, MESSAGE, "hello", "world") });

        // Chat with null or low-address state pointer.
        let mut bad_state_chat = Chat {
            has_channel: CHAT_WITH_CHANNEL,
            channel_id: CHANNEL,
            state: std::ptr::null_mut(),
        };
        assert!(!unsafe {
            save(
                (&raw mut bad_state_chat).cast(),
                WINDOW,
                &mut valid_cx,
                MESSAGE,
                "hello",
                "world",
            )
        });
        bad_state_chat.state = 0x100 as *mut State;
        assert!(!unsafe {
            save(
                (&raw mut bad_state_chat).cast(),
                WINDOW,
                &mut valid_cx,
                MESSAGE,
                "hello",
                "world",
            )
        });

        // take_edit must also reject null and low-address cx/chat pointers.
        assert!(!unsafe { take_edit(chat(), WINDOW, std::ptr::null_mut()) });
        assert!(!unsafe { take_edit(chat(), WINDOW, low_cx) });
        assert!(!unsafe { take_edit(std::ptr::null_mut(), WINDOW, &mut valid_cx) });
        assert!(!unsafe { take_edit(low_chat, WINDOW, &mut valid_cx) });
        assert!(!unsafe { take_edit(chat(), WINDOW, &mut zero_app_cx) });

        // Entity callback returning a low-address message_box pointer.
        unsafe extern "C" fn low_entity(
            _entities: *mut c_void,
            _index: u32,
            _generation: u32,
        ) -> *mut c_void {
            0x100 as *mut c_void
        }
        if let Some(bindings) = BINDINGS.lock().as_mut() {
            bindings.entity = low_entity;
        }
        assert!(!unsafe { save(chat(), WINDOW, &mut valid_cx, MESSAGE, "hello", "world") });
        assert!(!unsafe { take_edit(chat(), WINDOW, &mut valid_cx) });
        assert_eq!(DISCORD.with_borrow(|discord| discord.saves), 0);
    }

    #[test]
    fn save_restores_saving_guard_on_panic_unwind() {
        let _lock = ONE_AT_A_TIME.lock();
        let plugins = start_discord("hello");

        unsafe extern "C-unwind" fn panicking_save(
            _chat: *mut c_void,
            _window: *mut c_void,
            _cx: *mut ViewContext,
        ) -> u64 {
            assert!(SAVING.with_borrow(Option::is_some));
            panic!("simulated host save unwind");
        }

        install_save_edit_orig_ptr(panicking_save as *mut c_void);
        let unwind = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
            save(chat(), WINDOW, &mut view_context(), MESSAGE, "hello", "updated")
        }));
        install_save_edit_orig_ptr(discord_save as *mut c_void);

        assert!(unwind.is_err());
        assert!(
            SAVING.with_borrow(Option::is_none),
            "SavingGuard must restore SAVING to None on panic unwind"
        );

        // Subsequent edits must still be intercepted normally.
        press_enter();
        let messages = plugins.messages.lock().clone();
        assert_eq!(messages.len(), 1);
        assert!(finish(&messages[0], "recovered"));
        assert_eq!(saved(), ["recovered"]);
    }
}
