//! The media sessions of Windows.

use std::sync::mpsc::{Sender, channel};
use std::time::Duration;
use sunrise_abi::{MediaAbilities, MediaCommand, MediaState, RepeatMode};
use windows::Foundation::{
    AsyncOperationCompletedHandler, EventRegistrationToken, IAsyncOperation, TypedEventHandler,
};
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as Session,
    GlobalSystemMediaTransportControlsSessionManager as Manager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
};
use windows::Media::MediaPlaybackAutoRepeatMode;
use windows::Storage::Streams::DataReader;
use windows::Win32::Foundation::{E_FAIL, ERROR_TIMEOUT};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::core::{Interface, Result, RuntimeType};

use super::Wake;

/// A player that hangs must not hang this thread with it.
const ANSWER_TIME: Duration = Duration::from_secs(3);
const MAX_COVER_BYTES: u64 = 16 * 1024 * 1024;
const TICKS_PER_MS: f64 = 10_000.0;
/// 1970 in the time of Windows, which counts from 1601.
const UNIX_EPOCH_TICKS: i64 = 116_444_736_000_000_000;

/// Windows needs this on every thread that talks to media sessions.
pub(super) struct Com(bool);

impl Com {
    pub(super) fn enter() -> Self {
        Self(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok())
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

fn answer<T: RuntimeType + 'static>(asked: IAsyncOperation<T>) -> Result<T> {
    let (done, is_done) = channel();
    asked.SetCompleted(&AsyncOperationCompletedHandler::new(move |_, _| {
        let _ = done.send(());
        Ok(())
    }))?;
    if is_done.recv_timeout(ANSWER_TIME).is_err() {
        let _ = asked.Cancel();
        return Err(ERROR_TIMEOUT.to_hresult().into());
    }
    asked.GetResults()
}

pub(super) struct Players {
    manager: Manager,
    changed: EventRegistrationToken,
    wake: Sender<Wake>,
}

impl Players {
    pub(super) fn connect(wake: Sender<Wake>) -> Result<Self> {
        let manager = answer(Manager::RequestAsync()?)?;
        let sender = wake.clone();
        let changed = manager.SessionsChanged(&TypedEventHandler::new(move |_, _| {
            let _ = sender.send(Wake::Players);
            Ok(())
        }))?;
        Ok(Self {
            manager,
            changed,
            wake,
        })
    }

    /// Prefers one that plays, in case there are several.
    pub(super) fn find(&self, is_wanted: impl Fn(&str) -> bool) -> Option<Player> {
        let sessions: Vec<Session> = self
            .manager
            .GetSessions()
            .ok()?
            .into_iter()
            .filter(|session| {
                let id = session.SourceAppUserModelId();
                id.is_ok_and(|id| is_wanted(&id.to_string_lossy()))
            })
            .collect();
        let playing = sessions.iter().find(|session| is_playing(session));
        let session = playing.or(sessions.first())?.clone();
        Player::follow(session, &self.wake)
            .inspect_err(|err| tracing::debug!(error = %err, "a player closed right away"))
            .ok()
    }
}

impl Drop for Players {
    fn drop(&mut self) {
        let _ = self.manager.RemoveSessionsChanged(self.changed);
    }
}

fn is_playing(session: &Session) -> bool {
    let status = session.GetPlaybackInfo().and_then(|info| info.PlaybackStatus());
    status == Ok(Status::Playing)
}

pub(super) struct Player {
    session: Session,
    time_changed: EventRegistrationToken,
    playback_changed: EventRegistrationToken,
    song_changed: EventRegistrationToken,
}

impl Player {
    fn follow(session: Session, wake: &Sender<Wake>) -> Result<Self> {
        let (on_time, on_playback, on_song) = (wake.clone(), wake.clone(), wake.clone());
        let time_changed =
            session.TimelinePropertiesChanged(&TypedEventHandler::new(move |_, _| {
                let _ = on_time.send(Wake::Look);
                Ok(())
            }))?;
        let playback_changed =
            session.PlaybackInfoChanged(&TypedEventHandler::new(move |_, _| {
                let _ = on_playback.send(Wake::Look);
                Ok(())
            }))?;
        let song_changed =
            session.MediaPropertiesChanged(&TypedEventHandler::new(move |_, _| {
                let _ = on_song.send(Wake::Song);
                Ok(())
            }))?;
        Ok(Self {
            session,
            time_changed,
            playback_changed,
            song_changed,
        })
    }

    /// None if nothing is loaded. An error means that the player is gone.
    pub(super) fn read(&self) -> Result<Option<MediaState>> {
        let playback = self.session.GetPlaybackInfo()?;
        let status = playback.PlaybackStatus()?;
        if status == Status::Closed {
            return Err(E_FAIL.into());
        }
        let song = answer(self.session.TryGetMediaPropertiesAsync()?)?;
        let title = song.Title()?.to_string_lossy();
        if title.trim().is_empty() {
            return Ok(None);
        }
        let time = self.session.GetTimelineProperties()?;
        let start = time.StartTime()?.Duration;
        let to_ms = |ticks: i64| (ticks as f64 / TICKS_PER_MS).max(0.0);
        let now_ms = sunrise_gpui::ui_kit::unix_ms();
        let updated = time.LastUpdatedTime()?.UniversalTime.saturating_sub(UNIX_EPOCH_TICKS);
        let controls = playback.Controls()?;
        let is_on = |ability: Result<bool>| ability.unwrap_or(false);
        let rate = playback.PlaybackRate().and_then(|rate| rate.Value());
        let shuffle = playback.IsShuffleActive().and_then(|on| on.Value());
        let repeat = playback.AutoRepeatMode().and_then(|mode| mode.Value());
        Ok(Some(MediaState {
            title,
            artist: song.Artist()?.to_string_lossy(),
            album: song.AlbumTitle()?.to_string_lossy(),
            cover: None,
            playing: status == Status::Playing,
            position_ms: to_ms(time.Position()?.Duration.saturating_sub(start)),
            // A player that never set the time says 1601.
            at_ms: if updated > 0 { to_ms(updated).min(now_ms) } else { now_ms },
            duration_ms: to_ms(time.EndTime()?.Duration.saturating_sub(start)),
            rate: rate.ok().filter(|rate| *rate > 0.0).unwrap_or(1.0),
            can: MediaAbilities {
                play: is_on(controls.IsPlayEnabled())
                    || is_on(controls.IsPauseEnabled())
                    || is_on(controls.IsPlayPauseToggleEnabled()),
                next: is_on(controls.IsNextEnabled()),
                previous: is_on(controls.IsPreviousEnabled()),
                seek: is_on(controls.IsPlaybackPositionEnabled()),
            },
            shuffle: is_on(controls.IsShuffleEnabled()).then(|| shuffle.unwrap_or(false)),
            repeat: is_on(controls.IsRepeatEnabled()).then(|| match repeat {
                Ok(MediaPlaybackAutoRepeatMode::Track) => RepeatMode::One,
                Ok(MediaPlaybackAutoRepeatMode::List) => RepeatMode::All,
                _ => RepeatMode::Off,
            }),
            volume: None,
        }))
    }

    pub(super) fn cover(&self) -> Option<Vec<u8>> {
        let song = answer(self.session.TryGetMediaPropertiesAsync().ok()?).ok()?;
        let stream = answer(song.Thumbnail().ok()?.OpenReadAsync().ok()?).ok()?;
        let size = stream.Size().ok()?;
        if !(1..=MAX_COVER_BYTES).contains(&size) {
            return None;
        }
        let reader = DataReader::CreateDataReader(&stream).ok()?;
        let loading: IAsyncOperation<u32> = reader.LoadAsync(size as u32).ok()?.cast().ok()?;
        let mut file = vec![0; answer(loading).ok()? as usize];
        reader.ReadBytes(&mut file).ok()?;
        Some(file)
    }

    /// Only for what `MediaState` says the player can do.
    pub(super) fn run(&self, command: MediaCommand) -> Result<()> {
        let session = &self.session;
        let asked = match command {
            MediaCommand::Play => session.TryPlayAsync(),
            MediaCommand::Pause => session.TryPauseAsync(),
            MediaCommand::Next => session.TrySkipNextAsync(),
            MediaCommand::Previous => session.TrySkipPreviousAsync(),
            MediaCommand::Seek(ms) => {
                let start = session.GetTimelineProperties()?.StartTime()?.Duration;
                session.TryChangePlaybackPositionAsync(start + (ms * TICKS_PER_MS) as i64)
            }
            MediaCommand::Shuffle(on) => session.TryChangeShuffleActiveAsync(on),
            MediaCommand::Repeat(mode) => session.TryChangeAutoRepeatModeAsync(match mode {
                RepeatMode::Off => MediaPlaybackAutoRepeatMode::None,
                RepeatMode::One => MediaPlaybackAutoRepeatMode::Track,
                RepeatMode::All => MediaPlaybackAutoRepeatMode::List,
            }),
            MediaCommand::Volume(_) | MediaCommand::Open => return Ok(()),
        }?;
        if answer(asked)? { Ok(()) } else { Err(E_FAIL.into()) }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        let _ = self.session.RemoveTimelinePropertiesChanged(self.time_changed);
        let _ = self.session.RemovePlaybackInfoChanged(self.playback_changed);
        let _ = self.session.RemoveMediaPropertiesChanged(self.song_changed);
    }
}
