use std::collections::HashSet;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use sunrise_abi::{
    BridgeError, HandlerId, MAX_PENDING_CHANGED_PRESENCES, MAX_PRESENCE_WATCHERS_PER_PLUGIN,
    PresenceFeed, Snowflake, UiEvent,
};
use sunrise_gpui::interaction::emit_owned_ui_event;

use super::SunriseHostBridge;

const REMIND_AFTER: Duration = Duration::from_secs(5);

struct Watcher {
    plugin_id: String,
    handler_id: HandlerId,
    changed: HashSet<Snowflake>,
    told: Option<Instant>,
}

#[derive(Default)]
pub(super) struct PresenceWatchers(Mutex<Vec<Watcher>>);

impl PresenceWatchers {
    pub(super) fn watch(&self, plugin_id: &str, handler_id: HandlerId) -> Result<(), BridgeError> {
        let mut watchers = self.0.lock();
        if watchers
            .iter()
            .any(|watcher| watcher.plugin_id == plugin_id && watcher.handler_id == handler_id)
        {
            return Ok(());
        }
        let active_for_plugin = watchers
            .iter()
            .filter(|watcher| watcher.plugin_id == plugin_id)
            .count();
        if active_for_plugin >= MAX_PRESENCE_WATCHERS_PER_PLUGIN {
            return Err(BridgeError::QuotaExceeded(format!(
                "plugin {plugin_id} exceeded max presence watcher count of {MAX_PRESENCE_WATCHERS_PER_PLUGIN}"
            )));
        }
        watchers.push(Watcher {
            plugin_id: plugin_id.to_owned(),
            handler_id,
            changed: HashSet::new(),
            told: None,
        });
        Ok(())
    }

    pub(super) fn take_changed(&self, plugin_id: &str, handler_id: HandlerId) -> Vec<Snowflake> {
        let mut watchers = self.0.lock();
        let watcher = watchers
            .iter_mut()
            .find(|watcher| watcher.handler_id == handler_id && watcher.plugin_id == plugin_id);
        let Some(watcher) = watcher else {
            return Vec::new();
        };
        watcher.told = None;
        std::mem::take(&mut watcher.changed).into_iter().collect()
    }

    pub(super) fn unwatch(&self, plugin_id: &str, handler_id: HandlerId) {
        self.0
            .lock()
            .retain(|watcher| watcher.handler_id != handler_id || watcher.plugin_id != plugin_id);
    }

    pub(super) fn remove_plugin(&self, plugin_id: &str) {
        self.0.lock().retain(|watcher| watcher.plugin_id != plugin_id);
    }

    fn tell(&self, changed: &[Snowflake]) {
        let mut to_tell = Vec::new();
        for watcher in self.0.lock().iter_mut() {
            for &id in changed {
                if watcher.changed.len() >= MAX_PENDING_CHANGED_PRESENCES {
                    break;
                }
                watcher.changed.insert(id);
            }
            if watcher.told.is_none_or(|at| at.elapsed() > REMIND_AFTER) {
                watcher.told = Some(Instant::now());
                to_tell.push((watcher.plugin_id.clone(), watcher.handler_id));
            }
        }
        for (plugin_id, handler_id) in to_tell {
            let changed = UiEvent::Input(String::new());
            emit_owned_ui_event(Some(&plugin_id), handler_id, None, None, changed);
        }
    }
}

impl SunriseHostBridge {
    pub(crate) fn tell_changed_presences(&self) {
        let changed = self.shadow_store.take_changed_presences();
        if !changed.is_empty() {
            self.presence_watchers.tell(&changed);
        }
    }
}

impl PresenceFeed for SunriseHostBridge {
    fn watch_presences(&self, plugin_id: &str, handler_id: HandlerId) -> Result<(), BridgeError> {
        self.presence_watchers.watch(plugin_id, handler_id)
    }

    fn take_changed_presences(&self, plugin_id: &str, handler_id: HandlerId) -> Vec<Snowflake> {
        self.presence_watchers.take_changed(plugin_id, handler_id)
    }

    fn unwatch_presences(&self, plugin_id: &str, handler_id: HandlerId) {
        self.presence_watchers.unwatch(plugin_id, handler_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn watch_deduplicates_per_plugin_and_handler() {
        let watchers = PresenceWatchers::default();
        for _ in 0..10 {
            watchers.watch("plugin-a", 1).expect("duplicate watch is idempotent");
        }
        assert_eq!(watchers.0.lock().len(), 1);

        watchers.tell(&[100, 200]);
        let drained = watchers.take_changed("plugin-a", 1);
        assert_eq!(drained.len(), 2);
        assert!(watchers.take_changed("plugin-a", 1).is_empty());
    }

    #[test]
    fn watch_enforces_per_plugin_quota_and_frees_on_unwatch_and_remove() {
        let watchers = PresenceWatchers::default();
        for id in 0..MAX_PRESENCE_WATCHERS_PER_PLUGIN as HandlerId {
            watchers.watch("plugin-a", id).expect("within quota");
        }
        // Re-watching an existing handler remains idempotent even at quota.
        watchers.watch("plugin-a", 0).expect("duplicate at quota");

        let err = watchers
            .watch("plugin-a", MAX_PRESENCE_WATCHERS_PER_PLUGIN as HandlerId)
            .expect_err("over quota");
        assert!(matches!(err, BridgeError::QuotaExceeded(_)), "got {err:?}");

        // Another plugin has its own independent quota.
        watchers.watch("plugin-b", 0).expect("other plugin unaffected");

        // Unwatching frees a slot.
        watchers.unwatch("plugin-a", 0);
        watchers
            .watch("plugin-a", MAX_PRESENCE_WATCHERS_PER_PLUGIN as HandlerId)
            .expect("slot freed by unwatch");

        // remove_plugin frees all slots for plugin-a without touching plugin-b.
        watchers.remove_plugin("plugin-a");
        assert_eq!(watchers.0.lock().len(), 1);
        watchers.watch("plugin-a", 999).expect("slot freed by remove_plugin");
    }

    #[test]
    fn tell_caps_pending_changed_presences() {
        let watchers = PresenceWatchers::default();
        watchers.watch("plugin-a", 1).expect("watch");

        let batch: Vec<Snowflake> = (1..=(MAX_PENDING_CHANGED_PRESENCES as u64 + 500)).collect();
        watchers.tell(&batch);

        {
            let guard = watchers.0.lock();
            assert_eq!(guard[0].changed.len(), MAX_PENDING_CHANGED_PRESENCES);
        }

        let drained = watchers.take_changed("plugin-a", 1);
        assert_eq!(drained.len(), MAX_PENDING_CHANGED_PRESENCES);
        assert!(watchers.take_changed("plugin-a", 1).is_empty());
    }
}
