use sunrise_abi::{AccountAction, AccountActions, BridgeError};
use sunrise_gpui::account_actions::run_account_action;
use sunrise_gpui::share_activity::shows_activity;

use super::SunriseHostBridge;

impl AccountActions for SunriseHostBridge {
    fn run_account_action(&self, action: AccountAction) -> Result<(), BridgeError> {
        if run_account_action(action) {
            return Ok(());
        }
        Err(BridgeError::Unavailable(
            "this cannot be changed in this version of Discord".to_owned(),
        ))
    }

    fn shows_activity(&self) -> Option<bool> {
        shows_activity()
    }
}
