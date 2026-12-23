use crate::bridge::BridgeError;
use crate::store::Snowflake;
use crate::ui::HandlerId;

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
