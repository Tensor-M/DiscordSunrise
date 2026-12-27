use parking_lot::Mutex;
use std::cell::Cell;
use std::ffi::c_void;
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicPtr, Ordering};
use std::time::Duration;
use sunrise_abi::{
    LocatorTable, OFF_APP_ENTITIES, OFF_CHAT_FOCUS_MESSAGE, OFF_CHAT_ITEMS, OFF_CHAT_STATE,
    OFF_CHAT_STATE_REPLY, OFF_ITEM_ID, OFF_ITEM_LIST, OFF_ITEM_MESSAGE, OFF_MESSAGE_FLAGS,
    OFF_MESSAGE_TYPE, RVA_APP_ENTITY, RVA_CHAT_IN_SLOT, RVA_EDIT_LAST_ACTION,
    RVA_ESCAPE_CHANNELS_ACTION, RVA_LAYER_OPEN, RVA_MESSAGE_ACTION, RVA_REPLY_CANCEL,
    RVA_REPLY_JUMP, RVA_WINDOW_DISPATCH_ACTION, RVA_WORKSPACE_CHATS, ReplyMove, ReplyTo,
};

use crate::ffi_guard::{checked_read_at, is_valid_user_addr, is_valid_user_ptr};
use crate::redraw::{AppUpdateBindings, with_app_update};
use crate::wndproc::{post_ui_thread_task, post_ui_thread_task_after, subclassed_hwnd};

const RETRY_INTERVAL: Duration = Duration::from_millis(20);
const MAX_RETRIES: u32 = 10;
const MAX_ITEMS: usize = 1 << 16;
const ARC_HEADER: usize = 0x10;
const EMPTY_BOX: usize = 1;
const REPLY_ACTION: u8 = 0;
const ONLY_YOU_CAN_SEE_THIS: u8 = 0x40;
const REPLYABLE_TYPES: [u8; 10] = [0, 7, 19, 20, 23, 24, 25, 45, 46, 69];

pub type FnEditLast = unsafe extern "C" fn(
    listener: *mut c_void,
    chat: *mut c_void,
    window: *mut c_void,
    cx: *mut c_void,
);
pub type FnEscapeChannels =
    unsafe extern "C" fn(workspace: *mut c_void, window: *mut c_void, cx: *mut c_void);
pub type FnScroll =
    unsafe extern "C" fn(chat: *mut c_void, window: *mut c_void, cx: *mut c_void, extra: usize);
type FnDispatchAction =
    unsafe extern "C" fn(window: *mut c_void, action: usize, vtable: usize, app: *mut c_void);
type FnMessageAction =
    unsafe extern "C" fn(chat: *const [*mut c_void; 3], action: u8, message_id: u64, no_ping: u8);
type FnLayerOpen = unsafe extern "C" fn(window: *mut c_void, app: *mut c_void) -> u8;
type FnReplyBar = unsafe extern "C" fn(chat: *mut c_void, cx: *mut c_void);
type FnWorkspaceChats = unsafe extern "C" fn(workspace: *mut c_void) -> *const c_void;
type FnChatInSlot = unsafe extern "C" fn(slot: *const c_void) -> *const ChatHandle;
type FnAppEntity =
    unsafe extern "C" fn(entities: *mut c_void, index: u32, generation: u32) -> *mut c_void;

#[repr(C)]
#[derive(Clone, Copy)]
struct ChatHandle {
    index: u32,
    generation: u32,
    counts: usize,
    entity_type: [u64; 2],
}

#[repr(C)]
struct ChatContext {
    app: *mut c_void,
    chat: ChatHandle,
}

#[derive(Clone, Copy)]
struct Bindings {
    app: AppUpdateBindings,
    entity: FnAppEntity,
    dispatch_action: FnDispatchAction,
    message_action: FnMessageAction,
    layer_open: FnLayerOpen,
    cancel_reply: FnReplyBar,
    jump_to_reply: FnReplyBar,
    workspace_chats: FnWorkspaceChats,
    chat_in_slot: FnChatInSlot,
    edit_last_action: usize,
    escape_action: usize,
    entities_off: usize,
    items_off: usize,
    list_off: usize,
    id_off: usize,
    message_off: usize,
    state_off: usize,
    reply_off: usize,
    type_off: usize,
    flags_off: usize,
    focus_off: usize,
}

static BINDINGS: Mutex<Option<Bindings>> = Mutex::new(None);
static ORIG_EDIT_LAST: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_ESCAPE_CHANNELS: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_SCROLL: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

thread_local! {
    static MOVING: Cell<Option<ReplyMove>> = const { Cell::new(None) };
    static SCROLLING_CHAT: Cell<Option<NonZeroUsize>> = const { Cell::new(None) };
}

static IS_SKIPPED: Mutex<Option<fn(u64) -> bool>> = Mutex::new(None);

pub fn skip_messages(is_skipped: fn(u64) -> bool) {
    *IS_SKIPPED.lock() = Some(is_skipped);
}

fn is_skipped(id: u64) -> bool {
    let is_skipped = *IS_SKIPPED.lock();
    is_skipped.is_some_and(|is_skipped| is_skipped(id))
}

pub fn edit_last_hook_target() -> *const c_void {
    sunrise_edit_last_detour as *const c_void
}

pub fn install_edit_last_orig_ptr(orig: *mut c_void) {
    ORIG_EDIT_LAST.store(orig, Ordering::Release);
}

pub fn escape_channels_hook_target() -> *const c_void {
    sunrise_escape_channels_detour as *const c_void
}

pub fn install_escape_channels_orig_ptr(orig: *mut c_void) {
    ORIG_ESCAPE_CHANNELS.store(orig, Ordering::Release);
}

pub fn scroll_hook_target() -> *const c_void {
    sunrise_scroll_detour as *const c_void
}

pub fn install_scroll_orig_ptr(orig: *mut c_void) {
    ORIG_SCROLL.store(orig, Ordering::Release);
}

pub fn is_chat_reply_hook_installed() -> bool {
    BINDINGS.lock().is_some()
        && !ORIG_EDIT_LAST.load(Ordering::Acquire).is_null()
        && !ORIG_ESCAPE_CHANNELS.load(Ordering::Acquire).is_null()
        && !ORIG_SCROLL.load(Ordering::Acquire).is_null()
}

pub fn install_chat_reply_from_locators(
    module_base: usize,
    locators: &LocatorTable,
    wrap: impl Fn(usize) -> usize,
) -> bool {
    let bindings = find_bindings(module_base, locators, wrap);
    let is_found = bindings.is_some();
    *BINDINGS.lock() = bindings;
    is_found
}

fn find_bindings(
    module_base: usize,
    locators: &LocatorTable,
    wrap: impl Fn(usize) -> usize,
) -> Option<Bindings> {
    let address = |key: &str| {
        locators
            .rva(key)
            .filter(|rva| *rva > 0)
            .map(|rva| module_base.saturating_add(rva as usize))
    };
    let function = |key: &str| address(key).map(&wrap);
    let entity = function(RVA_APP_ENTITY)?;
    let dispatch_action = function(RVA_WINDOW_DISPATCH_ACTION)?;
    let message_action = function(RVA_MESSAGE_ACTION)?;
    let layer_open = function(RVA_LAYER_OPEN)?;
    let cancel_reply = function(RVA_REPLY_CANCEL)?;
    let jump_to_reply = function(RVA_REPLY_JUMP)?;
    let workspace_chats = function(RVA_WORKSPACE_CHATS)?;
    let chat_in_slot = function(RVA_CHAT_IN_SLOT)?;
    Some(Bindings {
        app: AppUpdateBindings::from_locators(module_base, locators, &wrap)?,
        entity: unsafe { std::mem::transmute::<usize, FnAppEntity>(entity) },
        dispatch_action: unsafe { std::mem::transmute::<usize, FnDispatchAction>(dispatch_action) },
        message_action: unsafe { std::mem::transmute::<usize, FnMessageAction>(message_action) },
        layer_open: unsafe { std::mem::transmute::<usize, FnLayerOpen>(layer_open) },
        cancel_reply: unsafe { std::mem::transmute::<usize, FnReplyBar>(cancel_reply) },
        jump_to_reply: unsafe { std::mem::transmute::<usize, FnReplyBar>(jump_to_reply) },
        workspace_chats: unsafe { std::mem::transmute::<usize, FnWorkspaceChats>(workspace_chats) },
        chat_in_slot: unsafe { std::mem::transmute::<usize, FnChatInSlot>(chat_in_slot) },
        edit_last_action: address(RVA_EDIT_LAST_ACTION)?,
        escape_action: address(RVA_ESCAPE_CHANNELS_ACTION)?,
        entities_off: locators.offset(OFF_APP_ENTITIES)?,
        items_off: locators.offset(OFF_CHAT_ITEMS)?,
        list_off: locators.offset(OFF_ITEM_LIST)?,
        id_off: locators.offset(OFF_ITEM_ID)?,
        message_off: locators.offset(OFF_ITEM_MESSAGE)?,
        state_off: locators.offset(OFF_CHAT_STATE)?,
        reply_off: locators.offset(OFF_CHAT_STATE_REPLY)?,
        type_off: locators.offset(OFF_MESSAGE_TYPE)?,
        flags_off: locators.offset(OFF_MESSAGE_FLAGS)?,
        focus_off: locators.offset(OFF_CHAT_FOCUS_MESSAGE)?,
    })
}

pub fn move_reply(reply: ReplyMove) -> bool {
    match subclassed_hwnd().filter(|_| is_chat_reply_hook_installed()) {
        Some(hwnd) => post_ui_thread_task(hwnd, move |_| move_or_retry(reply, MAX_RETRIES)),
        None => false,
    }
}

fn move_or_retry(reply: ReplyMove, retries: u32) {
    let bindings = *BINDINGS.lock();
    let Some(bindings) = bindings else {
        return;
    };
    let try_action = |action: usize| {
        MOVING.set(Some(reply));
        let is_done = with_app_update(bindings.app, |window, app| unsafe {
            (bindings.dispatch_action)(window, EMPTY_BOX, action, app);
        });
        (is_done, MOVING.take().is_none())
    };
    let is_done = match try_action(bindings.edit_last_action) {
        (true, false) => try_action(bindings.escape_action).0,
        (is_done, _) => is_done,
    };
    if let Some(hwnd) = subclassed_hwnd().filter(|_| !is_done && retries > 0) {
        post_ui_thread_task_after(hwnd, RETRY_INTERVAL, move |_| {
            move_or_retry(reply, retries - 1)
        });
    }
}

pub unsafe extern "C" fn sunrise_edit_last_detour(
    listener: *mut c_void,
    chat: *mut c_void,
    window: *mut c_void,
    cx: *mut c_void,
) {
    sunrise_abi::ffi_guard!(
        "sunrise_edit_last_detour",
        {
            let bindings = *BINDINGS.lock();
            if let (Some(reply), Some(bindings)) = (MOVING.take(), bindings) {
                return unsafe { move_reply_in(bindings, reply, chat, window, cx) };
            }
            let orig = ORIG_EDIT_LAST.load(Ordering::Acquire);
            if !orig.is_null() {
                let orig: FnEditLast = unsafe { std::mem::transmute(orig) };
                unsafe { orig(listener, chat, window, cx) };
            }
        },
        fallback => {
            let orig = ORIG_EDIT_LAST.load(Ordering::Acquire);
            if !orig.is_null() {
                let orig: FnEditLast = unsafe { std::mem::transmute(orig) };
                unsafe { orig(listener, chat, window, cx) };
            }
        }
    )
}

pub unsafe extern "C" fn sunrise_escape_channels_detour(
    workspace: *mut c_void,
    window: *mut c_void,
    cx: *mut c_void,
) {
    sunrise_abi::ffi_guard!(
        "sunrise_escape_channels_detour",
        {
            let bindings = *BINDINGS.lock();
            if let (Some(reply), Some(bindings)) = (MOVING.take(), bindings) {
                return unsafe { move_reply_in_main_chat(bindings, reply, workspace, window, cx) };
            }
            let orig = ORIG_ESCAPE_CHANNELS.load(Ordering::Acquire);
            if !orig.is_null() {
                let orig: FnEscapeChannels = unsafe { std::mem::transmute(orig) };
                unsafe { orig(workspace, window, cx) };
            }
        },
        fallback => {
            let orig = ORIG_ESCAPE_CHANNELS.load(Ordering::Acquire);
            if !orig.is_null() {
                let orig: FnEscapeChannels = unsafe { std::mem::transmute(orig) };
                unsafe { orig(workspace, window, cx) };
            }
        }
    )
}

pub unsafe extern "C" fn sunrise_scroll_detour(
    chat: *mut c_void,
    window: *mut c_void,
    cx: *mut c_void,
    extra: usize,
) {
    sunrise_abi::ffi_guard!(
        "sunrise_scroll_detour",
        {
            let orig = ORIG_SCROLL.load(Ordering::Acquire);
            if orig.is_null() {
                return;
            }
            let orig: FnScroll = unsafe { std::mem::transmute(orig) };
            unsafe { orig(chat, window, cx, extra) };
            if !is_valid_user_ptr(chat) {
                return;
            }
            let Some(chat_addr) = NonZeroUsize::new(chat as usize) else {
                return;
            };
            let bindings = *BINDINGS.lock();
            if let Some(bindings) =
                bindings.filter(|_| SCROLLING_CHAT.get() == Some(chat_addr))
            {
                let Some(takes_focus_addr) = chat_addr.get().checked_add(bindings.focus_off) else {
                    return;
                };
                let Some(takes_focus_end) =
                    takes_focus_addr.checked_add(std::mem::size_of::<u64>() - 1)
                else {
                    return;
                };
                if !is_valid_user_addr(takes_focus_addr) || !is_valid_user_addr(takes_focus_end) {
                    return;
                }
                if unsafe { checked_read_at::<u64>(chat_addr.get(), bindings.focus_off) } == Some(1)
                {
                    let takes_focus = takes_focus_addr as *mut u64;
                    unsafe { std::ptr::write_unaligned(takes_focus, 0) };
                    SCROLLING_CHAT.set(None);
                }
            }
        },
        fallback => ()
    )
}

unsafe fn move_reply_in_main_chat(
    bindings: Bindings,
    reply: ReplyMove,
    workspace: *mut c_void,
    window: *mut c_void,
    cx: *mut c_void,
) {
    if !is_valid_user_ptr(workspace) || !is_valid_user_ptr(cx) {
        return;
    }
    unsafe {
        let Some(app): Option<*mut c_void> = checked_read_at(cx as usize, 0) else {
            return;
        };
        if !is_valid_user_ptr(app) {
            return;
        }
        if (bindings.layer_open)(window, app) & 1 == 1 {
            return;
        }
        let main_slot = (bindings.workspace_chats)(workspace);
        if !is_valid_user_ptr(main_slot) {
            return;
        }
        let chat_ptr = (bindings.chat_in_slot)(main_slot);
        let Some(chat) = checked_read_at::<ChatHandle>(chat_ptr as usize, 0) else {
            return;
        };
        let Some(entities_addr) = (app as usize).checked_add(bindings.entities_off) else {
            return;
        };
        if !is_valid_user_addr(entities_addr) {
            return;
        }
        let view = (bindings.entity)(entities_addr as *mut c_void, chat.index, chat.generation);
        if is_valid_user_ptr(view) {
            let mut cx = ChatContext { app, chat };
            move_reply_in(bindings, reply, view, window, (&raw mut cx).cast());
        }
    }
}

unsafe fn move_reply_in(
    bindings: Bindings,
    reply: ReplyMove,
    chat: *mut c_void,
    window: *mut c_void,
    cx: *mut c_void,
) {
    if !is_valid_user_ptr(chat) || !is_valid_user_ptr(cx) {
        return;
    }
    unsafe {
        let Some(app): Option<*mut c_void> = checked_read_at(cx as usize, 0) else {
            return;
        };
        if !is_valid_user_ptr(app) {
            return;
        }
        let messages = replyable_messages(bindings, chat as usize, app as usize);
        let current = current_reply(bindings, chat as usize);
        match next_reply(&messages, current, reply.to) {
            NextReply::Message(id) => {
                (bindings.message_action)(
                    &[chat, window, cx],
                    REPLY_ACTION,
                    id,
                    u8::from(!reply.ping),
                );
                (bindings.jump_to_reply)(chat, cx);
                SCROLLING_CHAT.set(NonZeroUsize::new(chat as usize));
            }
            NextReply::Cancel => (bindings.cancel_reply)(chat, cx),
            NextReply::Stay => {}
        }
    }
}

unsafe fn replyable_messages(bindings: Bindings, chat: usize, app: usize) -> Vec<u64> {
    if !is_valid_user_addr(chat) || !is_valid_user_addr(app) {
        return Vec::new();
    }
    unsafe {
        let Some([index, generation]): Option<[u32; 2]> = checked_read_at(chat, bindings.items_off)
        else {
            return Vec::new();
        };
        if index == 0 {
            return Vec::new();
        }
        let Some(entities_addr) = app.checked_add(bindings.entities_off) else {
            return Vec::new();
        };
        if !is_valid_user_addr(entities_addr) {
            return Vec::new();
        }
        let list = (bindings.entity)(entities_addr as *mut c_void, index, generation) as usize;
        if !is_valid_user_addr(list) {
            return Vec::new();
        }
        let Some(items): Option<usize> = checked_read_at(list, bindings.list_off) else {
            return Vec::new();
        };
        let Some(len_off) = bindings.list_off.checked_add(8) else {
            return Vec::new();
        };
        let Some(len): Option<usize> = checked_read_at(list, len_off) else {
            return Vec::new();
        };
        if !is_valid_user_addr(items) || len > MAX_ITEMS {
            return Vec::new();
        }
        (0..len)
            .filter_map(|at| {
                let item_off = at.checked_mul(8)?;
                let item: usize = checked_read_at(items, item_off)?;
                if !is_valid_user_addr(item) {
                    return None;
                }
                let message: usize = checked_read_at(item, bindings.message_off)?;
                if !is_valid_user_addr(message) {
                    return None;
                }
                let message_body = message.checked_add(ARC_HEADER)?;
                if !is_valid_user_addr(message_body) {
                    return None;
                }
                let message_type: u8 = checked_read_at(message_body, bindings.type_off)?;
                let flags: u8 = checked_read_at(message_body, bindings.flags_off)?;
                if REPLYABLE_TYPES.contains(&message_type) && flags & ONLY_YOU_CAN_SEE_THIS == 0 {
                    let id: u64 = checked_read_at(item, bindings.id_off)?;
                    (!is_skipped(id)).then_some(id)
                } else {
                    None
                }
            })
            .collect()
    }
}

unsafe fn current_reply(bindings: Bindings, chat: usize) -> Option<u64> {
    if !is_valid_user_addr(chat) {
        return None;
    }
    unsafe {
        let state: usize = checked_read_at(chat, bindings.state_off)?;
        if !is_valid_user_addr(state) {
            return None;
        }
        let [is_set, id]: [u64; 2] = checked_read_at(state, bindings.reply_off)?;
        (is_set == 1).then_some(id)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NextReply {
    Message(u64),
    Cancel,
    Stay,
}

fn next_reply(messages: &[u64], current: Option<u64>, to: ReplyTo) -> NextReply {
    let messages = messages.iter().copied();
    let (next, at_the_end) = match (to, current) {
        (ReplyTo::Older, None) => (messages.max(), NextReply::Stay),
        (ReplyTo::Older, Some(current)) => {
            (messages.filter(|id| *id < current).max(), NextReply::Stay)
        }
        (ReplyTo::Newer, None) => (None, NextReply::Stay),
        (ReplyTo::Newer, Some(current)) => {
            (messages.filter(|id| *id > current).min(), NextReply::Cancel)
        }
    };
    next.map_or(at_the_end, NextReply::Message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    static REPLY_TEST_LOCK: Mutex<()> = Mutex::new(());
    static SCROLL_CALLS: AtomicUsize = AtomicUsize::new(0);
    static ACTION_CALLS: AtomicUsize = AtomicUsize::new(0);
    static WORKSPACE_RESULT: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
    static SLOT_RESULT: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
    static ENTITY_RESULT: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

    unsafe extern "C" fn stub_scroll(
        _chat: *mut c_void,
        _window: *mut c_void,
        _cx: *mut c_void,
        _extra: usize,
    ) {
        SCROLL_CALLS.fetch_add(1, Ordering::SeqCst);
    }

    unsafe extern "C" fn stub_entity(
        _entities: *mut c_void,
        _index: u32,
        _generation: u32,
    ) -> *mut c_void {
        ENTITY_RESULT.load(Ordering::Acquire)
    }

    unsafe extern "C" fn stub_dispatch_action(
        _window: *mut c_void,
        _action: usize,
        _vtable: usize,
        _app: *mut c_void,
    ) {
    }

    unsafe extern "C" fn stub_message_action(
        _chat: *const [*mut c_void; 3],
        _action: u8,
        _message_id: u64,
        _no_ping: u8,
    ) {
        ACTION_CALLS.fetch_add(1, Ordering::SeqCst);
    }

    unsafe extern "C" fn stub_layer_open(_window: *mut c_void, _app: *mut c_void) -> u8 {
        0
    }

    unsafe extern "C" fn stub_reply_bar(_chat: *mut c_void, _cx: *mut c_void) {
        ACTION_CALLS.fetch_add(1, Ordering::SeqCst);
    }

    unsafe extern "C" fn stub_workspace_chats(_workspace: *mut c_void) -> *const c_void {
        WORKSPACE_RESULT.load(Ordering::Acquire)
    }

    unsafe extern "C" fn stub_chat_in_slot(_slot: *const c_void) -> *const ChatHandle {
        SLOT_RESULT.load(Ordering::Acquire) as *const ChatHandle
    }

    unsafe extern "C" fn stub_finish_update(_app: *mut c_void) {}

    unsafe extern "C" fn stub_drop_borrow(_guard: *const crate::redraw::AppRefMut) {}

    fn mock_bindings(focus_off: usize) -> Bindings {
        Bindings {
            app: AppUpdateBindings {
                pending_updates_off: 0,
                finish_update: stub_finish_update,
                drop_borrow: stub_drop_borrow,
            },
            entity: stub_entity,
            dispatch_action: stub_dispatch_action,
            message_action: stub_message_action,
            layer_open: stub_layer_open,
            cancel_reply: stub_reply_bar,
            jump_to_reply: stub_reply_bar,
            workspace_chats: stub_workspace_chats,
            chat_in_slot: stub_chat_in_slot,
            edit_last_action: 0,
            escape_action: 0,
            entities_off: 0,
            items_off: 0,
            list_off: 0,
            id_off: 16,
            message_off: 0,
            state_off: 8,
            reply_off: 0,
            type_off: 0,
            flags_off: 1,
            focus_off,
        }
    }

    #[test]
    fn replies_move_through_the_messages_and_end_below_the_newest() {
        let messages = [30, 10, 20];
        let next = |current, to| next_reply(&messages, current, to);
        assert_eq!(next(None, ReplyTo::Older), NextReply::Message(30));
        assert_eq!(next(Some(30), ReplyTo::Older), NextReply::Message(20));
        assert_eq!(next(Some(25), ReplyTo::Older), NextReply::Message(20));
        assert_eq!(next(Some(10), ReplyTo::Older), NextReply::Stay);
        assert_eq!(next(Some(10), ReplyTo::Newer), NextReply::Message(20));
        assert_eq!(next(Some(30), ReplyTo::Newer), NextReply::Cancel);
        assert_eq!(next(None, ReplyTo::Newer), NextReply::Stay);
        assert_eq!(next_reply(&[], None, ReplyTo::Older), NextReply::Stay);
    }

    #[test]
    fn scroll_detour_ignores_null_and_low_chat_pointers_and_clears_valid_focus() {
        let _lock = REPLY_TEST_LOCK.lock();
        SCROLL_CALLS.store(0, Ordering::SeqCst);
        SCROLLING_CHAT.set(None);
        install_scroll_orig_ptr(stub_scroll as *mut c_void);
        *BINDINGS.lock() = Some(mock_bindings(8));

        // Null chat must never match None SCROLLING_CHAT or read/write at focus_off.
        unsafe {
            sunrise_scroll_detour(
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                0,
            );
            sunrise_scroll_detour(
                0x100 as *mut c_void,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                0,
            );
        }
        assert_eq!(SCROLL_CALLS.load(Ordering::SeqCst), 2);
        assert_eq!(SCROLLING_CHAT.get(), None);

        // Valid chat matching SCROLLING_CHAT clears takes_focus and resets SCROLLING_CHAT.
        #[repr(C)]
        struct FakeChat {
            _pad: u64,
            takes_focus: u64,
        }
        let mut fake_chat = FakeChat {
            _pad: 0,
            takes_focus: 1,
        };
        let chat_ptr = (&raw mut fake_chat).cast::<c_void>();
        SCROLLING_CHAT.set(NonZeroUsize::new(chat_ptr as usize));

        // Overflowing focus_off must fail closed without mutating memory.
        *BINDINGS.lock() = Some(mock_bindings(usize::MAX));
        unsafe {
            sunrise_scroll_detour(chat_ptr, std::ptr::null_mut(), std::ptr::null_mut(), 0);
        }
        assert_eq!(fake_chat.takes_focus, 1);
        assert_eq!(SCROLLING_CHAT.get(), NonZeroUsize::new(chat_ptr as usize));

        // Valid focus_off clears takes_focus and resets SCROLLING_CHAT to None.
        *BINDINGS.lock() = Some(mock_bindings(std::mem::offset_of!(FakeChat, takes_focus)));
        unsafe {
            sunrise_scroll_detour(chat_ptr, std::ptr::null_mut(), std::ptr::null_mut(), 0);
        }
        assert_eq!(fake_chat.takes_focus, 0);
        assert_eq!(SCROLLING_CHAT.get(), None);
        assert_eq!(SCROLL_CALLS.load(Ordering::SeqCst), 4);
    }

    #[test]
    fn reply_helpers_reject_null_and_low_address_host_pointers() {
        let _lock = REPLY_TEST_LOCK.lock();
        ACTION_CALLS.store(0, Ordering::SeqCst);
        let bindings = mock_bindings(0);
        let reply = ReplyMove {
            to: ReplyTo::Older,
            ping: true,
        };

        // current_reply with null, low chat, or invalid state pointers.
        assert_eq!(unsafe { current_reply(bindings, 0) }, None);
        assert_eq!(unsafe { current_reply(bindings, 0x100) }, None);
        let mut fake_chat_words: [usize; 2] = [0, 0];
        assert_eq!(
            unsafe { current_reply(bindings, fake_chat_words.as_ptr() as usize) },
            None
        );
        fake_chat_words[1] = 0x100;
        assert_eq!(
            unsafe { current_reply(bindings, fake_chat_words.as_ptr() as usize) },
            None
        );

        // replyable_messages with invalid chat, app, list, items, item, or message pointers.
        let mut app_buf = [0u8; 32];
        let app_addr = app_buf.as_mut_ptr() as usize;
        assert!(unsafe { replyable_messages(bindings, 0, app_addr) }.is_empty());
        assert!(unsafe { replyable_messages(bindings, 0x100, app_addr) }.is_empty());
        assert!(unsafe { replyable_messages(bindings, fake_chat_words.as_ptr() as usize, 0) }.is_empty());
        assert!(unsafe { replyable_messages(bindings, fake_chat_words.as_ptr() as usize, 0x100) }.is_empty());

        // Set valid entity index/generation in chat[0], test entity returning null/low list.
        fake_chat_words[0] = 1 | (1usize << 32);
        ENTITY_RESULT.store(std::ptr::null_mut(), Ordering::Release);
        assert!(
            unsafe { replyable_messages(bindings, fake_chat_words.as_ptr() as usize, app_addr) }
                .is_empty()
        );
        ENTITY_RESULT.store(0x100 as *mut c_void, Ordering::Release);
        assert!(
            unsafe { replyable_messages(bindings, fake_chat_words.as_ptr() as usize, app_addr) }
                .is_empty()
        );

        // Valid list pointing to items containing null, low, and overflowing-message entries.
        let mut bad_item_null_msg: [usize; 3] = [0, 0, 42];
        let mut bad_item_overflow_msg: [usize; 3] = [usize::MAX - 4, 0, 43];
        let mut item_ptrs: [usize; 4] = [
            0,
            0x100,
            bad_item_null_msg.as_mut_ptr() as usize,
            bad_item_overflow_msg.as_mut_ptr() as usize,
        ];
        let mut fake_list: [usize; 2] = [item_ptrs.as_mut_ptr() as usize, item_ptrs.len()];
        ENTITY_RESULT.store(fake_list.as_mut_ptr().cast(), Ordering::Release);
        assert!(
            unsafe { replyable_messages(bindings, fake_chat_words.as_ptr() as usize, app_addr) }
                .is_empty()
        );

        // move_reply_in with null/low chat, cx, or app inside cx.
        let mut cx_null_app: *mut c_void = std::ptr::null_mut();
        let mut cx_low_app: *mut c_void = 0x100 as *mut c_void;
        let mut cx_valid_app: *mut c_void = app_buf.as_mut_ptr().cast();
        unsafe {
            move_reply_in(
                bindings,
                reply,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                (&raw mut cx_valid_app).cast(),
            );
            move_reply_in(
                bindings,
                reply,
                0x100 as *mut c_void,
                std::ptr::null_mut(),
                (&raw mut cx_valid_app).cast(),
            );
            move_reply_in(
                bindings,
                reply,
                fake_chat_words.as_mut_ptr().cast(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            move_reply_in(
                bindings,
                reply,
                fake_chat_words.as_mut_ptr().cast(),
                std::ptr::null_mut(),
                0x100 as *mut c_void,
            );
            move_reply_in(
                bindings,
                reply,
                fake_chat_words.as_mut_ptr().cast(),
                std::ptr::null_mut(),
                (&raw mut cx_null_app).cast(),
            );
            move_reply_in(
                bindings,
                reply,
                fake_chat_words.as_mut_ptr().cast(),
                std::ptr::null_mut(),
                (&raw mut cx_low_app).cast(),
            );
        }

        // move_reply_in_main_chat with invalid workspace, cx, app, main_slot, ChatHandle, and view.
        let mut fake_workspace = [0u8; 16];
        let mut fake_slot = [0u8; 16];
        let fake_handle = ChatHandle {
            index: 1,
            generation: 1,
            counts: 0,
            entity_type: [0; 2],
        };
        unsafe {
            move_reply_in_main_chat(
                bindings,
                reply,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                (&raw mut cx_valid_app).cast(),
            );
            move_reply_in_main_chat(
                bindings,
                reply,
                0x100 as *mut c_void,
                std::ptr::null_mut(),
                (&raw mut cx_valid_app).cast(),
            );
            move_reply_in_main_chat(
                bindings,
                reply,
                fake_workspace.as_mut_ptr().cast(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            move_reply_in_main_chat(
                bindings,
                reply,
                fake_workspace.as_mut_ptr().cast(),
                std::ptr::null_mut(),
                (&raw mut cx_null_app).cast(),
            );

            // workspace_chats returns null/low main_slot.
            WORKSPACE_RESULT.store(std::ptr::null_mut(), Ordering::Release);
            move_reply_in_main_chat(
                bindings,
                reply,
                fake_workspace.as_mut_ptr().cast(),
                std::ptr::null_mut(),
                (&raw mut cx_valid_app).cast(),
            );
            WORKSPACE_RESULT.store(0x100 as *mut c_void, Ordering::Release);
            move_reply_in_main_chat(
                bindings,
                reply,
                fake_workspace.as_mut_ptr().cast(),
                std::ptr::null_mut(),
                (&raw mut cx_valid_app).cast(),
            );

            // chat_in_slot returns null/low ChatHandle pointer.
            WORKSPACE_RESULT.store(fake_slot.as_mut_ptr().cast(), Ordering::Release);
            SLOT_RESULT.store(std::ptr::null_mut(), Ordering::Release);
            move_reply_in_main_chat(
                bindings,
                reply,
                fake_workspace.as_mut_ptr().cast(),
                std::ptr::null_mut(),
                (&raw mut cx_valid_app).cast(),
            );
            SLOT_RESULT.store(0x100 as *mut c_void, Ordering::Release);
            move_reply_in_main_chat(
                bindings,
                reply,
                fake_workspace.as_mut_ptr().cast(),
                std::ptr::null_mut(),
                (&raw mut cx_valid_app).cast(),
            );

            // entity returns low view pointer.
            SLOT_RESULT.store((&raw const fake_handle) as *mut c_void, Ordering::Release);
            ENTITY_RESULT.store(0x100 as *mut c_void, Ordering::Release);
            move_reply_in_main_chat(
                bindings,
                reply,
                fake_workspace.as_mut_ptr().cast(),
                std::ptr::null_mut(),
                (&raw mut cx_valid_app).cast(),
            );
        }

        assert_eq!(ACTION_CALLS.load(Ordering::SeqCst), 0);
    }
}
