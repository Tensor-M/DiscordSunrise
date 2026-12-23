use crate::bridge::BridgeError;
use crate::ui::HandlerId;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountAction {
    ShowActivity(bool),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarkAllRead {
    pub plugin_id: String,
    pub dms: bool,
    pub muted_servers: bool,
    pub handler_id: HandlerId,
}

pub trait AccountActions: Send + Sync {
    fn run_account_action(&self, _action: AccountAction) -> Result<(), BridgeError> {
        Err(BridgeError::Unavailable(
            "this cannot be changed in this version of Discord".to_owned(),
        ))
    }

    fn shows_activity(&self) -> Option<bool> {
        None
    }

    fn mark_all_read(&self, _request: MarkAllRead) -> Result<(), BridgeError> {
        Err(BridgeError::Unavailable(
            "this version of Discord cannot mark everything as read".to_owned(),
        ))
    }
}
