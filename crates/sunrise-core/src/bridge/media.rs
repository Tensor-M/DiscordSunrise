use sunrise_abi::{BridgeError, MediaApp, MediaCommand, MediaControl, MediaState};

use super::SunriseHostBridge;
use crate::media;

impl MediaControl for SunriseHostBridge {
    fn watch_media(&self, app: MediaApp, plugin_id: &str, watch: u32) -> Result<(), BridgeError> {
        media::watch(app, plugin_id, watch).map_err(|err| BridgeError::Io(err.to_string()))
    }

    fn unwatch_media(&self, plugin_id: &str, watch: u32) {
        media::unwatch(plugin_id, watch);
    }

    fn media_heard(&self, plugin_id: &str, watch: u32) {
        media::heard(plugin_id, watch);
    }

    fn media_state(&self, app: MediaApp) -> Option<MediaState> {
        media::state(app)
    }

    fn control_media(&self, app: MediaApp, command: MediaCommand) -> Result<(), BridgeError> {
        media::control(app, command);
        Ok(())
    }
}
