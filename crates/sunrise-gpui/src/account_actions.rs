//! Changes something on the account that is signed in, through the functions behind Discord's own
//! switches. Discord saves it with its own login, which Sunrise never sees.

use parking_lot::Mutex;
use std::ffi::c_void;
use std::time::Duration;
use sunrise_abi::{
    AccountAction, LocatorTable, OFF_ACCOUNT_CLIENT, OFF_ACCOUNT_COUNT, OFF_ACCOUNT_ID,
    RVA_ACCOUNT_GENERATION, RVA_ACCOUNTS, RVA_FIRST_ACCOUNT, RVA_SHARE_ACTIVITY,
};

use crate::redraw::{AppUpdateBindings, read_at, with_app_update};
use crate::wndproc::{post_ui_thread_task, post_ui_thread_task_after, subclassed_hwnd};

const RETRY_INTERVAL: Duration = Duration::from_millis(20);
const MAX_RETRIES: u32 = 10;

type FnAccounts = unsafe extern "C" fn(app: *mut c_void) -> usize;
type FnFirstAccount = unsafe extern "C" fn(accounts: usize) -> usize;
type FnAccountGeneration = unsafe extern "C" fn(client: usize) -> u64;
type FnShareActivity = unsafe extern "C" fn(
    switch: *const ShareSwitch,
    on: u8,
    window: *mut c_void,
    app: *mut c_void,
);

#[derive(Clone, Copy)]
pub(crate) struct AccountBindings {
    app: AppUpdateBindings,
    accounts: FnAccounts,
    first_account: FnFirstAccount,
    generation: FnAccountGeneration,
    count_off: usize,
    client_off: usize,
    id_off: usize,
}

#[derive(Clone, Copy)]
struct Bindings {
    account: AccountBindings,
    /// Each action is off by itself if its function was not found.
    share_activity: Option<FnShareActivity>,
}

/// The account that is signed in. Only good until the update it came with is over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Account {
    /// What Discord's `Arc` of the client points to. Discord's functions take their own count.
    pub client: usize,
    pub id: [u64; 2],
}

/// What Discord's own "Share my activity" switch remembers.
#[repr(C)]
struct ShareSwitch {
    account: [u64; 3],
    changes_status: u8,
}

static BINDINGS: Mutex<Option<Bindings>> = Mutex::new(None);

pub fn install_account_actions_from_locators(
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
    let function = |key: &str| {
        locators
            .rva(key)
            .filter(|rva| *rva > 0)
            .map(|rva| wrap(module_base.saturating_add(rva as usize)))
    };
    let accounts = function(RVA_ACCOUNTS)?;
    let first_account = function(RVA_FIRST_ACCOUNT)?;
    let generation = function(RVA_ACCOUNT_GENERATION)?;
    let share_activity = function(RVA_SHARE_ACTIVITY);
    Some(Bindings {
        account: AccountBindings {
            app: AppUpdateBindings::from_locators(module_base, locators, &wrap)?,
            accounts: unsafe { std::mem::transmute::<usize, FnAccounts>(accounts) },
            first_account: unsafe { std::mem::transmute::<usize, FnFirstAccount>(first_account) },
            generation: unsafe { std::mem::transmute::<usize, FnAccountGeneration>(generation) },
            count_off: locators.offset(OFF_ACCOUNT_COUNT)?,
            client_off: locators.offset(OFF_ACCOUNT_CLIENT)?,
            id_off: locators.offset(OFF_ACCOUNT_ID)?,
        },
        share_activity: share_activity
            .map(|share| unsafe { std::mem::transmute::<usize, FnShareActivity>(share) }),
    })
}

impl Bindings {
    fn can_run(&self, action: AccountAction) -> bool {
        match action {
            AccountAction::ShowActivity(_) => self.share_activity.is_some(),
        }
    }

    unsafe fn run(
        &self,
        action: AccountAction,
        account: Account,
        window: *mut c_void,
        app: *mut c_void,
    ) {
        match action {
            AccountAction::ShowActivity(on) => {
                let Some(share_activity) = self.share_activity else {
                    return;
                };
                let switch = ShareSwitch {
                    account: [account.client as u64, account.id[0], account.id[1]],
                    changes_status: 0,
                };
                unsafe { share_activity(&switch, on.into(), window, app) };
            }
        }
    }
}

pub(crate) fn account_bindings() -> Option<AccountBindings> {
    BINDINGS.lock().map(|bindings| bindings.account)
}

/// Runs `action` on Discord's UI thread. False if this version of Discord cannot do it.
///
/// Every caller has to make sure that the user asked for it with a click.
pub fn run_account_action(action: AccountAction) -> bool {
    let can_run = BINDINGS.lock().is_some_and(|bindings| bindings.can_run(action));
    match subclassed_hwnd().filter(|_| can_run) {
        Some(hwnd) => post_ui_thread_task(hwnd, move |_| run_or_retry(action, MAX_RETRIES)),
        None => false,
    }
}

fn run_or_retry(action: AccountAction, retries: u32) {
    let bindings = *BINDINGS.lock();
    let Some(bindings) = bindings else {
        return;
    };
    let is_done = with_account(bindings.account, |account, window, app| match account {
        Some(account) => unsafe { bindings.run(action, account, window, app) },
        None => tracing::warn!(?action, "it is not clear which account this is for"),
    });
    if let Some(hwnd) = subclassed_hwnd().filter(|_| !is_done && retries > 0) {
        post_ui_thread_task_after(hwnd, RETRY_INTERVAL, move |_| run_or_retry(action, retries - 1));
    }
}

/// Runs `update` with the account that is signed in, Discord's window and its App. There is no
/// account while nobody is signed in, and while several accounts have a window. False while
/// Discord is busy with an update of its own.
pub(crate) fn with_account(
    bindings: AccountBindings,
    update: impl FnOnce(Option<Account>, *mut c_void, *mut c_void),
) -> bool {
    with_app_update(bindings.app, |window, app| {
        update(unsafe { only_account(bindings, app) }, window, app);
    })
}

unsafe fn only_account(bindings: AccountBindings, app: *mut c_void) -> Option<Account> {
    unsafe {
        let accounts = (bindings.accounts)(app);
        if accounts == 0 || read_at::<usize>(accounts, bindings.count_off) != 1 {
            return None;
        }
        let account = (bindings.first_account)(accounts);
        if account == 0 {
            return None;
        }
        let client = account + bindings.client_off;
        Some(Account {
            client: read_at(client, 0),
            id: [
                read_at(account, bindings.id_off),
                (bindings.generation)(client),
            ],
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const COUNT_AT: usize = 1;
    const CLIENT_AT: usize = 2;
    const ID_AT: usize = 3;

    unsafe extern "C" fn accounts(app: *mut c_void) -> usize {
        app as usize
    }

    unsafe extern "C" fn first_account(accounts: usize) -> usize {
        accounts
    }

    unsafe extern "C" fn no_account(_accounts: usize) -> usize {
        0
    }

    unsafe extern "C" fn generation(client: usize) -> u64 {
        unsafe { read_at::<u64>(client, 0) + 1 }
    }

    unsafe extern "C" fn finish_update(_app: *mut c_void) {}

    unsafe extern "C" fn drop_borrow(_guard: *const crate::redraw::AppRefMut) {}

    fn bindings() -> AccountBindings {
        AccountBindings {
            app: AppUpdateBindings {
                pending_updates_off: 0,
                finish_update,
                drop_borrow,
            },
            accounts,
            first_account,
            generation,
            count_off: COUNT_AT * 8,
            client_off: CLIENT_AT * 8,
            id_off: ID_AT * 8,
        }
    }

    fn find(count: u64, bindings: AccountBindings) -> Option<Account> {
        let mut memory = [0, count, 0x5000, 42];
        unsafe { only_account(bindings, memory.as_mut_ptr().cast()) }
    }

    #[test]
    fn an_account_is_only_used_if_it_is_the_only_one() {
        let account = Account {
            client: 0x5000,
            id: [42, 0x5001],
        };
        assert_eq!(find(1, bindings()), Some(account));
        assert_eq!(find(0, bindings()), None);
        assert_eq!(find(2, bindings()), None);
        let nobody = AccountBindings {
            first_account: no_account,
            ..bindings()
        };
        assert_eq!(find(1, nobody), None);
        assert_eq!(
            unsafe { only_account(bindings(), std::ptr::null_mut()) },
            None
        );
    }

    #[test]
    fn the_switch_gets_the_account_and_leaves_the_status_alone() {
        use std::sync::Mutex;
        static SEEN: Mutex<Vec<([u64; 3], u8, u8)>> = Mutex::new(Vec::new());
        unsafe extern "C" fn share(
            switch: *const ShareSwitch,
            on: u8,
            _window: *mut c_void,
            _app: *mut c_void,
        ) {
            let switch = unsafe { &*switch };
            let seen = (switch.account, switch.changes_status, on);
            SEEN.lock().unwrap().push(seen);
        }
        let bindings = Bindings {
            account: bindings(),
            share_activity: Some(share),
        };
        let account = Account {
            client: 0x5000,
            id: [42, 7],
        };
        let null = std::ptr::null_mut();
        for on in [true, false] {
            unsafe { bindings.run(AccountAction::ShowActivity(on), account, null, null) };
        }
        assert_eq!(
            *SEEN.lock().unwrap(),
            [([0x5000, 42, 7], 0, 1), ([0x5000, 42, 7], 0, 0)]
        );
    }

    #[test]
    fn an_action_without_its_function_is_off() {
        let bindings = Bindings {
            account: bindings(),
            share_activity: None,
        };
        assert!(!bindings.can_run(AccountAction::ShowActivity(true)));
        assert!(!run_account_action(AccountAction::ShowActivity(true)));
    }
}
