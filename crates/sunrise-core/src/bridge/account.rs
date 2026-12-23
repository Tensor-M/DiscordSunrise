use sunrise_abi::{
    AccountAction, AccountActions, BridgeError, MarkAllRead, ShadowStoreReader, UiEvent,
};
use sunrise_gpui::account_actions::run_account_action;
use sunrise_gpui::interaction::emit_owned_ui_event;
use sunrise_gpui::read_all::{Marked, ReadMode, ReadTargets, mark_read};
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

    fn mark_all_read(&self, request: MarkAllRead) -> Result<(), BridgeError> {
        // Without this it would look as if there was nothing unread.
        let known = self.shadow_store().stats();
        if known.guilds == 0 && known.channels == 0 {
            return Err(BridgeError::Unavailable(
                "Sunrise does not know your servers and DMs yet".to_owned(),
            ));
        }
        let targets = self.read_targets(request.dms, request.muted_servers);
        let is_running = mark_read(targets, ReadMode::Mark, move |marked| {
            let event = UiEvent::Input(marked_json(marked));
            emit_owned_ui_event(Some(&request.plugin_id), request.handler_id, None, None, event);
        });
        if is_running {
            return Ok(());
        }
        Err(BridgeError::Unavailable(
            "this version of Discord cannot mark everything as read".to_owned(),
        ))
    }
}

impl SunriseHostBridge {
    pub(crate) fn read_targets(&self, dms: bool, muted_servers: bool) -> ReadTargets {
        let store = self.shadow_store();
        ReadTargets {
            servers: store.server_ids(muted_servers),
            dms: if dms { store.unread_dm_ids() } else { Vec::new() },
        }
    }
}

fn marked_json(marked: Option<Marked>) -> String {
    let marked = marked.map(|marked| {
        serde_json::json!({ "servers": marked.servers, "dms": marked.dms })
    });
    serde_json::json!(marked).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plugin_can_tell_nothing_unread_from_a_failure() {
        assert_eq!(marked_json(Some(Marked { servers: 3, dms: 0 })), r#"{"servers":3,"dms":0}"#);
        assert_eq!(marked_json(None), "null");
    }
}
