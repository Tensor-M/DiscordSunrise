use serde::{Deserialize, Serialize};

use crate::bridge::BridgeError;

/// Maximum number of active media watchers a single plugin may register concurrently.
pub const MAX_MEDIA_WATCHERS_PER_PLUGIN: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MediaApp {
    Spotify,
}

impl MediaApp {
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "spotify" => Some(Self::Spotify),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RepeatMode {
    Off,
    One,
    All,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaAbilities {
    pub play: bool,
    pub next: bool,
    pub previous: bool,
    pub seek: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MediaState {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub cover: Option<String>,
    pub playing: bool,
    pub position_ms: f64,
    pub at_ms: f64,
    pub duration_ms: f64,
    pub rate: f64,
    pub can: MediaAbilities,
    pub shuffle: Option<bool>,
    pub repeat: Option<RepeatMode>,
    pub volume: Option<f32>,
}

impl MediaState {
    pub fn position_at(&self, now_ms: f64) -> f64 {
        if !self.playing {
            return self.position_ms;
        }
        let position = self.position_ms + (now_ms - self.at_ms).max(0.0) * self.rate;
        if self.duration_ms > 0.0 {
            position.min(self.duration_ms)
        } else {
            position
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MediaCommand {
    Play,
    Pause,
    Next,
    Previous,
    Seek(f64),
    Shuffle(bool),
    Repeat(RepeatMode),
    Volume(f32),
    Open,
}

pub trait MediaControl: Send + Sync {
    fn watch_media(&self, _app: MediaApp, _plugin_id: &str, _watch: u32) -> Result<(), BridgeError> {
        Err(unavailable())
    }

    fn unwatch_media(&self, _watch: u32) {}

    fn media_heard(&self, _plugin_id: &str, _watch: u32) {}

    fn media_state(&self, _app: MediaApp) -> Option<MediaState> {
        None
    }

    fn control_media(&self, _app: MediaApp, _command: MediaCommand) -> Result<(), BridgeError> {
        Err(unavailable())
    }
}

fn unavailable() -> BridgeError {
    BridgeError::Unavailable("Sunrise cannot reach the players on this PC".to_owned())
}
