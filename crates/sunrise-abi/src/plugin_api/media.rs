use serde::{Deserialize, Serialize};

use crate::bridge::BridgeError;

/// The players that plugins can ask for. A plugin never sees what other apps play, like the title
/// of a video in the browser.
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

/// What the player can do right now.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaAbilities {
    /// And pause.
    pub play: bool,
    pub next: bool,
    pub previous: bool,
    pub seek: bool,
}

/// What a player plays. Times are in milliseconds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MediaState {
    pub title: String,
    pub artist: String,
    pub album: String,
    /// Where Sunrise's UI finds the cover.
    pub cover: Option<String>,
    pub playing: bool,
    /// Where it was at `at_ms`, a time since 1970.
    pub position_ms: f64,
    pub at_ms: f64,
    /// 0 if the player does not say.
    pub duration_ms: f64,
    pub rate: f64,
    pub can: MediaAbilities,
    /// None if the player cannot shuffle.
    pub shuffle: Option<bool>,
    pub repeat: Option<RepeatMode>,
    /// The player's own volume in the Windows mixer, 0 to 1. None while it has none.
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
    /// Brings the player's window to the front, or starts it.
    Open,
}

/// The song that is playing on this PC, and its controls.
pub trait MediaControl: Send + Sync {
    /// Follows `app` until `unwatch_media` is called with the same `watch`, which no other plugin
    /// uses. The plugin's handler of that number runs when something has changed, and again if
    /// `media_heard` does not follow.
    fn watch_media(&self, _app: MediaApp, _plugin_id: &str, _watch: u32) -> Result<(), BridgeError> {
        Err(unavailable())
    }

    fn unwatch_media(&self, _watch: u32) {}

    fn media_heard(&self, _watch: u32) {}

    /// None if the player is closed, plays nothing or is not watched.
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
