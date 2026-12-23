use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use crate::bridge::BridgeError;
use crate::store::Snowflake;
use crate::ui::HandlerId;

/// Where Discord's own volume sliders end, in percent.
pub const DISCORD_MAX_VOLUME: f32 = 200.0;
/// How far Sunrise lets them go. Discord's mixer has no room for much more.
pub const HIGHEST_MAX_VOLUME: f32 = 400.0;

/// Something in a call that has a volume of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum VoiceSource {
    Person(Snowflake),
    /// The stream of this person.
    Stream(Snowflake),
}

/// Everybody who is louder than Discord allows, in percent.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VoiceBoosts {
    pub people: BTreeMap<Snowflake, f32>,
    pub streams: BTreeMap<Snowflake, f32>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct VolumeLimit {
    pub max: f32,
    /// What `volume_boosts` returned the last time.
    #[serde(default)]
    pub saved: VoiceBoosts,
}

fn unavailable<T>() -> Result<T, BridgeError> {
    Err(BridgeError::Unavailable(
        "volumes cannot be changed in this version of Discord".to_owned(),
    ))
}

/// How loud people and streams are.
pub trait VoiceVolume: Send + Sync {
    /// In percent, as Discord's sliders show it. None if Discord is busy or nobody is signed in.
    fn voice_volume(&self, _source: VoiceSource) -> Result<Option<f32>, BridgeError> {
        unavailable()
    }

    fn set_voice_volume(&self, _source: VoiceSource, _percent: f32) -> Result<(), BridgeError> {
        unavailable()
    }

    /// Lets the sliders go up to `limit.max`. The handler gets an empty `UiEvent::Input` when the
    /// boosts have changed. Returns what `restore_volume_limit` needs.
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

    /// Does nothing if somebody else has raised the limit since.
    fn restore_volume_limit(&self, _raised: u32) {}
}
