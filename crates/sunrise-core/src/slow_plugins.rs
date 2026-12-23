//! Plugins that took too long to start, for example because Windows was still starting everything
//! else. They get another chance.

use parking_lot::Mutex;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

const RETRY_AFTER: [Duration; 2] = [Duration::from_secs(10), Duration::from_secs(60)];

struct Retry {
    due: Instant,
    tries: usize,
}

#[derive(Default)]
pub(crate) struct SlowPlugins(Mutex<BTreeMap<String, Retry>>);

impl SlowPlugins {
    /// Plans the next try of a plugin that was too slow again. None if it had all its chances.
    pub fn plan_retry(&self, plugin_id: &str, now: Instant) -> Option<Instant> {
        let mut plugins = self.0.lock();
        let tries = plugins.remove(plugin_id).map_or(0, |retry| retry.tries);
        let due = now + *RETRY_AFTER.get(tries)?;
        let retry = Retry {
            due,
            tries: tries + 1,
        };
        plugins.insert(plugin_id.to_owned(), retry);
        Some(due)
    }

    /// Call this when the plugin runs, or is not wanted any more.
    pub fn forget(&self, plugin_id: &str) {
        self.0.lock().remove(plugin_id);
    }

    pub fn is_waiting(&self, plugin_id: &str) -> bool {
        self.due_at(plugin_id).is_some()
    }

    pub fn due_at(&self, plugin_id: &str) -> Option<Instant> {
        self.0.lock().get(plugin_id).map(|retry| retry.due)
    }

    pub fn due(&self, now: Instant) -> Vec<String> {
        let plugins = self.0.lock();
        let due = plugins.iter().filter(|(_, retry)| retry.due <= now);
        due.map(|(plugin_id, _)| plugin_id.clone()).collect()
    }

    pub fn next_due(&self) -> Option<Instant> {
        self.0.lock().values().map(|retry| retry.due).min()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plugin_is_not_tried_forever() {
        let (slow, start) = (SlowPlugins::default(), Instant::now());
        let after = |seconds| start + Duration::from_secs(seconds);
        assert_eq!(slow.plan_retry("a", start), Some(after(10)));
        assert_eq!(slow.due(after(9)), Vec::<String>::new());
        assert_eq!(slow.due(after(10)), ["a"]);
        assert_eq!(slow.plan_retry("a", after(12)), Some(after(72)));
        assert_eq!(slow.plan_retry("a", after(74)), None);
        assert!(!slow.is_waiting("a") && slow.next_due().is_none());
        assert_eq!(slow.plan_retry("a", after(80)), Some(after(90)), "the user turned it on again");
    }
}
