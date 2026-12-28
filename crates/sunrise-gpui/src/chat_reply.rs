use parking_lot::Mutex;
use std::cell::Cell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicPtr, Ordering};
use std::time::Duration;
use sunrise_abi::{
    LocatorTable, OFF_APP_ENTITIES, OFF_CHAT_FOCUS_MESSAGE, OFF_CHAT_ITEMS, OFF_CHAT_STATE,
    OFF_CHAT_STATE_REPLY, OFF_ITEM_ID, OFF_ITEM_LIST, OFF_ITEM_MESSAGE, OFF_MESSAGE_FLAGS,
    OFF_MESSAGE_TYPE, RVA_APP_ENTITY, RVA_CHAT_IN_SLOT, RVA_EDIT_LAST_ACTION,
    RVA_ESCAPE_CHANNELS_ACTION, RVA_LAYER_OPEN, RVA_MESSAGE_ACTION, RVA_REPLY_CANCEL,
    RVA_REPLY_JUMP, RVA_WINDOW_DISPATCH_ACTION, RVA_WORKSPACE_CHATS, ReplyMove, ReplyTo,
};

use crate::redraw::{AppUpdateBindings, read_at, with_app_update};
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
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct ChatHandle {
    index: u32,
    generation: u32,
    counts: usize,
    entity_type: [u64; 2],
}

#[repr(C)]
pub(crate) struct ChatContext {
    pub app: *mut c_void,
    pub chat: ChatHandle,
}

#[derive(Clone, Copy)]
pub(crate) struct Bindings {
    pub app: AppUpdateBindings,
    entity: FnAppEntity,
    dispatch_action: FnDispatchAction,
    pub message_action: FnMessageAction,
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
    pub state_off: usize,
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
    static SCROLLING_CHAT: Cell<usize> = const { Cell::new(0) };
}

static IS_SKIPPED: Mutex<Option<fn(u64) -> bool>> = Mutex::new(None);

pub fn skip_messages(is_skipped: fn(u64) -> bool) {
    *IS_SKIPPED.lock() = Some(is_skipped);
}

pub(crate) fn is_skipped(id: u64) -> bool {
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
    wrap: impl Fn(usize) -> Option<usize>,
) -> bool {
    let bindings = find_bindings(module_base, locators, wrap);
    let is_found = bindings.is_some();
    *BINDINGS.lock() = bindings;
    is_found
}

fn find_bindings(
    module_base: usize,
    locators: &LocatorTable,
    wrap: impl Fn(usize) -> Option<usize>,
) -> Option<Bindings> {
    let address = |key: &str| {
        locators
            .rva(key)
            .filter(|rva| *rva > 0)
            .map(|rva| module_base.saturating_add(rva as usize))
    };
    let function = |key: &str| address(key).and_then(&wrap);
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

pub(crate) fn bindings() -> Option<Bindings> {
    *BINDINGS.lock()
}

impl Bindings {
    pub unsafe fn view(&self, app: *mut c_void, chat: ChatHandle) -> *mut c_void {
        let entities = (app as usize + self.entities_off) as *mut c_void;
        unsafe { (self.entity)(entities, chat.index, chat.generation) }
    }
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
            crate::chat_delete::note_chat(window as usize, unsafe { (*cx.cast::<ChatContext>()).chat });
            let bindings = *BINDINGS.lock();
            if let Some(bindings) = bindings.filter(|_| SCROLLING_CHAT.get() == chat as usize) {
                let takes_focus = (chat as usize + bindings.focus_off) as *mut u64;
                if unsafe { *takes_focus } == 1 {
                    unsafe { *takes_focus = 0 };
                    SCROLLING_CHAT.set(0);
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
    unsafe {
        let app: *mut c_void = read_at(cx as usize, 0);
        if (bindings.layer_open)(window, app) & 1 == 1 {
            return;
        }
        let main_slot = (bindings.workspace_chats)(workspace);
        let chat = *(bindings.chat_in_slot)(main_slot);
        let view = bindings.view(app, chat);
        if !view.is_null() {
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
    unsafe {
        let app: *mut c_void = read_at(cx as usize, 0);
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
                SCROLLING_CHAT.set(chat as usize);
            }
            NextReply::Cancel => (bindings.cancel_reply)(chat, cx),
            NextReply::Stay => {}
        }
    }
}

unsafe fn replyable_messages(bindings: Bindings, chat: usize, app: usize) -> Vec<u64> {
    let mut messages = unsafe { messages_in(bindings, chat, app) };
    messages.retain(|&(id, message)| {
        let message_type: u8 = unsafe { read_at(message, bindings.type_off) };
        let flags: u8 = unsafe { read_at(message, bindings.flags_off) };
        REPLYABLE_TYPES.contains(&message_type)
            && flags & ONLY_YOU_CAN_SEE_THIS == 0
            && !is_skipped(id)
    });
    messages.into_iter().map(|(id, _)| id).collect()
}

pub(crate) unsafe fn messages_in(
    bindings: Bindings,
    chat: usize,
    app: usize,
) -> Vec<(u64, usize)> {
    unsafe {
        let [index, generation]: [u32; 2] = read_at(chat, bindings.items_off);
        if index == 0 {
            return Vec::new();
        }
        let entities = (app + bindings.entities_off) as *mut c_void;
        let list = (bindings.entity)(entities, index, generation) as usize;
        if list == 0 {
            return Vec::new();
        }
        let items: usize = read_at(list, bindings.list_off);
        let len: usize = read_at(list, bindings.list_off + 8);
        if items == 0 || len > MAX_ITEMS {
            return Vec::new();
        }
        (0..len)
            .map(|at| {
                let item: usize = read_at(items, at * 8);
                let message: usize = read_at(item, bindings.message_off);
                (read_at(item, bindings.id_off), message + ARC_HEADER)
            })
            .collect()
    }
}

unsafe fn current_reply(bindings: Bindings, chat: usize) -> Option<u64> {
    unsafe {
        let state: usize = read_at(chat, bindings.state_off);
        let [is_set, id]: [u64; 2] = read_at(state, bindings.reply_off);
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
}
