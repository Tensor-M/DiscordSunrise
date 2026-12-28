use parking_lot::Mutex;
use std::ffi::c_void;
use std::time::Duration;
use sunrise_abi::{
    AccountAction, LocatorTable, OFF_ACCOUNT_CLIENT, OFF_ACCOUNT_COUNT, OFF_ACCOUNT_ID,
    RVA_ACCOUNT_GENERATION, RVA_ACCOUNTS, RVA_FIRST_ACCOUNT,
};

use crate::ffi_guard::{checked_aligned_user_ptr, checked_read_at, checked_user_add};
use crate::redraw::{AppUpdateBindings, with_app_update};
use crate::share_activity::{ShareActivity, refresh_shows_activity};
use crate::wndproc::{post_ui_thread_task, post_ui_thread_task_after, subclassed_hwnd};

const RETRY_INTERVAL: Duration = Duration::from_millis(20);
const MAX_RETRIES: u32 = 10;

type FnAccounts = unsafe extern "C" fn(app: *mut c_void) -> usize;
type FnFirstAccount = unsafe extern "C" fn(accounts: usize) -> usize;
type FnAccountGeneration = unsafe extern "C" fn(client: usize) -> u64;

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
    share_activity: Option<ShareActivity>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Account {
    pub record: usize,
    pub client: usize,
    pub id: [u64; 2],
}

static BINDINGS: Mutex<Option<Bindings>> = Mutex::new(None);

pub fn install_account_actions_from_locators(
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
    let function = |key: &str| {
        locators
            .rva(key)
            .filter(|rva| *rva > 0)
            .and_then(|rva| wrap(module_base.saturating_add(rva as usize)))
    };
    let accounts = function(RVA_ACCOUNTS)?;
    let first_account = function(RVA_FIRST_ACCOUNT)?;
    let generation = function(RVA_ACCOUNT_GENERATION)?;
    let share_activity = ShareActivity::find(locators, &function);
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
        share_activity,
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
                unsafe { share_activity.set(on, account, window, app) };
                refresh_shows_activity();
            }
        }
    }
}

pub(crate) fn account_bindings() -> Option<AccountBindings> {
    BINDINGS.lock().map(|bindings| bindings.account)
}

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

pub(crate) fn read_shares_activity() -> Option<Option<bool>> {
    let bindings = *BINDINGS.lock();
    let Some((bindings, share_activity)) = bindings.and_then(|b| Some((b, b.share_activity?)))
    else {
        return Some(None);
    };
    let mut state = None;
    with_account(bindings.account, |account, _window, _app| {
        state = account.and_then(|account| unsafe { share_activity.is_on(account) });
    })
    .then_some(state)
}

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
        checked_aligned_user_ptr::<usize>(accounts)?;
        if checked_read_at::<usize>(accounts, bindings.count_off) != Some(1) {
            return None;
        }
        let account = (bindings.first_account)(accounts);
        checked_aligned_user_ptr::<usize>(account)?;
        let client_slot = checked_user_add(account, bindings.client_off)?;
        checked_aligned_user_ptr::<usize>(client_slot)?;
        let client = checked_read_at::<usize>(client_slot, 0)?;
        checked_aligned_user_ptr::<usize>(client)?;
        let id = checked_read_at::<u64>(account, bindings.id_off)?;
        Some(Account {
            record: account,
            client,
            id: [id, (bindings.generation)(client_slot)],
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ffi_guard::{MAX_VALID_USER_PTR, MIN_VALID_USER_PTR};
    use crate::redraw::read_at;
    use crate::test_support::{
        mock_accounts_identity, mock_app_update_bindings, mock_first_account_identity,
        mock_first_account_null,
    };

    const COUNT_AT: usize = 1;
    const CLIENT_AT: usize = 2;
    const ID_AT: usize = 3;
    const VALID_CLIENT_ADDR: usize = MIN_VALID_USER_PTR + 0x5000;

    unsafe extern "C" fn generation(client: usize) -> u64 {
        unsafe { read_at::<u64>(client, 0) + 1 }
    }

    fn bindings() -> AccountBindings {
        AccountBindings {
            app: mock_app_update_bindings(),
            accounts: mock_accounts_identity,
            first_account: mock_first_account_identity,
            generation,
            count_off: COUNT_AT * 8,
            client_off: CLIENT_AT * 8,
            id_off: ID_AT * 8,
        }
    }

    fn find(count: u64, bindings: AccountBindings) -> Option<(usize, [u64; 2])> {
        let mut memory = [0, count, VALID_CLIENT_ADDR as u64, 42];
        let account = unsafe { only_account(bindings, memory.as_mut_ptr().cast()) }?;
        assert_eq!(account.record, memory.as_ptr() as usize);
        Some((account.client, account.id))
    }

    #[test]
    fn an_account_is_only_used_if_it_is_the_only_one() {
        assert_eq!(
            find(1, bindings()),
            Some((VALID_CLIENT_ADDR, [42, (VALID_CLIENT_ADDR + 1) as u64]))
        );
        assert_eq!(find(0, bindings()), None);
        assert_eq!(find(2, bindings()), None);
        let nobody = AccountBindings {
            first_account: mock_first_account_null,
            ..bindings()
        };
        assert_eq!(find(1, nobody), None);
        assert_eq!(
            unsafe { only_account(bindings(), std::ptr::null_mut()) },
            None
        );
    }

    #[test]
    fn only_account_rejects_null_out_of_range_overflowing_and_misaligned_addresses() {
        // Out-of-range and misaligned `accounts` pointers.
        assert_eq!(
            unsafe { only_account(bindings(), (MIN_VALID_USER_PTR - 8) as *mut c_void) },
            None
        );
        assert_eq!(
            unsafe { only_account(bindings(), (MAX_VALID_USER_PTR + 1) as *mut c_void) },
            None
        );
        let mut memory = [0u64, 1, VALID_CLIENT_ADDR as u64, 42];
        let misaligned = unsafe { (memory.as_mut_ptr() as *mut u8).add(1) }.cast::<c_void>();
        assert_eq!(unsafe { only_account(bindings(), misaligned) }, None);

        // Out-of-range and misaligned `first_account` pointers.
        unsafe extern "C" fn low_account(_: usize) -> usize {
            MIN_VALID_USER_PTR - 8
        }
        unsafe extern "C" fn high_account(_: usize) -> usize {
            MAX_VALID_USER_PTR + 1
        }
        unsafe extern "C" fn misaligned_account(accounts: usize) -> usize {
            accounts + 1
        }
        for first_account in [low_account, high_account, misaligned_account] {
            let b = AccountBindings { first_account, ..bindings() };
            assert_eq!(find(1, b), None);
        }

        // Overflowing offsets for count_off, client_off, and id_off.
        assert_eq!(find(1, AccountBindings { count_off: usize::MAX, ..bindings() }), None);
        assert_eq!(find(1, AccountBindings { client_off: usize::MAX, ..bindings() }), None);
        assert_eq!(find(1, AccountBindings { id_off: usize::MAX, ..bindings() }), None);

        // Misaligned client_off.
        assert_eq!(find(1, AccountBindings { client_off: CLIENT_AT * 8 + 1, ..bindings() }), None);

        // Null, below-min, above-max, and misaligned `account.client` values.
        for bad_client in [
            0u64,
            0x5000,
            (MIN_VALID_USER_PTR - 8) as u64,
            (MAX_VALID_USER_PTR + 1) as u64,
            (VALID_CLIENT_ADDR + 1) as u64,
        ] {
            let mut bad_mem = [0u64, 1, bad_client, 42];
            assert_eq!(
                unsafe { only_account(bindings(), bad_mem.as_mut_ptr().cast()) },
                None
            );
        }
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
