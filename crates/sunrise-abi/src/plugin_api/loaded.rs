use std::sync::Arc;

use crate::{BridgeError, Snowflake};

pub trait LoadedMessages: Send + Sync {
    fn loaded_messages(&self, _channel_id: Option<Snowflake>) -> Result<Vec<Arc<str>>, BridgeError> {
        Err(BridgeError::Unavailable("loaded messages".to_owned()))
    }

    fn loaded_message(&self, _id: Snowflake) -> Option<Arc<str>> {
        None
    }

    fn keep_message(&self, _plugin_id: &str, _id: Snowflake) -> bool {
        false
    }

    fn forget_messages(&self, _plugin_id: &str, _id: Option<Snowflake>) {}
}
