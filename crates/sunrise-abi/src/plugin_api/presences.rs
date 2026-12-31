use crate::bridge::BridgeError;
use crate::store::Snowflake;
use crate::ui::HandlerId;

/// Maximum number of active presence watchers a single plugin may register concurrently.
pub const MAX_PRESENCE_WATCHERS_PER_PLUGIN: usize = 16;

/// Maximum number of pending changed user snowflakes buffered per presence watcher.
pub const MAX_PENDING_CHANGED_PRESENCES: usize = 4_096;

pub trait PresenceFeed: Send + Sync {
    fn watch_presences(
        &self,
        _plugin_id: &str,
        _handler_id: HandlerId,
    ) -> Result<(), BridgeError> {
        Err(BridgeError::Unavailable("watching presences".to_owned()))
    }

    fn take_changed_presences(&self, _plugin_id: &str, _handler_id: HandlerId) -> Vec<Snowflake> {
        Vec::new()
    }

    fn unwatch_presences(&self, _plugin_id: &str, _handler_id: HandlerId) {}
}
