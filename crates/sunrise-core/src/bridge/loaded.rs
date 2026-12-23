use std::collections::VecDeque;
use std::sync::Arc;

use parking_lot::Mutex;
use sunrise_abi::{BridgeError, LoadedMessages, ShadowStoreReader, Snowflake};
use sunrise_data::ShadowStore;
use sunrise_hooks::{can_keep_messages, forget_kept_messages, keep_message};

use super::SunriseHostBridge;

/// Reading more takes a plugin longer than it is allowed to run.
const MAX_LOADED_MESSAGES: usize = 200;
const MAX_WAITING_MESSAGES: usize = 8_000;
const MAX_WAITING_BYTES: usize = 16 * 1024 * 1024;

/// Messages on their way from Discord's threads to the store, and then to the plugins.
#[derive(Default)]
pub struct LoadedMessageQueue {
    waiting: Mutex<Waiting>,
    stored: Mutex<Vec<Arc<str>>>,
}

#[derive(Default)]
struct Waiting {
    messages: VecDeque<String>,
    bytes: usize,
}

impl LoadedMessageQueue {
    /// True if nothing was waiting before.
    fn push(&self, json: &str) -> bool {
        let mut waiting = self.waiting.lock();
        let is_first = waiting.messages.is_empty();
        waiting.bytes += json.len();
        waiting.messages.push_back(json.to_owned());
        while waiting.messages.len() > MAX_WAITING_MESSAGES || waiting.bytes > MAX_WAITING_BYTES {
            let Some(oldest) = waiting.messages.pop_front() else {
                break;
            };
            waiting.bytes -= oldest.len();
        }
        is_first
    }

    fn store_waiting(&self, store: &ShadowStore) {
        // Held until everything is in the store, so that whoever comes second can rely on it.
        let mut stored = self.stored.lock();
        let waiting = std::mem::take(&mut *self.waiting.lock());
        stored.extend(
            waiting
                .messages
                .iter()
                .filter_map(|json| store.ingest_loaded_message(json)),
        );
    }
}

impl SunriseHostBridge {
    /// Remembers a message that Discord has just read. True if someone has to call
    /// `take_loaded_messages` for it.
    pub fn queue_loaded_message(&self, json: &str) -> bool {
        self.loaded.push(json)
    }

    /// Puts the queued messages in the store. What happens to a message can only be understood
    /// once it is there.
    pub(super) fn store_loaded_messages(&self) {
        self.loaded.store_waiting(&self.shadow_store);
    }

    /// The messages that are new since the last call.
    pub fn take_loaded_messages(&self) -> Vec<Arc<str>> {
        self.store_loaded_messages();
        std::mem::take(&mut *self.loaded.stored.lock())
    }
}

impl LoadedMessages for SunriseHostBridge {
    fn loaded_messages(&self, channel_id: Option<Snowflake>) -> Result<Vec<Arc<str>>, BridgeError> {
        self.store_loaded_messages();
        Ok(self
            .shadow_store
            .loaded_messages(channel_id, MAX_LOADED_MESSAGES))
    }

    fn loaded_message(&self, id: Snowflake) -> Option<Arc<str>> {
        self.store_loaded_messages();
        (!self.shadow_store.is_message_deleted(id))
            .then(|| self.shadow_store.message_json(id))
            .flatten()
    }

    fn keep_message(&self, plugin_id: &str, id: Snowflake) -> bool {
        self.store_loaded_messages();
        let message = self
            .shadow_store
            .get_message(id)
            .zip(self.shadow_store.message_json(id));
        let Some((message, json)) = message.filter(|_| can_keep_messages()) else {
            return false;
        };
        keep_message(plugin_id, message.channel_id, id, json);
        true
    }

    fn forget_messages(&self, plugin_id: &str, id: Option<Snowflake>) {
        if let Some(id) = id {
            self.shadow_store.forget_edits(id);
        }
        for id in forget_kept_messages(plugin_id, id) {
            self.shadow_store.forget_message(id);
        }
    }
}
