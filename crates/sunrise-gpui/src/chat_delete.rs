use parking_lot::Mutex;
use std::cell::RefCell;
use std::ffi::c_void;
use sunrise_abi::{
    DeleteKey, LocatorTable, OFF_ACCOUNT_CLIENT, OFF_CHAT_HOVER_PAUSED, OFF_CHAT_HOVERED,
    OFF_CHAT_HOVERED_PAUSED, OFF_MAY_DELETE, OFF_MESSAGE_ACTION_DELETE, RVA_CHAT_ACCOUNT,
    RVA_MESSAGE_RIGHTS, RVA_USER_SETTINGS_DROP, RVA_USER_SETTINGS_READ,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyState, VK_BACK, VK_DELETE,
};

use crate::chat_reply::{self, Bindings as ChatBindings, ChatContext, ChatHandle};
use crate::redraw::{main_window, read_at, with_window_update};
use crate::title_bar::SourceLocation;

const LOCK_HEADER: usize = 0x10;
const MAX_CHATS: usize = 32;
const RIGHTS_SIZE: usize = 32;
const SKIP_QUESTION: u8 = 1;

type FnChatAccount = unsafe extern "C" fn(cx: *const ChatContext) -> usize;
type FnRead =
    unsafe extern "C" fn(lock: *mut ReadLock, client: *const usize, from: *const SourceLocation);
type FnDrop = unsafe extern "C" fn(lock: *mut ReadLock);
type FnMessageRights =
    unsafe extern "C" fn(rights: *mut [u8; RIGHTS_SIZE], store: usize, message: usize) -> *mut u8;

#[repr(C)]
struct ReadLock([usize; 8]);

#[derive(Clone, Copy)]
struct Bindings {
    account: FnChatAccount,
    read: FnRead,
    drop: FnDrop,
    rights: FnMessageRights,
    delete: u8,
    client_off: usize,
    may_delete_off: usize,
    is_paused_off: usize,
    paused_hovered_off: usize,
    hovered_off: usize,
}

static BINDINGS: Mutex<Option<Bindings>> = Mutex::new(None);
static OWNER: Mutex<Option<(String, DeleteKey)>> = Mutex::new(None);
static LOCATION: SourceLocation = SourceLocation {
    file: "chat_delete.rs",
    line: 1,
    column: 1,
};

thread_local! {
    static CHATS: RefCell<Vec<(usize, ChatHandle)>> = const { RefCell::new(Vec::new()) };
}

pub fn install_chat_delete_from_locators(
    module_base: usize,
    locators: &LocatorTable,
    wrap: impl Fn(usize) -> Option<usize>,
) {
    *BINDINGS.lock() = find_bindings(module_base, locators, wrap);
}

fn find_bindings(
    module_base: usize,
    locators: &LocatorTable,
    wrap: impl Fn(usize) -> Option<usize>,
) -> Option<Bindings> {
    let function = |key: &str| {
        locators
            .rva(key)
            .filter(|rva| *rva > 0)
            .and_then(|rva| wrap(module_base.saturating_add(rva as usize)))
    };
    let account = function(RVA_CHAT_ACCOUNT)?;
    let read = function(RVA_USER_SETTINGS_READ)?;
    let drop = function(RVA_USER_SETTINGS_DROP)?;
    let rights = function(RVA_MESSAGE_RIGHTS)?;
    Some(Bindings {
        account: unsafe { std::mem::transmute::<usize, FnChatAccount>(account) },
        read: unsafe { std::mem::transmute::<usize, FnRead>(read) },
        drop: unsafe { std::mem::transmute::<usize, FnDrop>(drop) },
        rights: unsafe { std::mem::transmute::<usize, FnMessageRights>(rights) },
        delete: locators.offset(OFF_MESSAGE_ACTION_DELETE)?.try_into().ok()?,
        client_off: locators.offset(OFF_ACCOUNT_CLIENT)?,
        may_delete_off: locators.offset(OFF_MAY_DELETE).filter(|off| *off < RIGHTS_SIZE)?,
        is_paused_off: locators.offset(OFF_CHAT_HOVER_PAUSED)?,
        paused_hovered_off: locators.offset(OFF_CHAT_HOVERED_PAUSED)?,
        hovered_off: locators.offset(OFF_CHAT_HOVERED)?,
    })
}

pub fn can_delete_on_click() -> bool {
    BINDINGS.lock().is_some() && chat_reply::is_chat_reply_hook_installed()
}

pub fn delete_on_click(plugin_id: &str, key: Option<DeleteKey>) -> Result<(), String> {
    let mut owner = OWNER.lock();
    let Some(key) = key else {
        owner.take_if(|(owner, _)| owner == plugin_id);
        return Ok(());
    };
    if let Some((existing, _)) = owner.as_ref().filter(|(existing, _)| existing != plugin_id) {
        return Err(format!("{existing} already deletes messages on click"));
    }
    *owner = Some((plugin_id.to_owned(), key));
    Ok(())
}

pub(crate) fn note_chat(window: usize, chat: ChatHandle) {
    CHATS.with_borrow_mut(|chats| {
        if chats.contains(&(window, chat)) {
            return;
        }
        if chats.len() == MAX_CHATS {
            chats.remove(0);
        }
        chats.push((window, chat));
    });
}

pub(crate) fn is_key_held() -> bool {
    let key = OWNER.lock().as_ref().map(|(_, key)| match key {
        DeleteKey::Backspace => i32::from(VK_BACK.0),
        DeleteKey::Delete => i32::from(VK_DELETE.0),
    });
    key.is_some_and(|key| unsafe { GetKeyState(key) < 0 && GetAsyncKeyState(key) < 0 })
}

pub(crate) fn delete_hovered() -> bool {
    let bindings = *BINDINGS.lock();
    let (Some(chat), Some(bindings), Some(window)) =
        (chat_reply::bindings(), bindings, main_window())
    else {
        return false;
    };
    let chats = CHATS.with_borrow(|chats| chats.clone());
    let mut is_deleted = false;
    with_window_update(chat.app, window, |window, app| {
        is_deleted = chats
            .iter()
            .filter(|(shown_in, _)| *shown_in == window as usize)
            .any(|(_, handle)| unsafe { delete_hovered_in(chat, bindings, *handle, window, app) });
    });
    is_deleted
}

unsafe fn delete_hovered_in(
    chat: ChatBindings,
    bindings: Bindings,
    handle: ChatHandle,
    window: *mut c_void,
    app: *mut c_void,
) -> bool {
    unsafe {
        let view = chat.view(app, handle);
        if view.is_null() {
            return false;
        }
        let Some(id) = hovered_message(chat, bindings, view as usize) else {
            return false;
        };
        let messages = chat_reply::messages_in(chat, view as usize, app as usize);
        let Some((_, message)) = messages.into_iter().find(|(shown, _)| *shown == id) else {
            return false;
        };
        let mut cx = ChatContext { app, chat: handle };
        if chat_reply::is_skipped(id) || !may_delete(bindings, &cx, message) {
            return false;
        }
        (chat.message_action)(
            &[view, window, (&raw mut cx).cast()],
            bindings.delete,
            id,
            SKIP_QUESTION,
        );
        true
    }
}

unsafe fn hovered_message(chat: ChatBindings, bindings: Bindings, view: usize) -> Option<u64> {
    unsafe {
        let state: usize = read_at(view, chat.state_off);
        let is_paused = read_at::<u8>(state, bindings.is_paused_off) != 0;
        let hovered = if is_paused { bindings.paused_hovered_off } else { bindings.hovered_off };
        let [is_set, id]: [u64; 2] = read_at(state, hovered);
        (is_set == 1).then_some(id)
    }
}

unsafe fn may_delete(bindings: Bindings, cx: &ChatContext, message: usize) -> bool {
    unsafe {
        let client: usize = read_at((bindings.account)(cx), bindings.client_off);
        let mut lock = ReadLock([0; 8]);
        let mut rights = [0; RIGHTS_SIZE];
        (bindings.read)(&mut lock, &client, &LOCATION);
        (bindings.rights)(&mut rights, lock.0[0] + LOCK_HEADER, message);
        (bindings.drop)(&mut lock);
        rights[bindings.may_delete_off] != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicIsize, Ordering};

    const CLIENT: usize = 0x5000;
    const STORE: usize = 0x6000;
    const OWN_MESSAGE: usize = 0x7000;
    const PLUGIN: &str = "chat-delete-test";

    static ACCOUNT: [usize; 2] = [0, CLIENT];
    static LOCKS: AtomicIsize = AtomicIsize::new(0);

    unsafe extern "C" fn account(_: *const ChatContext) -> usize {
        ACCOUNT.as_ptr() as usize
    }

    unsafe extern "C" fn read(lock: *mut ReadLock, client: *const usize, _: *const SourceLocation) {
        crate::test_support::catch_ffi_mock_panic((), || {
            assert_eq!(unsafe { *client }, CLIENT);
            LOCKS.fetch_add(1, Ordering::SeqCst);
            unsafe { (*lock).0[0] = STORE };
        });
    }

    unsafe extern "C" fn drop_lock(_: *mut ReadLock) {
        LOCKS.fetch_sub(1, Ordering::SeqCst);
    }

    unsafe extern "C" fn rights(
        rights: *mut [u8; RIGHTS_SIZE],
        store: usize,
        message: usize,
    ) -> *mut u8 {
        crate::test_support::catch_ffi_mock_panic(rights.cast(), || {
            assert_eq!((store, LOCKS.load(Ordering::SeqCst)), (STORE + LOCK_HEADER, 1));
            unsafe {
                (*rights).fill(1);
                (*rights)[12] = u8::from(message == OWN_MESSAGE);
            }
            rights.cast()
        })
    }

    fn bindings() -> Bindings {
        Bindings {
            account,
            read,
            drop: drop_lock,
            rights,
            delete: 12,
            client_off: 8,
            may_delete_off: 12,
            is_paused_off: 0,
            paused_hovered_off: 8,
            hovered_off: 24,
        }
    }

    #[test]
    fn discord_decides_which_messages_may_be_deleted() {
        let _mock_guard = crate::test_support::FfiMockPanicGuard::new();
        let cx = ChatContext {
            app: std::ptr::null_mut(),
            chat: unsafe { std::mem::zeroed() },
        };
        assert!(unsafe { may_delete(bindings(), &cx, OWN_MESSAGE) });
        crate::test_support::assert_no_ffi_mock_panic();
        assert!(!unsafe { may_delete(bindings(), &cx, OWN_MESSAGE + 8) });
        crate::test_support::assert_no_ffi_mock_panic();
        assert_eq!(LOCKS.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn one_plugin_at_a_time_has_the_clicks() {
        let backspace = Some(DeleteKey::Backspace);
        assert!(delete_on_click(PLUGIN, backspace).is_ok());
        assert!(delete_on_click(PLUGIN, Some(DeleteKey::Delete)).is_ok());
        assert!(delete_on_click("another", backspace).is_err());
        assert!(delete_on_click("another", None).is_ok());
        assert!(delete_on_click("another", backspace).is_err());
        assert!(delete_on_click(PLUGIN, None).is_ok());
        assert!(delete_on_click("another", backspace).is_ok());
        assert!(delete_on_click("another", None).is_ok());
    }
}
