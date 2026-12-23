use crate::bridge::BridgeError;
use crate::ui::HandlerId;

/// Everything plugins can make Discord do with the account. Each one needs a click of the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountAction {
    /// "Share my activity" in Discord's settings.
    ShowActivity(bool),
}

/// Marks every server as read, and every DM. It cannot be undone, so it needs a click as well.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarkAllRead {
    pub plugin_id: String,
    pub dms: bool,
    pub muted_servers: bool,
    /// Gets `UiEvent::Input` with how many servers and DMs Discord is marking as read, as JSON,
    /// or with `null` if Discord could not do it.
    pub handler_id: HandlerId,
}

/// Account actions that Discord carries out itself.
pub trait AccountActions: Send + Sync {
    fn run_account_action(&self, _action: AccountAction) -> Result<(), BridgeError> {
        Err(BridgeError::Unavailable(
            "this cannot be changed in this version of Discord".to_owned(),
        ))
    }

    /// Whether "Share my activity" is on. None while it is not known.
    fn shows_activity(&self) -> Option<bool> {
        None
    }

    fn mark_all_read(&self, _request: MarkAllRead) -> Result<(), BridgeError> {
        Err(BridgeError::Unavailable(
            "this version of Discord cannot mark everything as read".to_owned(),
        ))
    }
}
