//! Does the work behind Sunrise's buttons and switches on a thread of its own.
//!
//! Clicks arrive on Discord's UI thread. Loading a plugin, running its JavaScript or downloading
//! a package there would freeze Discord until it is done. A plugin can also close its own dialog
//! from JavaScript, and answering that on the same call stack would wait for the JavaScript
//! engine that is waiting for the answer.

use parking_lot::{Condvar, Mutex};
use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};
use sunrise_abi::{HandlerId, OwnedUiEvent, RestRequest, Snowflake, UiEvent};
use sunrise_data::MarketplacePackage;
use sunrise_gpui::drawer::DrawerCommand;
use sunrise_gpui::interaction::settle_pending_values;
use sunrise_gpui::native_settings::{NativeSettingsAction, invalidate_phoenix_window};
use sunrise_gpui::slash_commands::TypedCommand;
use sunrise_runtime::MessageVerdict;

use crate::session::SunriseCoreSession;
use crate::wasm_executor::{WasmEnqueueError, WasmExecutor};

#[derive(Debug, Clone, PartialEq)]
pub enum UiJob {
    SettingsAction(NativeSettingsAction),
    /// What came of fetching a plugin.
    InstallPackage {
        plugin_id: String,
        request: u64,
        package: Result<MarketplacePackage, String>,
    },
    DrawerCommand(DrawerCommand),
    ChatbarClick {
        plugin_id: String,
        button_id: String,
        handler_id: Option<HandlerId>,
    },
    PluginClick(HandlerId),
    RunCommand(TypedCommand),
    /// Something the user did with a plugin's control. It waits its turn behind the setting
    /// changes that came before it, so the plugin reads the new values.
    PluginEvent(OwnedUiEvent),
    /// Hands what was clicked in the overlay to the plugins it belongs to.
    OverlayEvents,
    /// Tells the plugins about a request that an endpoint rule dropped.
    DroppedRequest(RestRequest),
    LoadedMessages,
    RemovedMessage {
        channel_id: Snowflake,
        id: Snowflake,
    },
    ShowsActivity(Option<bool>),
    RefreshSnapshot,
    PluginTimers,
    CheckMessage(TypedCommand),
    MessageVerdict {
        run: u64,
        turn: usize,
        verdict: MessageVerdict,
    },
    MessageTimeout(u64),
}

impl UiJob {
    fn name(&self) -> &'static str {
        match self {
            Self::SettingsAction(_) => "settings action",
            Self::InstallPackage { .. } => "install",
            Self::DrawerCommand(_) => "drawer command",
            Self::ChatbarClick { .. } => "chat bar click",
            Self::PluginClick(_) => "plugin click",
            Self::RunCommand(_) => "slash command",
            Self::PluginEvent(_) => "plugin event",
            Self::OverlayEvents => "overlay events",
            Self::DroppedRequest(_) => "dropped request",
            Self::LoadedMessages => "loaded messages",
            Self::RemovedMessage { .. } => "removed message",
            Self::ShowsActivity(_) => "activity",
            Self::RefreshSnapshot => "refresh",
            Self::PluginTimers => "plugin timers",
            Self::CheckMessage(_) => "message",
            Self::MessageVerdict { .. } => "message verdict",
            Self::MessageTimeout(_) => "message timeout",
        }
    }

    /// Whether doing `self` right after `previous` makes `previous` pointless. Typing into a
    /// setting would otherwise save every letter.
    fn replaces(&self, previous: &Self) -> bool {
        match (self, previous) {
            (
                Self::SettingsAction(NativeSettingsAction::UpdatePluginSetting {
                    plugin_id,
                    key,
                    ..
                }),
                Self::SettingsAction(NativeSettingsAction::UpdatePluginSetting {
                    plugin_id: previous_plugin,
                    key: previous_key,
                    ..
                }),
            ) => plugin_id == previous_plugin && key == previous_key,
            (Self::PluginEvent(event), Self::PluginEvent(previous)) => {
                event.handler_id == previous.handler_id
                    && event.plugin_id == previous.plugin_id
                    && matches!(
                        (&event.event, &previous.event),
                        (UiEvent::Slider(_), UiEvent::Slider(_))
                            | (UiEvent::Input(_), UiEvent::Input(_))
                    )
            }
            (Self::OverlayEvents, Self::OverlayEvents)
            | (Self::LoadedMessages, Self::LoadedMessages)
            | (Self::RefreshSnapshot, Self::RefreshSnapshot) => true,
            _ => false,
        }
    }
}

#[derive(Default)]
struct Queue {
    jobs: VecDeque<UiJob>,
    /// Plugins that are being fetched. A job follows for each.
    fetches: usize,
    /// WASM plugin jobs currently queued or executing on the WASM worker pool.
    wasm_jobs: usize,
    is_refreshing_marketplace: bool,
    is_busy: bool,
    is_closed: bool,
    timers_due: Option<Instant>,
}

impl Queue {
    fn has_work(&self) -> bool {
        self.is_busy || self.fetches > 0 || self.wasm_jobs > 0 || !self.jobs.is_empty()
    }
}

struct Shared {
    queue: Mutex<Queue>,
    changed: Condvar,
    wasm_executor: Arc<WasmExecutor>,
}

impl Default for Shared {
    fn default() -> Self {
        Self::with_wasm_executor(Arc::new(WasmExecutor::new()))
    }
}

impl Shared {
    fn with_wasm_executor(wasm_executor: Arc<WasmExecutor>) -> Self {
        Self {
            queue: Mutex::new(Queue::default()),
            changed: Condvar::new(),
            wasm_executor,
        }
    }
}

struct BusyGuard<'a> {
    shared: &'a Shared,
    started: Instant,
}

impl Drop for BusyGuard<'_> {
    fn drop(&mut self) {
        finish_job(self.shared, self.started);
    }
}

struct RefreshGuard {
    shared: Arc<Shared>,
}

impl Drop for RefreshGuard {
    fn drop(&mut self) {
        self.shared.queue.lock().is_refreshing_marketplace = false;
        self.shared.changed.notify_all();
    }
}

struct WasmJobGuard {
    shared: Arc<Shared>,
}

impl Drop for WasmJobGuard {
    fn drop(&mut self) {
        let mut queue = self.shared.queue.lock();
        queue.wasm_jobs = queue.wasm_jobs.saturating_sub(1);
        self.shared.changed.notify_all();
    }
}

#[derive(Clone)]
pub(crate) struct WasmOffload {
    shared: Arc<Shared>,
}

impl WasmOffload {
    pub fn submit<F>(
        &self,
        plugin_id: String,
        job_name: &'static str,
        work: F,
    ) -> Result<(), WasmEnqueueError>
    where
        F: FnOnce() + Send + 'static,
    {
        self.shared.queue.lock().wasm_jobs += 1;
        let guard = WasmJobGuard {
            shared: Arc::clone(&self.shared),
        };
        self.shared
            .wasm_executor
            .submit(plugin_id, job_name, move || {
                let _guard = guard;
                work();
            })
    }

    pub fn push_ui_job(&self, job: UiJob) {
        push_job(&self.shared, job);
    }
}

/// Stops its thread when dropped.
pub struct UiWorker {
    shared: Arc<Shared>,
}

impl UiWorker {
    pub fn start(session: Weak<SunriseCoreSession>) -> std::io::Result<Self> {
        let shared = Arc::new(Shared::default());
        let worker = Self {
            shared: shared.clone(),
        };
        std::thread::Builder::new()
            .name("sunrise-ui-worker".to_owned())
            .spawn(move || run(&shared, &session))?;
        Ok(worker)
    }

    pub fn push(&self, job: UiJob) {
        push_job(&self.shared, job);
    }

    pub fn timer_alarm(&self) -> impl Fn(Instant) + Send + Sync + 'static {
        let shared = self.shared.clone();
        move |due| {
            let mut queue = shared.queue.lock();
            queue.timers_due = Some(queue.timers_due.map_or(due, |earlier| earlier.min(due)));
            shared.changed.notify_all();
        }
    }

    /// Returns false if the jobs took longer than `timeout`.
    pub fn wait_until_idle(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut queue = self.shared.queue.lock();
        while queue.has_work() {
            if self
                .shared
                .changed
                .wait_until(&mut queue, deadline)
                .timed_out()
            {
                return !queue.has_work();
            }
        }
        true
    }
}

impl Drop for UiWorker {
    fn drop(&mut self) {
        self.shared.queue.lock().is_closed = true;
        self.shared.changed.notify_all();
        self.shared.wasm_executor.close();
    }
}

fn push_job(shared: &Shared, job: UiJob) {
    let mut queue = shared.queue.lock();
    match queue.jobs.back_mut() {
        Some(last) if job.replaces(last) => *last = job,
        _ => queue.jobs.push_back(job),
    }
    shared.changed.notify_all();
}

fn run(shared: &Arc<Shared>, session: &Weak<SunriseCoreSession>) {
    let offload = WasmOffload {
        shared: Arc::clone(shared),
    };
    while let Some(job) = next_job(shared) {
        let _busy = BusyGuard {
            shared,
            started: Instant::now(),
        };
        let Some(session) = session.upgrade() else {
            return;
        };
        let job_name = job.name();
        let outcome = catch_unwind(AssertUnwindSafe(|| {
            // GitHub can take a while to answer. Other clicks do not wait for that.
            match &job {
                UiJob::SettingsAction(
                    NativeSettingsAction::RefreshMarketplace
                    | NativeSettingsAction::OpenMarketplace,
                ) => {
                    spawn_marketplace_refresh(shared, Arc::clone(&session), job);
                }
                UiJob::SettingsAction(NativeSettingsAction::InstallMarketplacePlugin {
                    plugin_id,
                    hosts,
                }) => {
                    let request = session.begin_marketplace_install(plugin_id, hosts);
                    fetch_plugin(shared.clone(), Arc::clone(&session), plugin_id.clone(), request);
                }
                _ => session.run_ui_job_with_offload(&job, &offload),
            }
        }));
        if outcome.is_err() {
            tracing::error!(job = job_name, "a Sunrise UI job panicked");
        }
        drop(session);
    }
}

fn spawn_marketplace_refresh(
    shared: &Arc<Shared>,
    session: Arc<SunriseCoreSession>,
    job: UiJob,
) {
    let job_name = job.name();
    let _ = spawn_marketplace_refresh_with(
        shared,
        job_name,
        move || session.run_ui_job(&job),
        |task| {
            std::thread::Builder::new()
                .name("sunrise-marketplace-refresh".to_owned())
                .spawn(task)
                .map(|_| ())
        },
    );
}

fn spawn_marketplace_refresh_with<Work, Spawn>(
    shared: &Arc<Shared>,
    job_name: &'static str,
    work: Work,
    spawn: Spawn,
) -> bool
where
    Work: FnOnce() + Send + 'static,
    Spawn: FnOnce(Box<dyn FnOnce() + Send + 'static>) -> std::io::Result<()>,
{
    {
        let mut queue = shared.queue.lock();
        if queue.is_refreshing_marketplace {
            return false;
        }
        queue.is_refreshing_marketplace = true;
    }
    let guard = RefreshGuard {
        shared: shared.clone(),
    };
    let spawned = spawn(Box::new(move || {
        let _guard = guard;
        let outcome = catch_unwind(AssertUnwindSafe(work));
        if outcome.is_err() {
            tracing::error!(job = job_name, "a Sunrise marketplace refresh job panicked");
        }
    }));
    if let Err(err) = spawned {
        tracing::error!(
            job = job_name,
            error = %err,
            "could not spawn Sunrise marketplace refresh thread"
        );
        return false;
    }
    true
}

fn fetch_plugin(
    shared: Arc<Shared>,
    session: Arc<SunriseCoreSession>,
    plugin_id: String,
    request: u64,
) {
    let fetch_plugin_id = plugin_id.clone();
    fetch_plugin_with(
        shared,
        plugin_id,
        request,
        move || session.fetch_marketplace_package(&fetch_plugin_id),
        |task| {
            std::thread::Builder::new()
                .name("sunrise-plugin-fetch".to_owned())
                .spawn(task)
                .map(|_| ())
        },
    );
}

fn fetch_plugin_with<Fetch, Spawn>(
    shared: Arc<Shared>,
    plugin_id: String,
    request: u64,
    fetch: Fetch,
    spawn: Spawn,
) where
    Fetch: FnOnce() -> Result<MarketplacePackage, String> + Send + 'static,
    Spawn: FnOnce(Box<dyn FnOnce() + Send + 'static>) -> std::io::Result<()>,
{
    shared.queue.lock().fetches += 1;
    let thread_shared = shared.clone();
    let thread_plugin_id = plugin_id.clone();
    let spawned = spawn(Box::new(move || {
        let package = catch_unwind(AssertUnwindSafe(fetch))
            .unwrap_or_else(|_| Err("the download crashed".to_owned()));
        complete_fetch(&thread_shared, thread_plugin_id, request, package);
    }));
    if let Err(err) = spawned {
        tracing::error!(
            plugin = %plugin_id,
            error = %err,
            "could not spawn Sunrise plugin fetch thread"
        );
        complete_fetch(
            &shared,
            plugin_id,
            request,
            Err(format!("could not start the download: {err}")),
        );
    }
}

fn complete_fetch(
    shared: &Shared,
    plugin_id: String,
    request: u64,
    package: Result<MarketplacePackage, String>,
) {
    let mut queue = shared.queue.lock();
    queue.fetches = queue.fetches.saturating_sub(1);
    queue.jobs.push_back(UiJob::InstallPackage {
        plugin_id,
        request,
        package,
    });
    shared.changed.notify_all();
}

fn next_job(shared: &Shared) -> Option<UiJob> {
    let mut queue = shared.queue.lock();
    loop {
        if queue.is_closed {
            return None;
        }
        if let Some(job) = queue.jobs.pop_front() {
            queue.is_busy = true;
            return Some(job);
        }
        match queue.timers_due {
            Some(due) if due <= Instant::now() => {
                queue.timers_due = None;
                queue.is_busy = true;
                return Some(UiJob::PluginTimers);
            }
            Some(due) => {
                shared.changed.wait_until(&mut queue, due);
            }
            None => shared.changed.wait(&mut queue),
        }
    }
}

fn finish_job(shared: &Shared, started: Instant) {
    let is_last = shared.queue.lock().jobs.is_empty();
    // Controls show what was asked for until everything is done, then what came of it.
    if is_last && settle_pending_values(started) {
        invalidate_phoenix_window();
    }
    shared.queue.lock().is_busy = false;
    shared.changed.notify_all();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;

    #[test]
    fn busy_guard_clears_busy_flag_on_panic_and_early_exit() {
        let shared = Arc::new(Shared::default());

        // Panic while busy guard is active still clears is_busy.
        shared.queue.lock().is_busy = true;
        let panicked = catch_unwind(AssertUnwindSafe(|| {
            let _busy = BusyGuard {
                shared: &shared,
                started: Instant::now(),
            };
            panic!("boom");
        }));
        assert!(panicked.is_err());
        assert!(!shared.queue.lock().is_busy);
        assert!(!shared.queue.lock().has_work());

        // Early exit in run() when Weak<SunriseCoreSession> cannot be upgraded clears is_busy.
        shared.queue.lock().jobs.push_back(UiJob::RefreshSnapshot);
        run(&shared, &Weak::new());
        assert!(!shared.queue.lock().is_busy);
        assert!(!shared.queue.lock().has_work());
    }

    #[test]
    fn fetch_plugin_rolls_back_fetches_and_enqueues_error_on_spawn_failure() {
        let shared = Arc::new(Shared::default());

        fetch_plugin_with(
            shared.clone(),
            "quick-reply".to_owned(),
            42,
            || unreachable!("fetch closure should not run when spawn fails"),
            |_| Err(std::io::Error::other("thread limit reached")),
        );

        let mut queue = shared.queue.lock();
        assert_eq!(queue.fetches, 0);
        let job = queue.jobs.pop_front().expect("failure InstallPackage job");
        match job {
            UiJob::InstallPackage {
                plugin_id,
                request,
                package: Err(err),
            } => {
                assert_eq!(plugin_id, "quick-reply");
                assert_eq!(request, 42);
                assert!(
                    err.contains("thread limit reached"),
                    "unexpected error message: {err}"
                );
            }
            other => panic!("expected failed InstallPackage job, got {other:?}"),
        }
        assert!(!queue.has_work());
    }

    #[test]
    fn marketplace_refresh_bounds_concurrency_and_recovers_after_panic_or_spawn_error() {
        let shared = Arc::new(Shared::default());
        let spawn_count = Arc::new(AtomicUsize::new(0));
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();

        let started_first = spawn_marketplace_refresh_with(
            &shared,
            "settings action",
            move || {
                entered_tx.send(()).unwrap();
                release_rx.recv().unwrap();
                panic!("simulated refresh panic");
            },
            {
                let spawn_count = Arc::clone(&spawn_count);
                move |task| {
                    spawn_count.fetch_add(1, Ordering::SeqCst);
                    std::thread::Builder::new()
                        .name("test-refresh".to_owned())
                        .spawn(task)
                        .map(|_| ())
                }
            },
        );
        assert!(started_first);
        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("first refresh should start");

        // Second refresh while first is still running must not spawn another thread.
        let started_second = spawn_marketplace_refresh_with(
            &shared,
            "settings action",
            || {},
            {
                let spawn_count = Arc::clone(&spawn_count);
                move |_task| {
                    spawn_count.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                }
            },
        );
        assert!(!started_second);
        assert_eq!(spawn_count.load(Ordering::SeqCst), 1);

        // Release first refresh (which panics) and wait for RefreshGuard to clear the flag.
        release_tx.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut queue = shared.queue.lock();
        while queue.is_refreshing_marketplace {
            assert!(
                !shared.changed.wait_until(&mut queue, deadline).timed_out(),
                "refresh flag should clear even after panic"
            );
        }
        drop(queue);

        // Spawn failure must immediately clear the in-flight refresh flag.
        let started_failed = spawn_marketplace_refresh_with(
            &shared,
            "settings action",
            || unreachable!("work should not run on spawn error"),
            |_| Err(std::io::Error::other("cannot spawn")),
        );
        assert!(!started_failed);
        assert!(!shared.queue.lock().is_refreshing_marketplace);

        // Subsequent refresh can run after recovery.
        let (done_tx, done_rx) = mpsc::channel();
        let started_third = spawn_marketplace_refresh_with(
            &shared,
            "settings action",
            move || {
                done_tx.send(()).unwrap();
            },
            |task| {
                std::thread::Builder::new()
                    .name("test-refresh-after-recovery".to_owned())
                    .spawn(task)
                    .map(|_| ())
            },
        );
        assert!(started_third);
        done_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("refresh after recovery should run");
    }

    #[test]
    fn wasm_offload_rolls_back_inflight_count_on_panic_and_spawn_error() {
        // 1. Panic inside an offloaded WASM task still decrements wasm_jobs so wait_until_idle completes.
        let shared = Arc::new(Shared::default());
        let worker = UiWorker {
            shared: Arc::clone(&shared),
        };
        let offload = WasmOffload {
            shared: Arc::clone(&shared),
        };
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel::<()>();

        offload
            .submit("panic-plugin".to_owned(), "test wasm panic", move || {
                let _ = entered_tx.send(());
                let _ = release_rx.recv();
                panic!("simulated wasm panic");
            })
            .expect("submit");
        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("task started");
        assert!(shared.queue.lock().has_work());
        assert!(!worker.wait_until_idle(Duration::from_millis(20)));

        release_tx.send(()).unwrap();
        assert!(
            worker.wait_until_idle(Duration::from_secs(5)),
            "wait_until_idle must not hang after a panicking WASM job"
        );
        assert_eq!(shared.queue.lock().wasm_jobs, 0);

        // 2. Thread spawn failure rolls back wasm_jobs immediately.
        let failing_executor = Arc::new(WasmExecutor::with_spawner(
            2,
            8,
            Arc::new(|_, _| Err(std::io::Error::other("cannot spawn"))),
        ));
        let failing_shared = Arc::new(Shared::with_wasm_executor(failing_executor));
        let failing_offload = WasmOffload {
            shared: Arc::clone(&failing_shared),
        };
        let err = failing_offload
            .submit("spawn-fail".to_owned(), "test spawn fail", || {
                unreachable!("work should not run on spawn error")
            })
            .expect_err("spawn should fail");
        assert!(matches!(err, WasmEnqueueError::SpawnFailed(_)));
        assert_eq!(failing_shared.queue.lock().wasm_jobs, 0);
        assert!(!failing_shared.queue.lock().has_work());
    }
}
