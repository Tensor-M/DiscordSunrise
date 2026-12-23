use crate::bridge::BridgeError;
use crate::store::Snowflake;
use crate::ui::HandlerId;

/// Tells plugins who came online, left or changed devices.
pub trait PresenceFeed: Send + Sync {
    /// The handler gets a click when there is something to take.
    fn watch_presences(
        &self,
        _plugin_id: &str,
        _handler_id: HandlerId,
    ) -> Result<(), BridgeError> {
        Err(BridgeError::Unavailable("watching presences".to_owned()))
    }

    /// Whose presence changed since the last time.
    fn take_changed_presences(&self, _plugin_id: &str, _handler_id: HandlerId) -> Vec<Snowflake> {
        Vec::new()
    }

    fn unwatch_presences(&self, _plugin_id: &str, _handler_id: HandlerId) {}
}
