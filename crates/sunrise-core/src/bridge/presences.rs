use std::collections::HashSet;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use sunrise_abi::{BridgeError, HandlerId, PresenceFeed, Snowflake, UiEvent};
use sunrise_gpui::interaction::emit_owned_ui_event;

use super::SunriseHostBridge;

/// After this long, a plugin that did not take what is new is told again.
const REMIND_AFTER: Duration = Duration::from_secs(5);

struct Watcher {
    plugin_id: String,
    handler_id: HandlerId,
    changed: HashSet<Snowflake>,
    told: Option<Instant>,
}

/// The plugins that want to know about presences. What changes until a plugin gets to it adds up,
/// so a plugin is asked once and not once per person.
#[derive(Default)]
pub(super) struct PresenceWatchers(Mutex<Vec<Watcher>>);

impl PresenceWatchers {
    pub(super) fn remove_plugin(&self, plugin_id: &str) {
        self.0.lock().retain(|watcher| watcher.plugin_id != plugin_id);
    }

    fn tell(&self, changed: &[Snowflake]) {
        let mut to_tell = Vec::new();
        for watcher in self.0.lock().iter_mut() {
            watcher.changed.extend(changed);
            if watcher.told.is_none_or(|at| at.elapsed() > REMIND_AFTER) {
                watcher.told = Some(Instant::now());
                to_tell.push((watcher.plugin_id.clone(), watcher.handler_id));
            }
        }
        for (plugin_id, handler_id) in to_tell {
            emit_owned_ui_event(Some(&plugin_id), handler_id, None, None, UiEvent::Click);
        }
    }
}

impl SunriseHostBridge {
    /// Call this after the store took in something from Discord.
    pub(super) fn tell_changed_presences(&self) {
        let changed = self.shadow_store.take_changed_presences();
        if !changed.is_empty() {
            self.presence_watchers.tell(&changed);
        }
    }
}

impl PresenceFeed for SunriseHostBridge {
    fn watch_presences(&self, plugin_id: &str, handler_id: HandlerId) -> Result<(), BridgeError> {
        self.presence_watchers.0.lock().push(Watcher {
            plugin_id: plugin_id.to_owned(),
            handler_id,
            changed: HashSet::new(),
            told: None,
        });
        Ok(())
    }

    fn take_changed_presences(&self, plugin_id: &str, handler_id: HandlerId) -> Vec<Snowflake> {
        let mut watchers = self.presence_watchers.0.lock();
        let watcher = watchers
            .iter_mut()
            .find(|watcher| watcher.handler_id == handler_id && watcher.plugin_id == plugin_id);
        let Some(watcher) = watcher else {
            return Vec::new();
        };
        watcher.told = None;
        std::mem::take(&mut watcher.changed).into_iter().collect()
    }

    fn unwatch_presences(&self, plugin_id: &str, handler_id: HandlerId) {
        self.presence_watchers
            .0
            .lock()
            .retain(|watcher| watcher.handler_id != handler_id || watcher.plugin_id != plugin_id);
    }
}
