use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use crate::bridge::BridgeError;
use crate::store::Snowflake;
use crate::ui::HandlerId;

pub const DISCORD_MAX_VOLUME: f32 = 200.0;
pub const HIGHEST_MAX_VOLUME: f32 = 400.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum VoiceSource {
    Person(Snowflake),
    Stream(Snowflake),
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VoiceBoosts {
    pub people: BTreeMap<Snowflake, f32>,
    pub streams: BTreeMap<Snowflake, f32>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct VolumeLimit {
    pub max: f32,
    #[serde(default)]
    pub saved: VoiceBoosts,
}

fn unavailable<T>() -> Result<T, BridgeError> {
    Err(BridgeError::Unavailable(
        "volumes cannot be changed in this version of Discord".to_owned(),
    ))
}

pub trait VoiceVolume: Send + Sync {
    fn voice_volume(&self, _source: VoiceSource) -> Result<Option<f32>, BridgeError> {
        unavailable()
    }

    fn set_voice_volume(&self, _source: VoiceSource, _percent: f32) -> Result<(), BridgeError> {
        unavailable()
    }

    fn raise_volume_limit(
        &self,
        _plugin_id: &str,
        _handler_id: HandlerId,
        _limit: VolumeLimit,
    ) -> Result<u32, BridgeError> {
        unavailable()
    }

    fn volume_boosts(&self) -> VoiceBoosts {
        VoiceBoosts::default()
    }

    fn restore_volume_limit(&self, _raised: u32) {}
}
