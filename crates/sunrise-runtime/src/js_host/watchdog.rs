use super::memory::PluginMemory;
use crate::error::RuntimeError;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

const MAX_CLOCK_TIME: u32 = 5;
const LAZY_SAMPLE_DIVISOR: u64 = 5;
const WORKED_UNSAMPLED: u64 = 0;
const WORKED_UNAVAILABLE: u64 = u64::MAX;

#[derive(Clone, Copy)]
struct Clocks {
    now: fn() -> Duration,
    worked: fn() -> Duration,
}

#[derive(Default)]
struct WatchdogInner {
    armed: AtomicBool,
    tripped: AtomicBool,
    ran_out: AtomicBool,
    arm_now_ns: AtomicU64,
    sample_at_ns: AtomicU64,
    check_from_ns: AtomicU64,
    now_until_ns: AtomicU64,
    limit_ns: AtomicU64,
    worked_until_ns: AtomicU64,
}

#[derive(Clone)]
pub(super) struct WatchdogState {
    clocks: Clocks,
    inner: Arc<WatchdogInner>,
    pub(super) memory: PluginMemory,
}

fn duration_to_nanos(duration: Duration) -> u64 {
    u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX)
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
            inner: Arc::default(),
            memory,
        }
    }

    pub(super) fn arm(&self, timeout_ms: u64) -> Deadline<'_> {
        let limit_ns = timeout_ms.max(1).saturating_mul(1_000_000);
        let sample_delay_ns = (limit_ns / LAZY_SAMPLE_DIVISOR).max(1);
        let now_ns = duration_to_nanos((self.clocks.now)());

        self.inner.armed.store(false, Ordering::Release);
        self.inner.tripped.store(false, Ordering::Release);
        self.inner.ran_out.store(false, Ordering::Release);
        self.inner.arm_now_ns.store(now_ns, Ordering::Relaxed);
        self.inner
            .sample_at_ns
            .store(now_ns.saturating_add(sample_delay_ns), Ordering::Relaxed);
        self.inner
            .check_from_ns
            .store(now_ns.saturating_add(limit_ns), Ordering::Relaxed);
        self.inner.now_until_ns.store(
            now_ns.saturating_add(limit_ns.saturating_mul(u64::from(MAX_CLOCK_TIME))),
            Ordering::Relaxed,
        );
        self.inner.limit_ns.store(limit_ns, Ordering::Relaxed);
        self.inner
            .worked_until_ns
            .store(WORKED_UNSAMPLED, Ordering::Relaxed);
        self.inner.armed.store(true, Ordering::Release);

        Deadline(self)
    }

    pub(super) fn is_tripped(&self) -> bool {
        self.inner.tripped.load(Ordering::Acquire)
    }

    pub(super) fn problem(&self, timeout_ms: u64) -> Option<RuntimeError> {
        if self.inner.ran_out.load(Ordering::Acquire) {
            return Some(self.memory.limit_error());
        }
        self.is_tripped().then_some(RuntimeError::Timeout { timeout_ms })
    }

    pub(super) fn should_interrupt(&self) -> bool {
        if !self.inner.armed.load(Ordering::Acquire) {
            return false;
        }
        if self.memory.is_over_limit() {
            self.inner.ran_out.store(true, Ordering::Release);
            self.inner.tripped.store(true, Ordering::Release);
            return true;
        }

        let now_ns = duration_to_nanos((self.clocks.now)());
        let sample_at_ns = self.inner.sample_at_ns.load(Ordering::Relaxed);
        if now_ns < sample_at_ns {
            return false;
        }

        let now_until_ns = self.inner.now_until_ns.load(Ordering::Relaxed);
        if now_ns >= now_until_ns {
            self.inner.tripped.store(true, Ordering::Release);
            return true;
        }

        let mut worked_until_ns = self.inner.worked_until_ns.load(Ordering::Acquire);
        let mut current_worked = None;
        if worked_until_ns == WORKED_UNSAMPLED {
            let worked = (self.clocks.worked)();
            let computed = if worked == Duration::MAX {
                WORKED_UNAVAILABLE
            } else {
                let arm_now_ns = self.inner.arm_now_ns.load(Ordering::Relaxed);
                let limit_ns = self.inner.limit_ns.load(Ordering::Relaxed);
                let elapsed_ns = now_ns.saturating_sub(arm_now_ns);
                let remaining_ns = if elapsed_ns < limit_ns {
                    limit_ns - elapsed_ns
                } else {
                    limit_ns
                };
                duration_to_nanos(worked)
                    .saturating_add(remaining_ns)
                    .clamp(1, WORKED_UNAVAILABLE - 1)
            };
            match self.inner.worked_until_ns.compare_exchange(
                WORKED_UNSAMPLED,
                computed,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => worked_until_ns = computed,
                Err(existing) => worked_until_ns = existing,
            }
            current_worked = Some(worked);
        }

        let check_from_ns = self.inner.check_from_ns.load(Ordering::Relaxed);
        if now_ns < check_from_ns {
            return false;
        }

        let is_over = if worked_until_ns == WORKED_UNAVAILABLE {
            true
        } else {
            let worked = current_worked.unwrap_or_else(self.clocks.worked);
            worked == Duration::MAX || duration_to_nanos(worked) >= worked_until_ns
        };
        if is_over {
            self.inner.tripped.store(true, Ordering::Release);
        }
        is_over
    }
}

#[must_use]
pub(super) struct Deadline<'a>(&'a WatchdogState);

impl Drop for Deadline<'_> {
    fn drop(&mut self) {
        self.0.inner.armed.store(false, Ordering::Release);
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

    #[test]
    fn fast_callback_before_lazy_sample_threshold_never_queries_worked_clock() {
        thread_local! {
            static WORKED_CALLS: Cell<usize> = const { Cell::new(0) };
        }
        WORKED_CALLS.set(0);
        at(1000, 300);
        let clocks = Clocks {
            now: || Duration::from_millis(NOW.get()),
            worked: || {
                WORKED_CALLS.set(WORKED_CALLS.get() + 1);
                Duration::from_millis(WORKED.get())
            },
        };
        let watchdog = WatchdogState::with_clocks(clocks, PluginMemory::new(0));

        // 50ms timeout -> lazy sample threshold is 10ms (1010ms).
        for _ in 0..5 {
            at(1000, 300);
            let deadline = watchdog.arm(50);
            at(1000, 300);
            assert!(!watchdog.should_interrupt());
            at(1005, 305);
            assert!(!watchdog.should_interrupt());
            at(1009, 309);
            assert!(!watchdog.should_interrupt());
            drop(deadline);
            assert!(!watchdog.should_interrupt());
        }
        assert_eq!(WORKED_CALLS.get(), 0);
        assert!(!watchdog.is_tripped());
    }

    #[test]
    fn lazy_sampling_queries_worked_clock_once_between_threshold_and_check_from() {
        thread_local! {
            static WORKED_CALLS: Cell<usize> = const { Cell::new(0) };
        }
        WORKED_CALLS.set(0);
        at(1000, 300);
        let clocks = Clocks {
            now: || Duration::from_millis(NOW.get()),
            worked: || {
                WORKED_CALLS.set(WORKED_CALLS.get() + 1);
                Duration::from_millis(WORKED.get())
            },
        };
        let watchdog = WatchdogState::with_clocks(clocks, PluginMemory::new(0));
        let _deadline = watchdog.arm(50);

        // Before threshold (1010ms): 0 calls.
        at(1009, 309);
        assert!(!watchdog.should_interrupt());
        assert_eq!(WORKED_CALLS.get(), 0);

        // Crossing threshold (1010ms): sampled once.
        at(1010, 310);
        assert!(!watchdog.should_interrupt());
        assert_eq!(WORKED_CALLS.get(), 1);

        // Subsequent ticks before check_from (1050ms): no extra worked calls.
        at(1025, 325);
        assert!(!watchdog.should_interrupt());
        at(1049, 349);
        assert!(!watchdog.should_interrupt());
        assert_eq!(WORKED_CALLS.get(), 1);

        // At check_from (1050ms) with 50ms of CPU work: trips watchdog.
        at(1050, 350);
        assert!(watchdog.should_interrupt());
        assert!(watchdog.is_tripped());
        assert_eq!(WORKED_CALLS.get(), 2);
    }

    #[test]
    fn preempted_thread_sampled_at_threshold_still_gets_grace_until_now_until() {
        let watchdog = watchdog();
        let _deadline = watchdog.arm(50);

        // Sampled at threshold (1010ms) after doing 2ms of CPU work (8ms preempted).
        at(1010, 302);
        assert!(!watchdog.should_interrupt());

        // Past check_from (1050ms), still under remaining CPU budget (302 + 40 = 342ms).
        at(1150, 341);
        assert!(!watchdog.should_interrupt());
        assert!(!watchdog.is_tripped());

        // Still under CPU budget just before now_until (1250ms).
        at(1249, 341);
        assert!(!watchdog.should_interrupt());

        // At now_until (1250ms), wall-clock cap trips the watchdog.
        at(1250, 341);
        assert!(watchdog.should_interrupt());
        assert!(watchdog.is_tripped());
    }

    #[test]
    fn duration_max_fallback_trips_at_check_from_even_without_prior_sample() {
        at(1000, 0);
        let clocks = Clocks {
            now: || Duration::from_millis(NOW.get()),
            worked: || Duration::MAX,
        };
        let watchdog = WatchdogState::with_clocks(clocks, PluginMemory::new(0));
        let _deadline = watchdog.arm(50);

        // First check occurs right at check_from (1050ms).
        at(1050, 0);
        assert!(watchdog.should_interrupt());
        assert!(watchdog.is_tripped());
    }

    #[test]
    fn watchdog_state_is_clone_send_sync() {
        fn assert_clone_send_sync<T: Clone + Send + Sync>() {}
        assert_clone_send_sync::<WatchdogState>();
    }
}
