//! Does the work behind Sunrise's buttons and switches on a thread of its own.
//!
//! Clicks arrive on Discord's UI thread. Loading a plugin, running its JavaScript or downloading
//! a package there would freeze Discord until it is done. A plugin can also close its own dialog
//! from JavaScript, and answering that on the same call stack would wait for the JavaScript
//! engine that is waiting for the answer.

use parking_lot::{Condvar, Mutex};
use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

const WASM_WORKER_THREADS: usize = 4;
use sunrise_abi::{HandlerId, OwnedUiEvent, RestRequest, Snowflake, UiEvent};
use sunrise_data::MarketplacePackage;
use sunrise_gpui::drawer::DrawerCommand;
use sunrise_gpui::interaction::settle_pending_values;
use sunrise_gpui::native_settings::{NativeSettingsAction, invalidate_phoenix_window};
use sunrise_gpui::slash_commands::TypedCommand;
use sunrise_runtime::MessageVerdict;

use crate::session::SunriseCoreSession;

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
    /// WASM UI jobs currently running on the bounded WASM worker pool.
    wasm_in_flight: usize,
    is_busy: bool,
    is_closed: bool,
    timers_due: Option<Instant>,
}

impl Queue {
    fn has_work(&self) -> bool {
        self.is_busy || self.fetches > 0 || self.wasm_in_flight > 0 || !self.jobs.is_empty()
    }
}

#[derive(Default)]
struct Shared {
    queue: Mutex<Queue>,
    changed: Condvar,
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
        let mut queue = self.shared.queue.lock();
        match queue.jobs.back_mut() {
            Some(last) if job.replaces(last) => *last = job,
            _ => queue.jobs.push_back(job),
        }
        self.shared.changed.notify_all();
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
    }
}

struct WasmJob {
    session: Arc<SunriseCoreSession>,
    job: UiJob,
    started: Instant,
}

struct WasmJobPool {
    tx: mpsc::Sender<WasmJob>,
}

impl WasmJobPool {
    fn start(shared: Arc<Shared>) -> Self {
        let (tx, rx) = mpsc::channel::<WasmJob>();
        let rx = Arc::new(Mutex::new(rx));
        for index in 0..WASM_WORKER_THREADS {
            let rx = Arc::clone(&rx);
            let shared = shared.clone();
            let _ = std::thread::Builder::new()
                .name(format!("sunrise-wasm-ui-{index}"))
                .spawn(move || {
                    loop {
                        let task = {
                            let guard = rx.lock();
                            guard.recv()
                        };
                        let Ok(task) = task else {
                            break;
                        };
                        let outcome = catch_unwind(AssertUnwindSafe(|| {
                            task.session.run_ui_job(&task.job)
                        }));
                        if outcome.is_err() {
                            tracing::error!(job = task.job.name(), "a Sunrise WASM UI job panicked");
                        }
                        drop(task.session);
                        let should_settle = {
                            let mut queue = shared.queue.lock();
                            queue.wasm_in_flight = queue.wasm_in_flight.saturating_sub(1);
                            queue.jobs.is_empty() && queue.wasm_in_flight == 0 && !queue.is_busy
                        };
                        if should_settle && settle_pending_values(task.started) {
                            invalidate_phoenix_window();
                        }
                        shared.changed.notify_all();
                    }
                });
        }
        Self { tx }
    }

    fn dispatch(&self, shared: &Shared, session: Arc<SunriseCoreSession>, job: UiJob, started: Instant) {
        shared.queue.lock().wasm_in_flight += 1;
        if let Err(err) = self.tx.send(WasmJob {
            session,
            job,
            started,
        }) {
            shared.queue.lock().wasm_in_flight =
                shared.queue.lock().wasm_in_flight.saturating_sub(1);
            let task = err.0;
            let _ = catch_unwind(AssertUnwindSafe(|| task.session.run_ui_job(&task.job)));
            shared.changed.notify_all();
        }
    }
}

fn run(shared: &Arc<Shared>, session: &Weak<SunriseCoreSession>) {
    let mut wasm_pool: Option<WasmJobPool> = None;
    while let Some(job) = next_job(shared) {
        let started = Instant::now();
        let Some(session) = session.upgrade() else {
            return;
        };
        // GitHub can take a while to answer. Other clicks do not wait for that.
        match &job {
            UiJob::SettingsAction(
                NativeSettingsAction::RefreshMarketplace | NativeSettingsAction::OpenMarketplace,
            ) => {
                std::thread::spawn(move || session.run_ui_job(&job));
                finish_job(shared, started);
                continue;
            }
            UiJob::SettingsAction(NativeSettingsAction::InstallMarketplacePlugin { plugin_id }) => {
                fetch_plugin(shared.clone(), session, plugin_id.clone());
                finish_job(shared, started);
                continue;
            }
            _ => {}
        }
        if session.is_wasm_ui_job(&job) {
            let pool = wasm_pool.get_or_insert_with(|| WasmJobPool::start(shared.clone()));
            pool.dispatch(shared, session, job, started);
            finish_job(shared, started);
            continue;
        }
        let outcome = catch_unwind(AssertUnwindSafe(|| session.run_ui_job(&job)));
        if outcome.is_err() {
            tracing::error!(job = job.name(), "a Sunrise UI job panicked");
        }
        drop(session);
        finish_job(shared, started);
    }
}

fn fetch_plugin(shared: Arc<Shared>, session: Arc<SunriseCoreSession>, plugin_id: String) {
    let request = session.begin_marketplace_install(&plugin_id);
    shared.queue.lock().fetches += 1;
    std::thread::spawn(move || {
        let fetch = AssertUnwindSafe(|| session.fetch_marketplace_package(&plugin_id));
        let package =
            catch_unwind(fetch).unwrap_or_else(|_| Err("the download crashed".to_owned()));
        let mut queue = shared.queue.lock();
        queue.fetches -= 1;
        queue.jobs.push_back(UiJob::InstallPackage {
            plugin_id,
            request,
            package,
        });
        shared.changed.notify_all();
    });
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
    let is_last = {
        let queue = shared.queue.lock();
        queue.jobs.is_empty() && queue.wasm_in_flight == 0
    };
    // Controls show what was asked for until everything is done, then what came of it.
    if is_last && settle_pending_values(started) {
        invalidate_phoenix_window();
    }
    shared.queue.lock().is_busy = false;
    shared.changed.notify_all();
}
