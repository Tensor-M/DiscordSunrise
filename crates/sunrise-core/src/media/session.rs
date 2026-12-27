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
use windows::Win32::Foundation::{E_FAIL, E_INVALIDARG, ERROR_TIMEOUT};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::core::{Interface, Result, RuntimeType};

use super::Wake;

const ANSWER_TIME: Duration = Duration::from_secs(3);
const MAX_COVER_BYTES: u64 = 16 * 1024 * 1024;
const TICKS_PER_MS: f64 = 10_000.0;
const UNIX_EPOCH_TICKS: i64 = 116_444_736_000_000_000;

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
    time_changed: Option<EventRegistrationToken>,
    playback_changed: Option<EventRegistrationToken>,
    song_changed: Option<EventRegistrationToken>,
}

impl Player {
    fn follow(session: Session, wake: &Sender<Wake>) -> Result<Self> {
        let mut player = Self {
            session,
            time_changed: None,
            playback_changed: None,
            song_changed: None,
        };
        let (on_time, on_playback, on_song) = (wake.clone(), wake.clone(), wake.clone());
        player.time_changed = Some(player.session.TimelinePropertiesChanged(
            &TypedEventHandler::new(move |_, _| {
                let _ = on_time.send(Wake::Look);
                Ok(())
            }),
        )?);
        player.playback_changed = Some(player.session.PlaybackInfoChanged(
            &TypedEventHandler::new(move |_, _| {
                let _ = on_playback.send(Wake::Look);
                Ok(())
            }),
        )?);
        player.song_changed = Some(player.session.MediaPropertiesChanged(
            &TypedEventHandler::new(move |_, _| {
                let _ = on_song.send(Wake::Song);
                Ok(())
            }),
        )?);
        Ok(player)
    }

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

    pub(super) fn run(&self, command: MediaCommand) -> Result<()> {
        let session = &self.session;
        let asked = match command {
            MediaCommand::Play => session.TryPlayAsync(),
            MediaCommand::Pause => session.TryPauseAsync(),
            MediaCommand::Next => session.TrySkipNextAsync(),
            MediaCommand::Previous => session.TrySkipPreviousAsync(),
            MediaCommand::Seek(ms) => {
                let start = session.GetTimelineProperties()?.StartTime()?.Duration;
                let Some(target) = seek_position_ticks(start, ms) else {
                    return Err(E_INVALIDARG.into());
                };
                session.TryChangePlaybackPositionAsync(target)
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
        if let Some(token) = self.time_changed.take() {
            let _ = self.session.RemoveTimelinePropertiesChanged(token);
        }
        if let Some(token) = self.playback_changed.take() {
            let _ = self.session.RemovePlaybackInfoChanged(token);
        }
        if let Some(token) = self.song_changed.take() {
            let _ = self.session.RemoveMediaPropertiesChanged(token);
        }
    }
}

fn seek_position_ticks(start: i64, ms: f64) -> Option<i64> {
    if !ms.is_finite() {
        return None;
    }
    let offset = ms.max(0.0) * TICKS_PER_MS;
    if !offset.is_finite() || offset >= i64::MAX as f64 {
        return None;
    }
    start.checked_add(offset as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seek_position_ticks_handles_valid_and_negative_values() {
        assert_eq!(seek_position_ticks(1_000, 0.0), Some(1_000));
        assert_eq!(seek_position_ticks(1_000, -0.0), Some(1_000));
        assert_eq!(seek_position_ticks(1_000, -250.0), Some(1_000));
        assert_eq!(seek_position_ticks(1_000, 500.0), Some(5_001_000));
        assert_eq!(seek_position_ticks(i64::MIN, 1.0), Some(i64::MIN + 10_000));
    }

    #[test]
    fn seek_position_ticks_rejects_non_finite_values() {
        assert_eq!(seek_position_ticks(0, f64::NAN), None);
        assert_eq!(seek_position_ticks(0, f64::INFINITY), None);
        assert_eq!(seek_position_ticks(0, f64::NEG_INFINITY), None);
    }

    #[test]
    fn seek_position_ticks_rejects_i64_overflow_boundaries() {
        assert_eq!(seek_position_ticks(0, f64::MAX), None);
        assert_eq!(seek_position_ticks(0, (i64::MAX as f64) / TICKS_PER_MS), None);
        assert_eq!(seek_position_ticks(i64::MAX, 0.0), Some(i64::MAX));
        assert_eq!(seek_position_ticks(i64::MAX, -10.0), Some(i64::MAX));
        assert_eq!(seek_position_ticks(i64::MAX, 1.0), None);
        assert_eq!(seek_position_ticks(i64::MAX - 9_999, 1.0), None);
        assert_eq!(seek_position_ticks(i64::MAX - 10_000, 1.0), Some(i64::MAX));
    }
}
