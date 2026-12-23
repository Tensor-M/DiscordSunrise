use std::collections::VecDeque;
use std::time::{Duration, Instant};

use parking_lot::{Condvar, Mutex};
use serde_json::json;
use sunrise_abi::{GatewayEvent, ShadowStoreReader, Snowflake};

use super::SunriseHostBridge;

const MAX_TOLD: usize = 256;

/// The deleted messages that plugins have heard of. If the user deletes one, Discord removes it
/// first and gets the event for it later. Plugins hear of each only once, whatever comes first.
#[derive(Default)]
pub struct ToldDeletes {
    ids: Mutex<VecDeque<Snowflake>>,
    is_told: Condvar,
}

impl ToldDeletes {
    /// None if the plugins know about this message. If someone is telling them right now, this
    /// waits until that is done, so that Discord does not go on before.
    pub(super) fn once<T>(&self, id: Snowflake, tell: impl FnOnce() -> T) -> Option<T> {
        let mut ids = self.ids.lock();
        if ids.contains(&id) {
            return None;
        }
        let answer = tell();
        if ids.len() >= MAX_TOLD {
            ids.pop_front();
        }
        ids.push_back(id);
        self.is_told.notify_all();
        Some(answer)
    }

    fn wait_for(&self, id: Snowflake, timeout: Duration) -> bool {
        let until = Instant::now() + timeout;
        let Some(mut ids) = self.ids.try_lock_until(until) else {
            return false;
        };
        while !ids.contains(&id) {
            if self.is_told.wait_until(&mut ids, until).timed_out() {
                return ids.contains(&id);
            }
        }
        true
    }
}

impl SunriseHostBridge {
    /// Tells the plugins about a message that Discord is about to remove, like the event would.
    pub fn tell_removed_message(&self, channel_id: Snowflake, id: Snowflake) {
        let mut payload = json!({ "id": id.to_string(), "channel_id": channel_id.to_string() });
        let channel = self.shadow_store.get_channel(channel_id);
        if let Some(guild_id) = channel.and_then(|channel| channel.guild_id) {
            payload["guild_id"] = guild_id.to_string().into();
        }
        self.dispatch_inbound_gateway(&GatewayEvent {
            name: "MESSAGE_DELETE".to_owned(),
            domain_id: 0,
            payload_json: payload.to_string(),
            seq: None,
            synthetic: false,
        });
    }

    /// Whether the plugins knew about the deleted message in time.
    pub fn wait_for_told_delete(&self, id: Snowflake, timeout: Duration) -> bool {
        self.told_deletes.wait_for(id, timeout)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_delete_is_told_once_and_waiting_for_it_ends() {
        let told = ToldDeletes::default();
        assert!(!told.wait_for(1, Duration::from_millis(5)));
        std::thread::scope(|scope| {
            let waiting = scope.spawn(|| told.wait_for(1, Duration::from_secs(10)));
            assert_eq!(told.once(1, || "told"), Some("told"));
            assert!(waiting.join().unwrap());
        });
        assert_eq!(told.once(1, || "again"), None);
        told.once(2, || {
            let waited = std::thread::scope(|scope| {
                let waiting = scope.spawn(|| told.wait_for(2, Duration::from_millis(5)));
                waiting.join().unwrap()
            });
            assert!(!waited, "a slow plugin does not hold Discord up for long");
        });
        for id in 3..=MAX_TOLD as u64 + 3 {
            told.once(id, || ());
        }
        assert_eq!(told.ids.lock().len(), MAX_TOLD);
    }
}
