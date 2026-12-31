use parking_lot::Mutex;
use std::cell::Cell;
use std::ffi::c_void;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU8, Ordering};
use std::time::Duration;
use sunrise_abi::{
    LocatorTable, OFF_ACCOUNT_SESSION, OFF_USER_SETTINGS, OFF_USER_SETTINGS_LOADED,
    RVA_SHARE_ACTIVITY, RVA_SHARES_ACTIVITY, RVA_USER_SETTINGS_DROP, RVA_USER_SETTINGS_READ,
};

use crate::account_actions::{Account, read_shares_activity};
use crate::redraw::read_at;
use crate::title_bar::SourceLocation;
use crate::wndproc::{post_ui_thread_task_after, subclassed_hwnd};

const SETTLE_TIME: Duration = Duration::from_millis(50);
const LOGIN_TIME: Duration = Duration::from_secs(3);
const RETRY_INTERVAL: Duration = Duration::from_millis(500);
const MAX_RETRIES: u32 = 120;
const PRELOADED_SETTINGS: u8 = 1;

const NO_SESSION: u64 = u64::MAX;

const UNKNOWN: u8 = 0;
const OFF: u8 = 1;
const ON: u8 = 2;

type FnSwitch = unsafe extern "C" fn(
    switch: *const Switch,
    on: u8,
    window: *mut c_void,
    app: *mut c_void,
);
type FnRead =
    unsafe extern "C" fn(data: *mut AccountData, client: *const usize, from: *const SourceLocation);
type FnDrop = unsafe extern "C" fn(data: *mut AccountData);
type FnIsOn = unsafe extern "C" fn(settings: usize) -> u8;
pub type FnSetUserSetting = unsafe extern "C" fn(
    out: *mut c_void,
    client: *mut c_void,
    change: *mut c_void,
    error: *mut c_void,
    make_error: *mut c_void,
) -> *mut c_void;
pub type FnApplyUserSettings = unsafe extern "C" fn(
    data: *mut c_void,
    kind: u8,
    text: *const u8,
    len: usize,
    is_partial: usize,
    events: *mut c_void,
    flag: usize,
    checks_version: usize,
) -> *mut c_void;

#[repr(C)]
struct Switch {
    account: [u64; 3],
    changes_status: u8,
}

#[repr(C)]
struct AccountData([usize; 8]);

#[derive(Clone, Copy)]
pub(crate) struct ShareActivity {
    switch: FnSwitch,
    read: FnRead,
    drop: FnDrop,
    is_on: FnIsOn,
    settings_off: usize,
    loaded_off: usize,
    session_off: usize,
}

type ChangeCallback = Arc<dyn Fn(Option<bool>) + Send + Sync>;

static LOCATION: SourceLocation = SourceLocation {
    file: "share_activity.rs",
    line: 1,
    column: 1,
};
static STATE: AtomicU8 = AtomicU8::new(UNKNOWN);
static IS_WANTED: AtomicBool = AtomicBool::new(false);
static IS_QUEUED: AtomicBool = AtomicBool::new(false);
static ON_CHANGE: Mutex<Option<ChangeCallback>> = Mutex::new(None);
static ORIG_SET_USER_SETTING: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_APPLY_USER_SETTINGS: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

impl ShareActivity {
    pub(crate) fn find(
        locators: &LocatorTable,
        function: impl Fn(&str) -> Option<usize>,
    ) -> Option<Self> {
        let switch = function(RVA_SHARE_ACTIVITY)?;
        let read = function(RVA_USER_SETTINGS_READ)?;
        let drop = function(RVA_USER_SETTINGS_DROP)?;
        let is_on = function(RVA_SHARES_ACTIVITY)?;
        let settings_off = locators.offset(OFF_USER_SETTINGS)?;
        let loaded_off = locators.offset(OFF_USER_SETTINGS_LOADED)?;
        let session_off = locators.offset(OFF_ACCOUNT_SESSION)?;
        Some(unsafe {
            Self {
                switch: std::mem::transmute::<usize, FnSwitch>(switch),
                read: std::mem::transmute::<usize, FnRead>(read),
                drop: std::mem::transmute::<usize, FnDrop>(drop),
                is_on: std::mem::transmute::<usize, FnIsOn>(is_on),
                settings_off,
                loaded_off,
                session_off,
            }
        })
    }

    pub(crate) unsafe fn is_on(&self, account: Account) -> Option<bool> {
        let mut data = AccountData([0; 8]);
        unsafe {
            (self.read)(&mut data, &account.client, &LOCATION);
            let has_session = read_at::<u64>(data.0[0], self.session_off) != NO_SESSION;
            let is_loaded = has_session || read_at::<u8>(data.0[0], self.loaded_off) != 0;
            let is_on = is_loaded.then(|| (self.is_on)(data.0[0] + self.settings_off) != 0);
            (self.drop)(&mut data);
            is_on
        }
    }

    pub(crate) unsafe fn set(
        &self,
        on: bool,
        account: Account,
        window: *mut c_void,
        app: *mut c_void,
    ) {
        if unsafe { self.is_on(account) } != Some(!on) {
            return;
        }
        let switch = Switch {
            account: [account.client as u64, account.id[0], account.id[1]],
            changes_status: 0,
        };
        unsafe { (self.switch)(&switch, on.into(), window, app) };
    }
}

pub fn shows_activity() -> Option<bool> {
    IS_WANTED.store(true, Ordering::Release);
    let state = match STATE.load(Ordering::Acquire) {
        ON => Some(true),
        OFF => Some(false),
        _ => None,
    };
    if state.is_none() {
        refresh_shows_activity();
    }
    state
}

pub fn register_shows_activity_callback(
    on_change: impl Fn(Option<bool>) + Send + Sync + 'static,
) {
    *ON_CHANGE.lock() = Some(Arc::new(on_change));
}

fn remember(state: Option<bool>) {
    let new = state.map_or(UNKNOWN, |on| if on { ON } else { OFF });
    if STATE.swap(new, Ordering::AcqRel) != new {
        let on_change = ON_CHANGE.lock().clone();
        if let Some(on_change) = on_change {
            on_change(state);
        }
    }
}

pub(crate) fn refresh_shows_activity() {
    if IS_WANTED.load(Ordering::Acquire) {
        queue_read(SETTLE_TIME, MAX_RETRIES);
    }
}

pub(crate) fn window_opened() {
    IS_QUEUED.store(false, Ordering::Release);
    refresh_shows_activity();
}

pub fn account_is_loading() {
    if !IS_WANTED.load(Ordering::Acquire) {
        return;
    }
    refresh_shows_activity();
    if let Some(hwnd) = subclassed_hwnd() {
        post_ui_thread_task_after(hwnd, LOGIN_TIME, |_| read_or_retry(MAX_RETRIES));
    }
}

fn queue_read(delay: Duration, retries: u32) {
    let Some(hwnd) = subclassed_hwnd() else {
        return;
    };
    if !IS_QUEUED.swap(true, Ordering::AcqRel)
        && !post_ui_thread_task_after(hwnd, delay, move |_| read_or_retry(retries))
    {
        IS_QUEUED.store(false, Ordering::Release);
    }
}

fn read_or_retry(retries: u32) {
    IS_QUEUED.store(false, Ordering::Release);
    let state = read_shares_activity();
    if let Some(state) = state {
        remember(state);
    }
    if state.flatten().is_none() && retries > 0 {
        queue_read(RETRY_INTERVAL, retries - 1);
    }
}

pub fn set_user_setting_hook_target() -> *const c_void {
    sunrise_set_user_setting_detour as *const c_void
}

pub fn install_set_user_setting_orig_ptr(orig: *mut c_void) {
    ORIG_SET_USER_SETTING.store(orig, Ordering::Release);
}

pub unsafe extern "C" fn sunrise_set_user_setting_detour(
    out: *mut c_void,
    client: *mut c_void,
    change: *mut c_void,
    error: *mut c_void,
    make_error: *mut c_void,
) -> *mut c_void {
    sunrise_abi::ffi_guard!(
        "sunrise_set_user_setting_detour",
        {
        let orig = ORIG_SET_USER_SETTING.load(Ordering::Acquire);
        if orig.is_null() {
            return out;
        }
        let orig: FnSetUserSetting = unsafe { std::mem::transmute(orig) };
        let returned = unsafe { orig(out, client, change, error, make_error) };
        refresh_shows_activity();
        returned
    },
        fallback => out,
    )
}

pub fn apply_user_settings_hook_target() -> *const c_void {
    sunrise_apply_user_settings_detour as *const c_void
}

pub fn install_apply_user_settings_orig_ptr(orig: *mut c_void) {
    ORIG_APPLY_USER_SETTINGS.store(orig, Ordering::Release);
}

pub unsafe extern "C" fn sunrise_apply_user_settings_detour(
    data: *mut c_void,
    kind: u8,
    text: *const u8,
    len: usize,
    is_partial: usize,
    events: *mut c_void,
    flag: usize,
    checks_version: usize,
) -> *mut c_void {
    let done = Cell::new(None);
    sunrise_abi::ffi_guard!(
        "sunrise_apply_user_settings_detour",
        {
            let orig = ORIG_APPLY_USER_SETTINGS.load(Ordering::Acquire);
            if orig.is_null() {
                return std::ptr::null_mut();
            }
            let orig: FnApplyUserSettings = unsafe { std::mem::transmute(orig) };
            let returned =
                unsafe { orig(data, kind, text, len, is_partial, events, flag, checks_version) };
        done.set(Some(returned));
            if kind == PRELOADED_SETTINGS {
                refresh_shows_activity();
            }
            returned
        },
        fallback => done.get().unwrap_or(std::ptr::null_mut())
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const SETTINGS_OFF: usize = 8;
    const LOADED_OFF: usize = 16;
    const SESSION_OFF: usize = 24;
    const ACCOUNT: Account = Account {
        record: 0,
        client: 0x5000,
        id: [42, 7],
    };

    static DATA: Mutex<[u64; 4]> = Mutex::new([0; 4]);
    static SWITCHED: Mutex<Vec<([u64; 3], u8, u8)>> = Mutex::new(Vec::new());
    static TEST: Mutex<()> = Mutex::new(());

    unsafe extern "C" fn switch(
        switch: *const Switch,
        on: u8,
        _window: *mut c_void,
        _app: *mut c_void,
    ) {
        let switch = unsafe { &*switch };
        SWITCHED.lock().push((switch.account, switch.changes_status, on));
        DATA.lock()[1] = on.into();
    }

    unsafe extern "C" fn read(
        data: *mut AccountData,
        client: *const usize,
        _from: *const SourceLocation,
    ) {
        crate::test_support::catch_ffi_mock_panic((), || {
            assert_eq!(unsafe { *client }, ACCOUNT.client);
            DATA.lock()[0] += 1;
            unsafe { (*data).0[0] = DATA.data_ptr() as usize };
        });
    }

    unsafe extern "C" fn drop_lock(_data: *mut AccountData) {
        DATA.lock()[0] -= 1;
    }

    unsafe extern "C" fn is_on(settings: usize) -> u8 {
        crate::test_support::catch_ffi_mock_panic(0, || {
            assert_eq!(DATA.lock()[0], 1, "read without the lock");
            unsafe { *(settings as *const u64) as u8 }
        })
    }

    fn share() -> ShareActivity {
        ShareActivity {
            switch,
            read,
            drop: drop_lock,
            is_on,
            settings_off: SETTINGS_OFF,
            loaded_off: LOADED_OFF,
            session_off: SESSION_OFF,
        }
    }

    #[test]
    fn the_switch_is_only_used_for_a_change_and_leaves_the_status_alone() {
        let _guard = TEST.lock();
        let _mock_guard = crate::test_support::FfiMockPanicGuard::new();
        *DATA.lock() = [0, 1, 1, NO_SESSION];
        SWITCHED.lock().clear();
        let null = std::ptr::null_mut();
        for on in [true, false, false, true] {
            unsafe { share().set(on, ACCOUNT, null, null) };
            crate::test_support::assert_no_ffi_mock_panic();
            assert_eq!(unsafe { share().is_on(ACCOUNT) }, Some(on));
            crate::test_support::assert_no_ffi_mock_panic();
        }
        assert_eq!(
            *SWITCHED.lock(),
            [([0x5000, 42, 7], 0, 0), ([0x5000, 42, 7], 0, 1)]
        );
        assert_eq!(DATA.lock()[0], 0, "a lock was kept");
    }

    #[test]
    fn discords_defaults_are_not_the_users_choice() {
        let _guard = TEST.lock();
        let _mock_guard = crate::test_support::FfiMockPanicGuard::new();
        *DATA.lock() = [0, 1, 0, NO_SESSION];
        SWITCHED.lock().clear();
        let null = std::ptr::null_mut();
        assert_eq!(unsafe { share().is_on(ACCOUNT) }, None);
        crate::test_support::assert_no_ffi_mock_panic();
        for on in [true, false] {
            unsafe { share().set(on, ACCOUNT, null, null) };
            crate::test_support::assert_no_ffi_mock_panic();
        }
        assert!(SWITCHED.lock().is_empty());
        assert_eq!(DATA.lock()[0], 0, "a lock was kept");
    }

    #[test]
    fn settings_that_came_with_the_login_are_known() {
        let _guard = TEST.lock();
        let _mock_guard = crate::test_support::FfiMockPanicGuard::new();
        for is_on in [true, false] {
            *DATA.lock() = [0, is_on.into(), 0, 32];
            assert_eq!(unsafe { share().is_on(ACCOUNT) }, Some(is_on));
            crate::test_support::assert_no_ffi_mock_panic();
        }
    }

    #[test]
    fn settings_from_the_server_reach_discord_unchanged() {
        unsafe extern "C" fn orig(
            data: *mut c_void,
            kind: u8,
            text: *const u8,
            len: usize,
            is_partial: usize,
            events: *mut c_void,
            flag: usize,
            checks_version: usize,
        ) -> *mut c_void {
            crate::test_support::catch_ffi_mock_panic(std::ptr::null_mut(), || {
                let given = [data as usize, kind.into(), text as usize, len, is_partial];
                assert_eq!(given, [1, 2, 3, 4, 5]);
                assert_eq!([events as usize, flag, checks_version], [6, 7, 8]);
                9 as *mut c_void
            })
        }
        let _mock_guard = crate::test_support::FfiMockPanicGuard::new();
        install_apply_user_settings_orig_ptr(orig as *mut c_void);
        let returned = unsafe {
            let (data, text) = (1 as *mut c_void, 3 as *const u8);
            sunrise_apply_user_settings_detour(data, 2, text, 4, 5, 6 as *mut c_void, 7, 8)
        };
        install_apply_user_settings_orig_ptr(std::ptr::null_mut());
        crate::test_support::assert_no_ffi_mock_panic();
        assert_eq!(returned as usize, 9);
    }

    #[test]
    fn a_new_window_does_not_wait_for_the_old_one() {
        let _guard = TEST.lock();
        IS_QUEUED.store(true, Ordering::Release);
        window_opened();
        assert!(!IS_QUEUED.load(Ordering::Acquire));
    }

    #[test]
    fn plugins_hear_about_a_new_state_once() {
        let _guard = TEST.lock();
        static HEARD: Mutex<Vec<Option<bool>>> = Mutex::new(Vec::new());
        register_shows_activity_callback(|state| HEARD.lock().push(state));
        for state in [None, Some(true), Some(true), Some(false), None, None] {
            remember(state);
            assert_eq!(shows_activity(), state);
        }
        assert_eq!(*HEARD.lock(), [Some(true), Some(false), None]);
        *ON_CHANGE.lock() = None;
    }

    #[test]
    fn changing_a_setting_returns_what_discord_returned() {
        unsafe extern "C" fn orig(
            out: *mut c_void,
            client: *mut c_void,
            change: *mut c_void,
            error: *mut c_void,
            make_error: *mut c_void,
        ) -> *mut c_void {
            crate::test_support::catch_ffi_mock_panic(out, || {
                let given = [out, client, change, error, make_error].map(|word| word as usize);
                assert_eq!(given, [1, 2, 3, 4, 5]);
                6 as *mut c_void
            })
        }
        let _mock_guard = crate::test_support::FfiMockPanicGuard::new();
        let call = || unsafe {
            let word = |at: usize| at as *mut c_void;
            sunrise_set_user_setting_detour(word(1), word(2), word(3), word(4), word(5)) as usize
        };
        install_set_user_setting_orig_ptr(orig as *mut c_void);
        let returned = call();
        install_set_user_setting_orig_ptr(std::ptr::null_mut());
        crate::test_support::assert_no_ffi_mock_panic();
        assert_eq!(returned, 6);
        assert_eq!(call(), 1);
    }
}
