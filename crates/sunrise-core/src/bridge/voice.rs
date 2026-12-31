use sunrise_abi::{
    BridgeError, HandlerId, ShadowStoreReader, VoiceBoosts, VoiceSource, VoiceVolume, VolumeLimit,
};
use sunrise_gpui::voice_volume::{
    RaiseLimitError, boosts, is_voice_volume_ready, raise_limit, restore_limit, set_voice_volume,
    volume,
};

use super::SunriseHostBridge;

fn problem(refused: &str) -> BridgeError {
    if is_voice_volume_ready() {
        BridgeError::InvalidArgument(refused.to_owned())
    } else {
        BridgeError::Unavailable("volumes cannot be changed in this version of Discord".to_owned())
    }
}

impl VoiceVolume for SunriseHostBridge {
    fn voice_volume(&self, source: VoiceSource) -> Result<Option<f32>, BridgeError> {
        if !is_voice_volume_ready() {
            return Err(problem(""));
        }
        Ok(volume(source, self.current_user_id()))
    }

    fn set_voice_volume(&self, source: VoiceSource, percent: f32) -> Result<(), BridgeError> {
        if set_voice_volume(source, percent, self.current_user_id()) {
            return Ok(());
        }
        Err(problem("the volume has to be between 0 and the highest one allowed"))
    }

    fn raise_volume_limit(
        &self,
        plugin_id: &str,
        handler_id: HandlerId,
        limit: VolumeLimit,
    ) -> Result<u32, BridgeError> {
        raise_limit(plugin_id, handler_id, limit, self.current_user_id()).map_err(|err| match err {
            RaiseLimitError::Unavailable => BridgeError::Unavailable(
                "volumes cannot be changed in this version of Discord".to_owned(),
            ),
            RaiseLimitError::InvalidRange => BridgeError::InvalidArgument(
                "the highest volume has to be between 200 and 400".to_owned(),
            ),
            RaiseLimitError::AlreadyOwned(existing) => BridgeError::PermissionDenied(format!(
                "voice volume limit is already owned by plugin '{existing}'"
            )),
        })
    }

    fn volume_boosts(&self) -> VoiceBoosts {
        boosts()
    }

    fn restore_volume_limit(&self, raised: u32) {
        restore_limit(raised, self.current_user_id());
    }
}
