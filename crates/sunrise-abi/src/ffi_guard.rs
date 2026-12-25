use std::any::Any;
use std::cell::Cell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread::LocalKey;
use std::time::Instant;

/// Minimum interval between repeated diagnostic log entries for the same hook site
/// once the initial burst has been logged.
pub const PANIC_LOG_RATE_LIMIT_MS: u64 = 5_000;

/// Number of initial panics logged immediately per hook site before rate limiting engages.
pub const PANIC_LOG_INITIAL_BURST: u64 = 3;

static TOTAL_CAUGHT_PANICS: AtomicU64 = AtomicU64::new(0);
static MONOTONIC_EPOCH: OnceLock<Instant> = OnceLock::new();

/// Returns the total number of FFI panics caught across all guarded hooks in this process.
#[inline]
pub fn caught_panic_count() -> u64 {
    TOTAL_CAUGHT_PANICS.load(Ordering::Relaxed)
}

/// Lock-free, per-hook rate limiter for FFI panic diagnostics.
///
/// Designed to be instantiated as a `static` at each FFI boundary. Never touched on the
/// non-panicking fast path.
pub struct PanicRateLimiter {
    total: AtomicU64,
    last_logged_ms: AtomicU64,
    suppressed: AtomicU64,
}

impl PanicRateLimiter {
    pub const fn new() -> Self {
        Self {
            total: AtomicU64::new(0),
            last_logged_ms: AtomicU64::new(0),
            suppressed: AtomicU64::new(0),
        }
    }

    /// Returns the total number of panics observed at this hook site.
    #[inline]
    pub fn total_panics(&self) -> u64 {
        self.total.load(Ordering::Relaxed)
    }

    /// Records a panic occurrence at `now_ms` (where `now_ms >= 1`) and returns
    /// `Some((total_panics, suppressed_since_last))` if this occurrence should be logged,
    /// or `None` if it is suppressed by the rate limiter.
    pub fn record_and_should_log(&self, now_ms: u64) -> Option<(u64, u64)> {
        let total = self.total.fetch_add(1, Ordering::Relaxed) + 1;
        if total <= PANIC_LOG_INITIAL_BURST {
            self.last_logged_ms.store(now_ms, Ordering::Relaxed);
            let suppressed = self.suppressed.swap(0, Ordering::Relaxed);
            return Some((total, suppressed));
        }

        let last = self.last_logged_ms.load(Ordering::Relaxed);
        if now_ms.saturating_sub(last) >= PANIC_LOG_RATE_LIMIT_MS
            && self
                .last_logged_ms
                .compare_exchange(last, now_ms, Ordering::Relaxed, Ordering::Relaxed)
                .is_ok()
        {
            let suppressed = self.suppressed.swap(0, Ordering::Relaxed);
            return Some((total, suppressed));
        }

        self.suppressed.fetch_add(1, Ordering::Relaxed);
        None
    }
}

impl Default for PanicRateLimiter {
    fn default() -> Self {
        Self::new()
    }
}

#[cold]
#[inline(never)]
fn monotonic_ms() -> u64 {
    let start = MONOTONIC_EPOCH.get_or_init(Instant::now);
    (start.elapsed().as_millis() as u64).saturating_add(1)
}

#[cold]
#[inline(never)]
fn report_caught_panic(
    hook_name: &'static str,
    limiter: &PanicRateLimiter,
    payload: Box<dyn Any + Send>,
) {
    TOTAL_CAUGHT_PANICS.fetch_add(1, Ordering::Relaxed);

    // Guard both diagnostic logging and dropping the panic payload inside a nested
    // catch_unwind so a misbehaving subscriber or custom payload Drop impl can never
    // trigger a double-panic abort across an FFI boundary.
    let _ = catch_unwind(AssertUnwindSafe(move || {
        let now_ms = monotonic_ms();
        if let Some((total_panics, suppressed_since_last)) = limiter.record_and_should_log(now_ms) {
            let message = if let Some(s) = payload.downcast_ref::<&str>() {
                *s
            } else if let Some(s) = payload.downcast_ref::<String>() {
                s.as_str()
            } else {
                "<non-string panic payload>"
            };
            tracing::error!(
                hook = hook_name,
                total_panics,
                suppressed_since_last,
                panic = message,
                "FFI callback caught panic; executing fallback"
            );
        }
        drop(payload);
    }));
}

/// Executes `body` inside a `std::panic::catch_unwind` boundary.
///
/// On the normal non-panicking fast path, this performs zero allocations, acquires no locks,
/// and performs no atomic writes or clock reads. If `body` panics, the panic is logged using
/// the rate-limited `limiter` and `fallback` is executed to produce a safe ABI return value.
///
/// # Safety contract for `fallback`
/// `fallback` MUST NOT panic; a panic inside `fallback` runs outside `catch_unwind` and will
/// abort the process if called across an `extern "C"` / `extern "system"` boundary.
#[inline]
pub fn guard_ffi_with_limiter<T, F, B>(
    hook_name: &'static str,
    limiter: &'static PanicRateLimiter,
    body: F,
    fallback: B,
) -> T
where
    F: FnOnce() -> T,
    B: FnOnce() -> T,
{
    match catch_unwind(AssertUnwindSafe(body)) {
        Ok(value) => value,
        Err(payload) => {
            report_caught_panic(hook_name, limiter, payload);
            fallback()
        }
    }
}

/// Wraps an FFI callback body in a shared `catch_unwind` boundary with per-hook rate-limited
/// panic diagnostics and an explicit, non-panicking fallback path.
///
/// # Example
/// ```rust
/// use sunrise_abi::ffi_guard;
///
/// unsafe extern "C" fn my_callback(x: i32) -> i32 {
///     ffi_guard!(
///         "my_callback",
///         {
///             x.checked_add(1).unwrap()
///         },
///         fallback => 0
///     )
/// }
/// ```
#[macro_export]
macro_rules! ffi_guard {
    ($hook_name:expr, |$done:ident| $body:expr, fallback => $fallback:expr $(,)?) => {{
        static __SUNRISE_FFI_PANIC_LIMITER: $crate::PanicRateLimiter =
            $crate::PanicRateLimiter::new();
        let __sunrise_ffi_done = ::std::cell::Cell::new(::std::option::Option::None);
        $crate::guard_ffi_with_limiter(
            $hook_name,
            &__SUNRISE_FFI_PANIC_LIMITER,
            || {
                let $done = &__sunrise_ffi_done;
                $body
            },
            || {
                let $done = &__sunrise_ffi_done;
                $fallback
            },
        )
    }};
    ($hook_name:expr, $body:expr, fallback => $fallback:expr $(,)?) => {{
        static __SUNRISE_FFI_PANIC_LIMITER: $crate::PanicRateLimiter =
            $crate::PanicRateLimiter::new();
        $crate::guard_ffi_with_limiter(
            $hook_name,
            &__SUNRISE_FFI_PANIC_LIMITER,
            || $body,
            || $fallback,
        )
    }};
}

/// RAII `Drop` guard for `thread_local! { static FLAG: Cell<bool> }` reentrancy and state flags.
///
/// Automatically restores the previous flag value when dropped, including during panic unwinding.
pub struct ThreadLocalFlagGuard {
    key: &'static LocalKey<Cell<bool>>,
    previous: bool,
}

impl ThreadLocalFlagGuard {
    /// Attempts to enter a non-reentrant section protected by `key`.
    ///
    /// Returns `None` if the flag is already `true`. Otherwise sets the flag to `true` and
    /// returns a guard that resets it to `false` on drop.
    #[inline]
    pub fn try_enter(key: &'static LocalKey<Cell<bool>>) -> Option<Self> {
        key.with(|cell| {
            if cell.get() {
                None
            } else {
                cell.set(true);
                Some(Self {
                    key,
                    previous: false,
                })
            }
        })
    }

    /// Sets `key` to `value` and returns a guard that restores the previous value on drop.
    #[inline]
    pub fn set(key: &'static LocalKey<Cell<bool>>, value: bool) -> Self {
        let previous = key.with(|cell| cell.replace(value));
        Self { key, previous }
    }
}

impl Drop for ThreadLocalFlagGuard {
    #[inline]
    fn drop(&mut self) {
        let _ = self.key.try_with(|cell| cell.set(self.previous));
    }
}
