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
    /// Hands the messages that Discord has loaded to the plugins.
    LoadedMessages,
    /// Tells the plugins about a message that Discord is about to remove.
    RemovedMessage {
        channel_id: Snowflake,
        id: Snowflake,
    },
    /// Whether others see the activity now.
    ShowsActivity(Option<bool>),
    RefreshSnapshot,
    /// Runs the plugin timers that are due, and hands over what plugins waited for.
    PluginTimers,
    /// Asks the plugins about a message that Discord has not sent yet.
    CheckMessage(TypedCommand),
    MessageVerdict {
        run: u64,
        turn: usize,
        verdict: MessageVerdict,
    },
    MessageTimeout(u64),
}

impl UiJob {
    /// All that is logged about a job. The rest can be what someone typed, even a key.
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
    is_busy: bool,
    is_closed: bool,
    /// When a plugin's timer is due next.
    timers_due: Option<Instant>,
}

impl Queue {
    fn has_work(&self) -> bool {
        self.is_busy || self.fetches > 0 || !self.jobs.is_empty()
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

    /// Call the result with the time when a plugin's timer is due.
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

fn run(shared: &Arc<Shared>, session: &Weak<SunriseCoreSession>) {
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
    let is_last = shared.queue.lock().jobs.is_empty();
    // Controls show what was asked for until everything is done, then what came of it.
    if is_last && settle_pending_values(started) {
        invalidate_phoenix_window();
    }
    shared.queue.lock().is_busy = false;
    shared.changed.notify_all();
}
