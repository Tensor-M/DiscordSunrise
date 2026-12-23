//! "Share my activity": whether others see what the user is playing. Read the way Discord's own
//! switch reads it, and only once a plugin has asked.

use parking_lot::Mutex;
use std::ffi::c_void;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU8, Ordering};
use std::time::{Duration, Instant};
use sunrise_abi::{
    LocatorTable, OFF_USER_SETTINGS, RVA_SHARE_ACTIVITY, RVA_SHARES_ACTIVITY,
    RVA_USER_SETTINGS_DROP, RVA_USER_SETTINGS_READ,
};

use crate::account_actions::{Account, read_shares_activity};
use crate::title_bar::SourceLocation;
use crate::wndproc::{post_ui_thread_task_after, subclassed_hwnd};

/// Discord still holds the lock on the settings when it says that they changed.
const SETTLE_TIME: Duration = Duration::from_millis(50);
const RETRY_INTERVAL: Duration = Duration::from_millis(100);
const MAX_RETRIES: u32 = 20;
const SEARCH_INTERVAL: Duration = Duration::from_secs(1);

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

/// What Discord's own switch remembers.
#[repr(C)]
struct Switch {
    account: [u64; 3],
    changes_status: u8,
}

/// Discord's read lock on what it knows about an account. It starts with where that is.
#[repr(C)]
struct AccountData([usize; 8]);

#[derive(Clone, Copy)]
pub(crate) struct ShareActivity {
    switch: FnSwitch,
    read: FnRead,
    drop: FnDrop,
    is_on: FnIsOn,
    settings_off: usize,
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
static LAST_SEARCH: Mutex<Option<Instant>> = Mutex::new(None);
static ON_CHANGE: Mutex<Option<ChangeCallback>> = Mutex::new(None);
static ORIG_SET_USER_SETTING: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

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
        Some(unsafe {
            Self {
                switch: std::mem::transmute::<usize, FnSwitch>(switch),
                read: std::mem::transmute::<usize, FnRead>(read),
                drop: std::mem::transmute::<usize, FnDrop>(drop),
                is_on: std::mem::transmute::<usize, FnIsOn>(is_on),
                settings_off,
            }
        })
    }

    pub(crate) unsafe fn is_on(&self, account: Account) -> bool {
        let mut data = AccountData([0; 8]);
        unsafe {
            (self.read)(&mut data, &account.client, &LOCATION);
            let is_on = (self.is_on)(data.0[0] + self.settings_off);
            (self.drop)(&mut data);
            is_on != 0
        }
    }

    pub(crate) unsafe fn set(
        &self,
        on: bool,
        account: Account,
        window: *mut c_void,
        app: *mut c_void,
    ) {
        if unsafe { self.is_on(account) } == on {
            return;
        }
        let switch = Switch {
            account: [account.client as u64, account.id[0], account.id[1]],
            changes_status: 0,
        };
        unsafe { (self.switch)(&switch, on.into(), window, app) };
    }
}

/// None while it is not known, which is also the case if several accounts are open.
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
    // What changes from here on needs another read.
    IS_QUEUED.store(false, Ordering::Release);
    match read_shares_activity() {
        Some(state) => remember(state),
        None if retries > 0 => queue_read(RETRY_INTERVAL, retries - 1),
        None => {}
    }
}

/// Call after Discord has handled a gateway event.
pub fn gateway_event_handled(name: &str) {
    if !IS_WANTED.load(Ordering::Acquire) {
        return;
    }
    let may_have_changed = matches!(name, "READY" | "USER_SETTINGS_PROTO_UPDATE");
    if may_have_changed || (STATE.load(Ordering::Acquire) == UNKNOWN && is_search_due()) {
        refresh_shows_activity();
    }
}

/// There is no event for when the account and its window are there.
fn is_search_due() -> bool {
    let mut last = LAST_SEARCH.lock();
    let is_due = last.is_none_or(|last| last.elapsed() >= SEARCH_INTERVAL);
    if is_due {
        *last = Some(Instant::now());
    }
    is_due
}

pub fn set_user_setting_hook_target() -> *const c_void {
    sunrise_set_user_setting_detour as *const c_void
}

pub fn install_set_user_setting_orig_ptr(orig: *mut c_void) {
    ORIG_SET_USER_SETTING.store(orig, Ordering::Release);
}

/// Runs for every setting that is changed on this device.
pub unsafe extern "C" fn sunrise_set_user_setting_detour(
    out: *mut c_void,
    client: *mut c_void,
    change: *mut c_void,
    error: *mut c_void,
    make_error: *mut c_void,
) -> *mut c_void {
    let orig = ORIG_SET_USER_SETTING.load(Ordering::Acquire);
    if orig.is_null() {
        return out;
    }
    let orig: FnSetUserSetting = unsafe { std::mem::transmute(orig) };
    let returned = unsafe { orig(out, client, change, error, make_error) };
    refresh_shows_activity();
    returned
}

#[cfg(test)]
mod tests {
    use super::*;

    const SETTINGS_OFF: usize = 8;
    const ACCOUNT: Account = Account {
        client: 0x5000,
        id: [42, 7],
    };

    /// The first number is Discord's lock, the second whether the setting is on.
    static DATA: Mutex<[u64; 2]> = Mutex::new([0, 0]);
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
        assert_eq!(unsafe { *client }, ACCOUNT.client);
        DATA.lock()[0] += 1;
        unsafe { (*data).0[0] = DATA.data_ptr() as usize };
    }

    unsafe extern "C" fn drop_lock(_data: *mut AccountData) {
        DATA.lock()[0] -= 1;
    }

    unsafe extern "C" fn is_on(settings: usize) -> u8 {
        assert_eq!(DATA.lock()[0], 1, "read without the lock");
        unsafe { *(settings as *const u64) as u8 }
    }

    fn share() -> ShareActivity {
        ShareActivity {
            switch,
            read,
            drop: drop_lock,
            is_on,
            settings_off: SETTINGS_OFF,
        }
    }

    #[test]
    fn the_switch_is_only_used_for_a_change_and_leaves_the_status_alone() {
        let _guard = TEST.lock();
        *DATA.lock() = [0, 1];
        SWITCHED.lock().clear();
        let null = std::ptr::null_mut();
        for on in [true, false, false, true] {
            unsafe { share().set(on, ACCOUNT, null, null) };
            assert_eq!(unsafe { share().is_on(ACCOUNT) }, on);
        }
        assert_eq!(
            *SWITCHED.lock(),
            [([0x5000, 42, 7], 0, 0), ([0x5000, 42, 7], 0, 1)]
        );
        assert_eq!(DATA.lock()[0], 0, "a lock was kept");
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
            let given = [out, client, change, error, make_error].map(|word| word as usize);
            assert_eq!(given, [1, 2, 3, 4, 5]);
            6 as *mut c_void
        }
        let call = || unsafe {
            let word = |at: usize| at as *mut c_void;
            sunrise_set_user_setting_detour(word(1), word(2), word(3), word(4), word(5)) as usize
        };
        install_set_user_setting_orig_ptr(orig as *mut c_void);
        assert_eq!(call(), 6);
        install_set_user_setting_orig_ptr(std::ptr::null_mut());
        assert_eq!(call(), 1);
    }
}
