//! Stops plugin code that takes too long.
//!
//! The limit is for the time that the thread really worked. On a busy PC the thread often has to
//! wait for its turn, for example while Windows starts, and that is not the plugin's fault. But
//! Discord may be waiting meanwhile, so there is a limit on the clock as well.

use parking_lot::Mutex;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// A call can take this many times its limit on the clock.
const MAX_CLOCK_TIME: u32 = 5;

#[derive(Clone, Copy)]
struct Clocks {
    /// The time since some fixed moment.
    now: fn() -> Duration,
    /// How long the current thread worked so far.
    worked: fn() -> Duration,
}

#[derive(Clone, Copy)]
struct Limits {
    /// Before this the code cannot have worked for too long.
    check_from: Duration,
    worked_until: Duration,
    now_until: Duration,
}

#[derive(Clone)]
pub(super) struct WatchdogState {
    clocks: Clocks,
    limits: Arc<Mutex<Option<Limits>>>,
    tripped: Arc<AtomicBool>,
}

impl Default for WatchdogState {
    fn default() -> Self {
        Self::with_clocks(Clocks {
            now: clock_time,
            worked: thread_work_time,
        })
    }
}

impl WatchdogState {
    fn with_clocks(clocks: Clocks) -> Self {
        Self {
            clocks,
            limits: Arc::default(),
            tripped: Arc::default(),
        }
    }

    /// Call this with the plugin's context locked, on the thread that runs the code. A thread that
    /// still waits for the lock must not change how much time the running code has left.
    pub(super) fn arm(&self, timeout_ms: u64) -> Deadline<'_> {
        self.tripped.store(false, Ordering::Release);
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

    pub(super) fn should_interrupt(&self) -> bool {
        let Some(limits) = *self.limits.lock() else {
            return false;
        };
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

/// Ends the time limit when dropped.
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

/// Windows counts this in steps of up to 16 ms. If it does not answer, only the clock counts.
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
        WatchdogState::with_clocks(Clocks {
            now: || Duration::from_millis(NOW.get()),
            worked: || Duration::from_millis(WORKED.get()),
        })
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
        let watchdog = WatchdogState::with_clocks(Clocks {
            worked: || Duration::MAX,
            ..watchdog().clocks
        });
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
