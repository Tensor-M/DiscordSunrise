use std::sync::Arc;

use crate::{BridgeError, Snowflake};

/// The messages Discord has loaded.
pub trait LoadedMessages: Send + Sync {
    /// The newest messages of a channel, or of all channels, as the JSON that Discord got. Oldest
    /// first.
    fn loaded_messages(&self, _channel_id: Option<Snowflake>) -> Result<Vec<Arc<str>>, BridgeError> {
        Err(BridgeError::Unavailable("loaded messages".to_owned()))
    }
}
