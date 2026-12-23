use std::sync::Arc;

use crate::{BridgeError, Snowflake};

/// The messages Discord has loaded.
pub trait LoadedMessages: Send + Sync {
    /// The newest messages of a channel, or of all channels, as the JSON that Discord got. Oldest
    /// first.
    fn loaded_messages(&self, _channel_id: Option<Snowflake>) -> Result<Vec<Arc<str>>, BridgeError> {
        Err(BridgeError::Unavailable("loaded messages".to_owned()))
    }

    /// The same for one message. None if Discord has not loaded it, or if it was deleted.
    fn loaded_message(&self, _id: Snowflake) -> Option<Arc<str>> {
        None
    }

    /// Goes on showing a message that is about to be deleted. False if that is not possible.
    fn keep_message(&self, _plugin_id: &str, _id: Snowflake) -> bool {
        false
    }

    /// Stops showing one message that the plugin has kept, or all of them, and lets go of the text.
    /// With an ID, the earlier versions of that message are gone too, also if it still exists.
    fn forget_messages(&self, _plugin_id: &str, _id: Option<Snowflake>) {}
}
