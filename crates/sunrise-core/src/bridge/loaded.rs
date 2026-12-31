use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use parking_lot::Mutex;
use sunrise_abi::{BridgeError, LoadedMessages, MessageEdit, ShadowStoreReader, Snowflake};
use sunrise_data::ShadowStore;
use sunrise_hooks::{can_keep_messages, forget_kept_messages, keep_message};

use super::SunriseHostBridge;

const MAX_LOADED_MESSAGES: usize = 200;
const MAX_WAITING_MESSAGES: usize = 8_000;
const MAX_WAITING_BYTES: usize = 16 * 1024 * 1024;
const MAX_CLEARED_EDITS_PER_PLUGIN: usize = 4_096;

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

#[derive(Default)]
struct PluginEditWatermarks {
    watermarks: HashMap<Snowflake, usize>,
    order: VecDeque<Snowflake>,
}

#[derive(Default)]
pub(super) struct ClearedEditWatermarks {
    by_plugin: Mutex<HashMap<String, PluginEditWatermarks>>,
}

impl ClearedEditWatermarks {
    fn record(&self, plugin_id: &str, message_id: Snowflake, edit_count: usize) {
        if edit_count == 0 {
            return;
        }
        let mut by_plugin = self.by_plugin.lock();
        let state = by_plugin.entry(plugin_id.to_owned()).or_default();
        if let Some(existing) = state.watermarks.get_mut(&message_id) {
            *existing = (*existing).max(edit_count);
            return;
        }
        while state.order.len() >= MAX_CLEARED_EDITS_PER_PLUGIN {
            let Some(oldest) = state.order.pop_front() else {
                break;
            };
            state.watermarks.remove(&oldest);
        }
        state.order.push_back(message_id);
        state.watermarks.insert(message_id, edit_count);
    }

    fn clear_plugin(&self, plugin_id: &str) {
        self.by_plugin.lock().remove(plugin_id);
    }

    fn remove_message(&self, message_id: Snowflake) {
        let mut by_plugin = self.by_plugin.lock();
        by_plugin.retain(|_, state| {
            if state.watermarks.remove(&message_id).is_some() {
                state.order.retain(|id| *id != message_id);
            }
            !state.watermarks.is_empty()
        });
    }

    pub(super) fn filter_edits(
        &self,
        plugin_id: &str,
        message_id: Snowflake,
        mut edits: Vec<MessageEdit>,
    ) -> Vec<MessageEdit> {
        let watermark = self
            .by_plugin
            .lock()
            .get(plugin_id)
            .and_then(|state| state.watermarks.get(&message_id).copied())
            .unwrap_or(0);
        if watermark == 0 {
            return edits;
        }
        if watermark >= edits.len() {
            return Vec::new();
        }
        edits.split_off(watermark)
    }
}

impl LoadedMessageQueue {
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
    pub fn queue_loaded_message(&self, json: &str) -> bool {
        self.loaded.push(json)
    }

    pub(super) fn store_loaded_messages(&self) {
        self.loaded.store_waiting(&self.shadow_store);
    }

    pub fn take_loaded_messages(&self) -> Vec<Arc<str>> {
        self.store_loaded_messages();
        std::mem::take(&mut *self.loaded.stored.lock())
    }

    fn keep_message_inner(&self, plugin_id: &str, id: Snowflake, hooks_ready: bool) -> bool {
        self.store_loaded_messages();
        if !self.shadow_store.is_message_deleted(id) && !self.is_deleting_message(id) {
            return false;
        }
        let message = self
            .shadow_store
            .get_message(id)
            .zip(self.shadow_store.message_json(id));
        let Some((message, json)) = message.filter(|_| hooks_ready) else {
            return false;
        };
        keep_message(plugin_id, message.channel_id, id, json);
        true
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
        self.keep_message_inner(plugin_id, id, can_keep_messages())
    }

    fn forget_messages(&self, plugin_id: &str, id: Option<Snowflake>) {
        if let Some(id) = id {
            let edit_count = self.shadow_store.get_message_edits(id).len();
            self.cleared_edits.record(plugin_id, id, edit_count);
        } else {
            self.cleared_edits.clear_plugin(plugin_id);
        }
        for id in forget_kept_messages(plugin_id, id) {
            if self.shadow_store.is_message_deleted(id) {
                self.shadow_store.forget_message(id);
                self.cleared_edits.remove_message(id);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use sunrise_abi::{GatewayEventRef, GatewayInterceptOutcome, LoadedMessages, ShadowStoreReader};
    use sunrise_data::EventPredicate;
    use sunrise_hooks::is_message_kept;

    use crate::bridge::{SunriseBridgeConfig, SunriseHostBridge};

    fn test_bridge() -> (tempfile::TempDir, SunriseHostBridge) {
        let dir = tempfile::tempdir().expect("tempdir");
        let bridge = SunriseHostBridge::new(SunriseBridgeConfig::headless(dir.path()))
            .expect("bridge");
        (dir, bridge)
    }

    fn message_json(id: u64, channel_id: u64, content: &str, edited_at: Option<&str>) -> String {
        json!({
            "id": id.to_string(),
            "channel_id": channel_id.to_string(),
            "type": 0,
            "content": content,
            "attachments": [],
            "author": { "id": "99", "username": "friend" },
            "timestamp": "2026-12-20T12:00:00Z",
            "edited_timestamp": edited_at,
        })
        .to_string()
    }

    #[test]
    fn live_messages_cannot_be_kept_or_unlinked_from_shadow_store() {
        let (_dir, bridge) = test_bridge();
        let id = 91_000_000_001u64;
        bridge
            .shadow_store()
            .ingest_event("MESSAGE_CREATE", &message_json(id, 400, "live", None))
            .unwrap();

        assert!(!bridge.keep_message_inner("plugin-a", id, true));
        assert!(!is_message_kept(id));

        // Even if an entry were somehow present in KeptMessages for a live message,
        // forget_messages must not unlink a non-deleted message from ShadowStore.
        sunrise_hooks::keep_message("plugin-a", 400, id, "{}".into());
        assert!(is_message_kept(id));
        bridge.forget_messages("plugin-a", Some(id));
        assert!(!is_message_kept(id));
        assert!(bridge.shadow_store().get_message(id).is_some());
        assert!(bridge.loaded_message(id).is_some());
    }

    #[test]
    fn multi_owner_kept_deleted_message_and_edit_history_are_isolated_across_plugins() {
        let (_dir, bridge) = test_bridge();
        let id = 91_000_000_002u64;
        bridge
            .shadow_store()
            .ingest_event("MESSAGE_CREATE", &message_json(id, 400, "v1", None))
            .unwrap();
        bridge
            .shadow_store()
            .ingest_event(
                "MESSAGE_UPDATE",
                &message_json(id, 400, "v2", Some("2026-12-20T12:01:00Z")),
            )
            .unwrap();

        // Plugin B clearing edits for `id` must not wipe shared ShadowStore edits or plugin A's view.
        assert_eq!(bridge.get_message_edits(id).len(), 1);
        assert_eq!(bridge.get_message_edits_for_plugin("plugin-a", id).len(), 1);
        assert_eq!(bridge.get_message_edits_for_plugin("plugin-b", id).len(), 1);

        bridge.forget_messages("plugin-b", Some(id));
        assert_eq!(bridge.get_message_edits(id).len(), 1);
        assert_eq!(bridge.get_message_edits_for_plugin("plugin-a", id).len(), 1);
        assert!(bridge.get_message_edits_for_plugin("plugin-b", id).is_empty());

        // Subsequent edits still show up for plugin B without bringing back cleared ones.
        bridge
            .shadow_store()
            .ingest_event(
                "MESSAGE_UPDATE",
                &message_json(id, 400, "v3", Some("2026-12-20T12:02:00Z")),
            )
            .unwrap();
        assert_eq!(bridge.get_message_edits(id).len(), 2);
        assert_eq!(bridge.get_message_edits_for_plugin("plugin-a", id).len(), 2);
        let b_edits = bridge.get_message_edits_for_plugin("plugin-b", id);
        assert_eq!(b_edits.len(), 1);
        assert_eq!(b_edits[0].previous_content, "v2");

        // Mark deleted; both plugins keep it.
        bridge.shadow_store().mark_message_deleted(id);
        assert!(bridge.keep_message_inner("plugin-a", id, true));
        assert!(bridge.keep_message_inner("plugin-b", id, true));
        assert!(is_message_kept(id));

        // Plugin B forgets `id`: plugin A still keeps it and ShadowStore still retains it.
        bridge.forget_messages("plugin-b", Some(id));
        assert!(is_message_kept(id));
        assert!(bridge.shadow_store().get_message(id).is_some());
        assert_eq!(bridge.get_message_edits(id).len(), 2);

        // Plugin A forgets `id`: now no plugin keeps it, so deleted message is unlinked.
        bridge.forget_messages("plugin-a", Some(id));
        assert!(!is_message_kept(id));
        assert!(bridge.shadow_store().get_message(id).is_none());
    }

    #[test]
    fn keeping_message_during_in_flight_message_delete_succeeds_while_live_fails() {
        let (_dir, bridge) = test_bridge();
        let id = 91_000_000_003u64;
        let other_live_id = 91_000_000_004u64;
        for msg_id in [id, other_live_id] {
            bridge
                .shadow_store()
                .ingest_event("MESSAGE_CREATE", &message_json(msg_id, 400, "hi", None))
                .unwrap();
        }

        let bridge_ptr = &bridge as *const SunriseHostBridge as usize;
        bridge.gateway_pipeline().register_inbound_ref_fn(
            "test-delete-hook",
            0,
            EventPredicate::for_events(["MESSAGE_DELETE"]),
            move |_| {
                // SAFETY: `bridge` outlives the synchronous `dispatch_inbound_gateway_ref` call.
                let bridge = unsafe { &*(bridge_ptr as *const SunriseHostBridge) };
                // During MESSAGE_DELETE, the message is still readable via loaded_message...
                assert!(bridge.loaded_message(id).is_some());
                // ...and keep_message succeeds for the message being deleted...
                assert!(bridge.keep_message_inner("logger", id, true));
                // ...while another live message still cannot be kept.
                assert!(!bridge.keep_message_inner("logger", other_live_id, true));
                GatewayInterceptOutcome::Pass
            },
        );

        let payload = json!({ "id": id.to_string(), "channel_id": "400" }).to_string();
        bridge.dispatch_inbound_gateway_ref(GatewayEventRef {
            name: "MESSAGE_DELETE",
            domain_id: 0,
            payload_json: &payload,
            seq: None,
            synthetic: false,
        });

        assert!(bridge.is_message_deleted(id));
        assert!(is_message_kept(id));
        assert!(!is_message_kept(other_live_id));

        bridge.forget_messages("logger", Some(id));
        assert!(!is_message_kept(id));
        assert!(bridge.shadow_store().get_message(id).is_none());
    }

    #[test]
    fn bulk_delete_in_flight_keep_and_unload_forget_all_cleanup() {
        let (_dir, bridge) = test_bridge();
        let bulk_a = 91_000_000_010u64;
        let bulk_b = 91_000_000_011u64;
        let live_id = 91_000_000_012u64;
        for msg_id in [bulk_a, bulk_b, live_id] {
            bridge
                .shadow_store()
                .ingest_event("MESSAGE_CREATE", &message_json(msg_id, 400, "hi", None))
                .unwrap();
        }

        let bridge_ptr = &bridge as *const SunriseHostBridge as usize;
        bridge.gateway_pipeline().register_inbound_ref_fn(
            "test-bulk-delete-hook",
            0,
            EventPredicate::for_events(["MESSAGE_DELETE_BULK"]),
            move |_| {
                // SAFETY: `bridge` outlives the synchronous `dispatch_inbound_gateway_ref` call.
                let bridge = unsafe { &*(bridge_ptr as *const SunriseHostBridge) };
                assert!(bridge.keep_message_inner("plugin-a", bulk_a, true));
                assert!(bridge.keep_message_inner("plugin-a", bulk_b, true));
                assert!(bridge.keep_message_inner("plugin-b", bulk_b, true));
                assert!(!bridge.keep_message_inner("plugin-a", live_id, true));
                GatewayInterceptOutcome::Pass
            },
        );

        let payload = json!({
            "ids": [bulk_a.to_string(), bulk_b.to_string()],
            "channel_id": "400"
        })
        .to_string();
        bridge.dispatch_inbound_gateway_ref(GatewayEventRef {
            name: "MESSAGE_DELETE_BULK",
            domain_id: 0,
            payload_json: &payload,
            seq: None,
            synthetic: false,
        });

        assert!(bridge.is_message_deleted(bulk_a));
        assert!(bridge.is_message_deleted(bulk_b));
        assert!(!bridge.is_message_deleted(live_id));

        // Simulating plugin-a unload via forget_messages("plugin-a", None):
        // bulk_a (only owned by plugin-a) is unlinked, while bulk_b (shared with plugin-b) stays.
        bridge.forget_messages("plugin-a", None);
        assert!(!is_message_kept(bulk_a));
        assert!(bridge.shadow_store().get_message(bulk_a).is_none());
        assert!(is_message_kept(bulk_b));
        assert!(bridge.shadow_store().get_message(bulk_b).is_some());

        // Unloading plugin-b releases bulk_b cleanly.
        bridge.forget_messages("plugin-b", None);
        assert!(!is_message_kept(bulk_b));
        assert!(bridge.shadow_store().get_message(bulk_b).is_none());
    }
}
