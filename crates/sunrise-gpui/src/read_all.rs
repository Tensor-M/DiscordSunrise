use parking_lot::Mutex;
use std::ffi::c_void;
use std::time::Duration;
use sunrise_abi::{
    LocatorTable, OFF_MARK_CHANNELS_STATE, RVA_MARK_CHANNELS_READ, RVA_MARK_SERVERS_READ,
    RVA_SERVERS_UNREAD,
};

use crate::account_actions::{Account, AccountBindings, account_bindings, with_account};
use crate::wndproc::{post_ui_thread_task, post_ui_thread_task_after, subclassed_hwnd};

const RETRY_INTERVAL: Duration = Duration::from_millis(20);
const MAX_RETRIES: u32 = 10;
const TASK_WORDS: usize = 0x1000 / 8;
const RESULT_WORDS: usize = 32;
const TASK_DONE: u8 = 1;
const RESULT_OK: u32 = u32::MAX;

type FnServersUnread =
    unsafe extern "C" fn(client: *const usize, servers: *const u64, len: usize) -> u8;
type FnMarkServersRead = unsafe extern "C" fn(
    client: *const usize,
    account: u64,
    generation: u64,
    servers: *const u64,
    len: usize,
    app: *mut c_void,
);
type FnMarkChannelsRead = unsafe extern "C" fn(result: *mut u64, task: *mut u64) -> *mut u64;

#[derive(Clone, Copy)]
struct Bindings {
    servers_unread: FnServersUnread,
    mark_servers: FnMarkServersRead,
    mark_channels: FnMarkChannelsRead,
    state_off: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReadTargets {
    pub servers: Vec<u64>,
    pub dms: Vec<u64>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Marked {
    pub servers: usize,
    pub dms: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadMode {
    Mark,
    Count,
}

struct Job {
    targets: ReadTargets,
    mode: ReadMode,
    done: Box<dyn FnOnce(Option<Marked>) + Send>,
}

static BINDINGS: Mutex<Option<Bindings>> = Mutex::new(None);

pub fn install_read_all_from_locators(
    module_base: usize,
    locators: &LocatorTable,
    wrap: impl Fn(usize) -> Option<usize>,
) -> bool {
    let function = |key: &str| {
        let rva = locators.rva(key).filter(|rva| *rva > 0)?;
        wrap(module_base.saturating_add(rva as usize))
    };
    let find = || {
        let servers_unread = function(RVA_SERVERS_UNREAD)?;
        let mark_servers = function(RVA_MARK_SERVERS_READ)?;
        let mark_channels = function(RVA_MARK_CHANNELS_READ)?;
        let state_off = locators.offset(OFF_MARK_CHANNELS_STATE)?;
        (state_off < TASK_WORDS * 8).then(|| unsafe {
            Bindings {
                servers_unread: std::mem::transmute::<usize, FnServersUnread>(servers_unread),
                mark_servers: std::mem::transmute::<usize, FnMarkServersRead>(mark_servers),
                mark_channels: std::mem::transmute::<usize, FnMarkChannelsRead>(mark_channels),
                state_off,
            }
        })
    };
    let bindings = find();
    let is_found = bindings.is_some();
    *BINDINGS.lock() = bindings;
    is_found
}

pub fn mark_read(
    targets: ReadTargets,
    mode: ReadMode,
    done: impl FnOnce(Option<Marked>) + Send + 'static,
) -> bool {
    let (Some(bindings), Some(account), Some(hwnd)) =
        (*BINDINGS.lock(), account_bindings(), subclassed_hwnd())
    else {
        return false;
    };
    let job = Job {
        targets,
        mode,
        done: Box::new(done),
    };
    post_ui_thread_task(hwnd, move |_| run_or_retry(bindings, account, job, MAX_RETRIES))
}

fn run_or_retry(bindings: Bindings, account: AccountBindings, job: Job, retries: u32) {
    let mut marked = None;
    let was_free = with_account(account, |account, _window, app| {
        marked = account
            .map(|account| unsafe { run(bindings, account, &job.targets, job.mode, app) });
    });
    match subclassed_hwnd().filter(|_| !was_free && retries > 0) {
        Some(hwnd) => {
            post_ui_thread_task_after(hwnd, RETRY_INTERVAL, move |_| {
                run_or_retry(bindings, account, job, retries - 1);
            });
        }
        None => (job.done)(marked),
    }
}

unsafe fn run(
    bindings: Bindings,
    account: Account,
    targets: &ReadTargets,
    mode: ReadMode,
    app: *mut c_void,
) -> Marked {
    let client: *const usize = &account.client;
    let is_unread =
        |server: &&u64| unsafe { (bindings.servers_unread)(client, *server, 1) } & 1 == 1;
    let servers: Vec<u64> = targets.servers.iter().filter(is_unread).copied().collect();
    if mode == ReadMode::Count {
        return Marked {
            servers: servers.len(),
            dms: targets.dms.len(),
        };
    }
    if !servers.is_empty() {
        let [id, generation] = account.id;
        unsafe {
            (bindings.mark_servers)(client, id, generation, servers.as_ptr(), servers.len(), app);
        }
    }
    Marked {
        servers: servers.len(),
        dms: unsafe { mark_channels(bindings, account.client, &targets.dms) },
    }
}

unsafe fn mark_channels(bindings: Bindings, client: usize, channels: &[u64]) -> usize {
    if channels.is_empty() {
        return 0;
    }
    let client = Box::new(client);
    let channels = channels.to_vec().into_boxed_slice();
    let mut task = Box::new([0u64; TASK_WORDS]);
    task[0] = std::ptr::from_ref(client.as_ref()) as u64;
    task[1] = channels.as_ptr() as u64;
    task[2] = channels.len() as u64;
    let mut result = [0u64; RESULT_WORDS];
    unsafe { (bindings.mark_channels)(result.as_mut_ptr(), task.as_mut_ptr()) };
    let state = unsafe { *task.as_ptr().cast::<u8>().add(bindings.state_off) };
    if state != TASK_DONE || result[0] as u32 != RESULT_OK {
        tracing::warn!(state, "Discord did not finish marking the DMs as read");
        std::mem::forget(task);
        std::mem::forget(client);
        std::mem::forget(channels);
        return 0;
    }
    result[1] as usize
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    const STATE_OFF: usize = 0x1C0;
    const CLIENT: usize = 0x5000;

    #[derive(Debug, PartialEq, Eq)]
    enum Call {
        Servers(usize, [u64; 2], Vec<u64>, usize),
        Channels(usize, Vec<u64>),
    }

    thread_local! {
        static CALLS: RefCell<Vec<Call>> = const { RefCell::new(Vec::new()) };
        static PENDING_TASK: Cell<*mut u64> = const { Cell::new(std::ptr::null_mut()) };
    }

    unsafe extern "C" fn odd_is_unread(_client: *const usize, servers: *const u64, len: usize) -> u8 {
        crate::test_support::catch_ffi_mock_panic(0, || {
            assert_eq!(len, 1);
            unsafe { (*servers % 2) as u8 }
        })
    }

    unsafe extern "C" fn mark_servers(
        client: *const usize,
        account: u64,
        generation: u64,
        servers: *const u64,
        len: usize,
        app: *mut c_void,
    ) {
        let servers = unsafe { std::slice::from_raw_parts(servers, len) }.to_vec();
        let call = Call::Servers(unsafe { *client }, [account, generation], servers, app as usize);
        CALLS.with_borrow_mut(|calls| calls.push(call));
    }

    unsafe extern "C" fn mark_two_channels(result: *mut u64, task: *mut u64) -> *mut u64 {
        crate::test_support::catch_ffi_mock_panic(result, || {
            unsafe {
                assert_eq!(*task.cast::<u8>().add(STATE_OFF), 0);
                let [client, channels, len] = *task.cast::<[usize; 3]>();
                let channels = std::slice::from_raw_parts(channels as *const u64, len).to_vec();
                let call = Call::Channels(*(client as *const usize), channels);
                CALLS.with_borrow_mut(|calls| calls.push(call));
                *task.cast::<u8>().add(STATE_OFF) = TASK_DONE;
                result.cast::<u32>().write(RESULT_OK);
                result.add(1).write(2);
            }
            result
        })
    }

    unsafe extern "C" fn never_done(result: *mut u64, task: *mut u64) -> *mut u64 {
        PENDING_TASK.set(task);
        result
    }

    fn bindings() -> Bindings {
        Bindings {
            servers_unread: odd_is_unread,
            mark_servers,
            mark_channels: mark_two_channels,
            state_off: STATE_OFF,
        }
    }

    fn run_with(bindings: Bindings, targets: ReadTargets, mode: ReadMode) -> (Marked, Vec<Call>) {
        let _mock_guard = crate::test_support::FfiMockPanicGuard::new();
        let account = Account {
            record: 0,
            client: CLIENT,
            id: [42, 7],
        };
        let marked = unsafe { run(bindings, account, &targets, mode, 0x99 as *mut c_void) };
        crate::test_support::assert_no_ffi_mock_panic();
        (marked, CALLS.take())
    }

    #[test]
    fn all_unread_servers_go_into_one_call_and_all_dms_into_another() {
        let targets = ReadTargets {
            servers: vec![1, 2, 3],
            dms: vec![10, 11, 12],
        };
        let (marked, calls) = run_with(bindings(), targets, ReadMode::Mark);
        assert_eq!(marked, Marked { servers: 2, dms: 2 });
        assert_eq!(
            calls,
            [
                Call::Servers(CLIENT, [42, 7], vec![1, 3], 0x99),
                Call::Channels(CLIENT, vec![10, 11, 12]),
            ]
        );
    }

    #[test]
    fn nothing_is_called_if_nothing_is_unread() {
        let targets = ReadTargets {
            servers: vec![2, 4],
            dms: Vec::new(),
        };
        let (marked, calls) = run_with(bindings(), targets, ReadMode::Mark);
        assert_eq!((marked, calls), (Marked::default(), Vec::new()));
    }

    #[test]
    fn counting_marks_nothing() {
        let targets = ReadTargets {
            servers: vec![1, 2, 3],
            dms: vec![10],
        };
        let (marked, calls) = run_with(bindings(), targets, ReadMode::Count);
        assert_eq!((marked, calls), (Marked { servers: 2, dms: 1 }, Vec::new()));
    }

    #[test]
    fn a_task_that_does_not_finish_counts_as_nothing() {
        let targets = ReadTargets {
            servers: Vec::new(),
            dms: vec![10],
        };
        let bindings = Bindings {
            mark_channels: never_done,
            ..bindings()
        };
        let (marked, _) = run_with(bindings, targets, ReadMode::Mark);
        assert_eq!(marked, Marked::default());
    }

    #[test]
    fn pending_task_keeps_client_and_channels_alive_after_run_returns() {
        PENDING_TASK.set(std::ptr::null_mut());
        let expected_dms = vec![10, 11, 12];
        let marked = {
            let targets = ReadTargets {
                servers: Vec::new(),
                dms: expected_dms.clone(),
            };
            let bindings = Bindings {
                mark_channels: never_done,
                ..bindings()
            };
            let (marked, _) = run_with(bindings, targets, ReadMode::Mark);
            marked
        };
        assert_eq!(marked, Marked::default());

        // Churn stack and heap allocations after `run` returned and `ReadTargets` dropped.
        let _stack_churn = [0xAAusize; 64];
        let _heap_churn: Vec<Vec<u64>> = (0..16).map(|_| vec![0xDEAD_BEEF; 3]).collect();

        let task = PENDING_TASK.get();
        assert!(!task.is_null());
        unsafe {
            let [client_ptr, channels_ptr, len] = *task.cast::<[usize; 3]>();
            assert_eq!(*(client_ptr as *const usize), CLIENT);
            let channels = std::slice::from_raw_parts(channels_ptr as *const u64, len);
            assert_eq!(channels, expected_dms.as_slice());
        }
    }

    #[test]
    fn it_is_off_in_a_discord_that_was_not_recognized() {
        let locators = LocatorTable::default();
        assert!(!install_read_all_from_locators(0x1000, &locators, Some));
        let targets = ReadTargets::default();
        assert!(!mark_read(targets, ReadMode::Mark, |_| panic!("nothing ran")));
    }
}
