use crate::bridge::BridgeError;

/// Everything plugins can make Discord do with the account. Each one needs a click of the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountAction {
    /// "Share my activity" in Discord's settings.
    ShowActivity(bool),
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
}
