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
use sunrise_abi::{HandlerId, OwnedUiEvent, UiEvent};
use sunrise_gpui::drawer::DrawerCommand;
use sunrise_gpui::interaction::settle_pending_values;
use sunrise_gpui::native_settings::{NativeSettingsAction, invalidate_phoenix_window};

use crate::session::SunriseCoreSession;

#[derive(Debug, Clone, PartialEq)]
pub enum UiJob {
    SettingsAction(NativeSettingsAction),
    DrawerCommand(DrawerCommand),
    ChatbarClick {
        button_id: String,
        handler_id: Option<HandlerId>,
    },
    PluginClick(HandlerId),
    /// Something the user did with a plugin's control. It waits its turn behind the setting
    /// changes that came before it, so the plugin reads the new values.
    PluginEvent(OwnedUiEvent),
    /// Hands what was clicked in the overlay to the plugins it belongs to.
    OverlayEvents,
    RefreshSnapshot,
}

impl UiJob {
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
            | (Self::RefreshSnapshot, Self::RefreshSnapshot) => true,
            _ => false,
        }
    }
}

#[derive(Default)]
struct Queue {
    jobs: VecDeque<UiJob>,
    is_busy: bool,
    is_closed: bool,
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

    /// Returns false if the jobs took longer than `timeout`.
    pub fn wait_until_idle(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut queue = self.shared.queue.lock();
        while queue.is_busy || !queue.jobs.is_empty() {
            if self
                .shared
                .changed
                .wait_until(&mut queue, deadline)
                .timed_out()
            {
                return !queue.is_busy && queue.jobs.is_empty();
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

fn run(shared: &Shared, session: &Weak<SunriseCoreSession>) {
    while let Some(job) = next_job(shared) {
        let started = Instant::now();
        let Some(session) = session.upgrade() else {
            return;
        };
        let outcome = catch_unwind(AssertUnwindSafe(|| session.run_ui_job(&job)));
        if outcome.is_err() {
            tracing::error!(?job, "a Sunrise UI job panicked");
        }
        drop(session);
        finish_job(shared, started);
    }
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
        shared.changed.wait(&mut queue);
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
