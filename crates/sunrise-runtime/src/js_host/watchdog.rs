use super::memory::PluginMemory;
use crate::error::RuntimeError;
use parking_lot::Mutex;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const MAX_CLOCK_TIME: u32 = 5;

#[derive(Clone, Copy)]
struct Clocks {
    now: fn() -> Duration,
    worked: fn() -> Duration,
}

#[derive(Clone, Copy)]
struct Limits {
    check_from: Duration,
    worked_until: Duration,
    now_until: Duration,
}

#[derive(Clone)]
pub(super) struct WatchdogState {
    clocks: Clocks,
    limits: Arc<Mutex<Option<Limits>>>,
    tripped: Arc<AtomicBool>,
    pub(super) memory: PluginMemory,
    ran_out: Arc<AtomicBool>,
}

impl WatchdogState {
    pub(super) fn new(memory: PluginMemory) -> Self {
        let clocks = Clocks {
            now: clock_time,
            worked: thread_work_time,
        };
        Self::with_clocks(clocks, memory)
    }

    fn with_clocks(clocks: Clocks, memory: PluginMemory) -> Self {
        Self {
            clocks,
            limits: Arc::default(),
            tripped: Arc::default(),
            memory,
            ran_out: Arc::default(),
        }
    }

    pub(super) fn arm(&self, timeout_ms: u64) -> Deadline<'_> {
        self.tripped.store(false, Ordering::Release);
        self.ran_out.store(false, Ordering::Release);
        let limit = Duration::from_millis(timeout_ms.max(1));
        let now = (self.clocks.now)();
        *self.limits.lock() = Some(Limits {
            check_from: now + limit,
            worked_until: (self.clocks.worked)().saturating_add(limit),
            now_until: now + limit * MAX_CLOCK_TIME,
        });
        Deadline(self)
    }

    pub(super) fn is_tripped(&self) -> bool {
        self.tripped.load(Ordering::Acquire)
    }

    pub(super) fn problem(&self, timeout_ms: u64) -> Option<RuntimeError> {
        if self.ran_out.load(Ordering::Acquire) {
            return Some(self.memory.limit_error());
        }
        self.is_tripped().then_some(RuntimeError::Timeout { timeout_ms })
    }

    pub(super) fn should_interrupt(&self) -> bool {
        let Some(limits) = *self.limits.lock() else {
            return false;
        };
        if self.memory.is_over_limit() {
            self.ran_out.store(true, Ordering::Release);
            self.tripped.store(true, Ordering::Release);
            return true;
        }
        let now = (self.clocks.now)();
        if now < limits.check_from {
            return false;
        }
        let is_over = now >= limits.now_until || (self.clocks.worked)() >= limits.worked_until;
        if is_over {
            self.tripped.store(true, Ordering::Release);
        }
        is_over
    }
}

#[must_use]
pub(super) struct Deadline<'a>(&'a WatchdogState);

impl Drop for Deadline<'_> {
    fn drop(&mut self) {
        *self.0.limits.lock() = None;
    }
}

fn clock_time() -> Duration {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now).elapsed()
}

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentThread() -> isize;
    fn GetThreadTimes(
        thread: isize,
        created: *mut u64,
        exited: *mut u64,
        kernel: *mut u64,
        user: *mut u64,
    ) -> i32;
}

#[cfg(windows)]
fn thread_work_time() -> Duration {
    let [mut created, mut exited, mut kernel, mut user] = [0u64; 4];
    let is_known = unsafe {
        GetThreadTimes(GetCurrentThread(), &mut created, &mut exited, &mut kernel, &mut user) != 0
    };
    if is_known {
        Duration::from_nanos((kernel + user) * 100)
    } else {
        Duration::MAX
    }
}

#[cfg(all(unix, not(windows)))]
fn thread_work_time() -> Duration {
    #[repr(C)]
    struct Timespec {
        tv_sec: i64,
        tv_nsec: i64,
    }
    #[cfg(target_os = "linux")]
    const CLOCK_THREAD_CPUTIME_ID: i32 = 3;
    #[cfg(target_os = "macos")]
    const CLOCK_THREAD_CPUTIME_ID: i32 = 16;

    unsafe extern "C" {
        fn clock_gettime(clk_id: i32, tp: *mut Timespec) -> i32;
    }

    let mut ts = Timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    let ok = unsafe { clock_gettime(CLOCK_THREAD_CPUTIME_ID, &mut ts) == 0 };
    if ok && ts.tv_sec >= 0 && ts.tv_nsec >= 0 {
        Duration::new(ts.tv_sec as u64, ts.tv_nsec as u32)
    } else {
        Duration::MAX
    }
}

#[cfg(not(any(windows, unix)))]
fn thread_work_time() -> Duration {
    Duration::MAX
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    thread_local! {
        static NOW: Cell<u64> = const { Cell::new(0) };
        static WORKED: Cell<u64> = const { Cell::new(0) };
    }

    fn at(now_ms: u64, worked_ms: u64) {
        NOW.set(now_ms);
        WORKED.set(worked_ms);
    }

    fn watchdog() -> WatchdogState {
        at(1000, 300);
        let clocks = Clocks {
            now: || Duration::from_millis(NOW.get()),
            worked: || Duration::from_millis(WORKED.get()),
        };
        WatchdogState::with_clocks(clocks, PluginMemory::new(0))
    }

    #[test]
    fn code_that_works_too_long_is_stopped() {
        let watchdog = watchdog();
        let deadline = watchdog.arm(50);
        at(1049, 349);
        assert!(!watchdog.should_interrupt());
        at(1051, 350);
        assert!(watchdog.should_interrupt() && watchdog.is_tripped());
        drop(deadline);
        assert!(!watchdog.should_interrupt());
        let _deadline = watchdog.arm(50);
        assert!(!watchdog.should_interrupt() && !watchdog.is_tripped());
    }

    #[test]
    fn code_that_has_to_wait_for_its_turn_gets_more_time_but_not_forever() {
        let watchdog = watchdog();
        let _deadline = watchdog.arm(50);
        at(1249, 310);
        assert!(!watchdog.should_interrupt());
        at(1250, 310);
        assert!(watchdog.should_interrupt());
    }

    #[test]
    fn only_the_clock_counts_if_windows_does_not_say_how_long_the_thread_worked() {
        let clocks = Clocks {
            worked: || Duration::MAX,
            ..watchdog().clocks
        };
        let watchdog = WatchdogState::with_clocks(clocks, PluginMemory::new(0));
        let _deadline = watchdog.arm(50);
        at(1049, 0);
        assert!(!watchdog.should_interrupt());
        at(1050, 0);
        assert!(watchdog.should_interrupt());
    }

    #[test]
    fn a_thread_that_sleeps_does_not_work() {
        let start = thread_work_time();
        std::thread::sleep(Duration::from_millis(300));
        assert!(thread_work_time() - start < Duration::from_millis(100));

        let begun = Instant::now();
        while thread_work_time() - start < Duration::from_millis(150) {
            assert!(begun.elapsed() < Duration::from_secs(120), "work is not counted");
        }
    }
}
