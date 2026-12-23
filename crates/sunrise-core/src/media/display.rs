//! Turns what a player reports into what plugins show. Players report a new song in pieces and
//! take a moment to do what they are told, and none of that should make the display jump.

use std::time::{Duration, Instant};
use sunrise_abi::{MediaCommand, MediaState};

/// The time a player reports may be this far from the expected one without anyone hearing of it.
const TIME_TOLERANCE_MS: f64 = 1000.0;
/// Spotify fades out before it says that it is paused.
const COMMAND_TIME: Duration = Duration::from_millis(800);
/// The time of a new song comes up to a quarter of a second before its title.
const TITLE_DELAY: Duration = Duration::from_millis(300);
/// Between two songs there may be none for a moment.
const GAP_BETWEEN_SONGS: Duration = Duration::from_millis(1000);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Step {
    Same,
    Changed,
    /// Something is not complete yet. Look again after this time.
    Wait(Duration),
}

#[derive(Default)]
pub(super) struct Display {
    shown: Option<MediaState>,
    /// The player was told to do what is shown, and has this long to do so.
    commanded_until: Option<Instant>,
    /// Plugins have not heard yet what `expect` changed.
    is_untold: bool,
    waiting_since: Option<Instant>,
}

impl Display {
    pub(super) fn shown(&self) -> Option<&MediaState> {
        self.shown.as_ref()
    }

    /// Shows what a command does before the player has done it.
    pub(super) fn expect(&mut self, command: MediaCommand, now: Instant, now_ms: f64) {
        let Some(shown) = &mut self.shown else { return };
        let mut position = shown.position_at(now_ms);
        match command {
            MediaCommand::Play => shown.playing = true,
            MediaCommand::Pause => shown.playing = false,
            MediaCommand::Seek(ms) => position = ms,
            MediaCommand::Shuffle(on) => shown.shuffle = Some(on),
            MediaCommand::Repeat(mode) => shown.repeat = Some(mode),
            _ => return,
        }
        shown.position_ms = position;
        shown.at_ms = now_ms;
        self.commanded_until = Some(now + COMMAND_TIME);
        self.is_untold = true;
    }

    /// How long the player still has for the last command.
    pub(super) fn command_time_left(&self, now: Instant) -> Option<Duration> {
        self.commanded_until?.checked_duration_since(now)
    }

    /// `is_open` says whether the player is there, even if it reports nothing.
    pub(super) fn update(
        &mut self,
        reported: Option<MediaState>,
        is_open: bool,
        now: Instant,
        now_ms: f64,
    ) -> Step {
        let is_commanded = self.command_time_left(now).is_some_and(|left| !left.is_zero());
        let (is_changed, patience) = match (&self.shown, &reported) {
            (None, None) => (false, None),
            (None, Some(_)) => (true, None),
            (Some(_), None) => (true, is_open.then_some(GAP_BETWEEN_SONGS)),
            (Some(old), Some(new)) => {
                let is_same_song = is_same_song(old, new);
                if is_commanded && is_same_song && !has_obeyed(old, new, now_ms) {
                    let new = MediaState {
                        playing: old.playing,
                        position_ms: old.position_ms,
                        at_ms: old.at_ms,
                        shuffle: old.shuffle,
                        repeat: old.repeat,
                        ..new.clone()
                    };
                    return self.show(Some(new), now_ms);
                }
                let gone_back_ms = old.position_at(now_ms) - new.position_at(now_ms);
                let is_new_soon =
                    is_same_song && new.playing && !is_commanded && gone_back_ms > TIME_TOLERANCE_MS;
                (!looks_like(old, new, now_ms), is_new_soon.then_some(TITLE_DELAY))
            }
        };
        if let Some(patience) = patience.filter(|_| is_changed) {
            let since = *self.waiting_since.get_or_insert(now);
            let left = patience.saturating_sub(now.duration_since(since));
            if !left.is_zero() {
                return Step::Wait(left);
            }
        }
        self.show(reported, now_ms)
    }

    fn show(&mut self, state: Option<MediaState>, now_ms: f64) -> Step {
        let is_changed = match (&self.shown, &state) {
            (Some(old), Some(new)) => !looks_like(old, new, now_ms),
            (old, new) => old.is_some() != new.is_some(),
        };
        self.shown = state;
        self.waiting_since = None;
        if std::mem::take(&mut self.is_untold) || is_changed {
            Step::Changed
        } else {
            Step::Same
        }
    }
}

fn is_same_song(old: &MediaState, new: &MediaState) -> bool {
    (&old.title, &old.artist, &old.album) == (&new.title, &new.artist, &new.album)
}

fn is_same_time(old: &MediaState, new: &MediaState, now_ms: f64) -> bool {
    (old.position_at(now_ms) - new.position_at(now_ms)).abs() <= TIME_TOLERANCE_MS
}

fn has_obeyed(old: &MediaState, new: &MediaState, now_ms: f64) -> bool {
    old.playing == new.playing
        && old.shuffle == new.shuffle
        && old.repeat == new.repeat
        && is_same_time(old, new, now_ms)
}

fn looks_like(old: &MediaState, new: &MediaState, now_ms: f64) -> bool {
    let percent = |state: &MediaState| state.volume.map(|volume| (volume * 100.0).round() as i32);
    is_same_song(old, new)
        && has_obeyed(old, new, now_ms)
        && old.cover == new.cover
        && (old.duration_ms - new.duration_ms).abs() < 500.0
        && old.rate == new.rate
        && old.can == new.can
        && percent(old) == percent(new)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sunrise_abi::MediaAbilities;

    /// A display and a clock that only moves when it is told to.
    struct Scene {
        display: Display,
        start: Instant,
        ms: u64,
    }

    impl Scene {
        fn new() -> Self {
            Self {
                display: Display::default(),
                start: Instant::now(),
                ms: 0,
            }
        }

        fn now_ms(&self) -> f64 {
            self.ms as f64
        }

        fn report(&mut self, state: Option<MediaState>) -> Step {
            let now = self.start + Duration::from_millis(self.ms);
            self.display.update(state, true, now, self.now_ms())
        }

        fn command(&mut self, command: MediaCommand) {
            let now = self.start + Duration::from_millis(self.ms);
            self.display.expect(command, now, self.now_ms());
        }

        /// The song as the player reports it at this moment.
        fn song(&self, title: &str, position_ms: f64) -> MediaState {
            MediaState {
                title: title.to_owned(),
                artist: "Test Artist".to_owned(),
                album: String::new(),
                cover: None,
                playing: true,
                position_ms,
                at_ms: self.now_ms(),
                duration_ms: 200_000.0,
                rate: 1.0,
                can: MediaAbilities::default(),
                shuffle: Some(false),
                repeat: None,
                volume: Some(0.5),
            }
        }

        fn shown(&self) -> &MediaState {
            self.display.shown().unwrap()
        }
    }

    fn wait(ms: u64) -> Step {
        Step::Wait(Duration::from_millis(ms))
    }

    #[test]
    fn only_what_one_would_see_is_news() {
        let mut scene = Scene::new();
        assert_eq!(scene.report(None), Step::Same);
        assert_eq!(scene.report(Some(scene.song("One", 10_000.0))), Step::Changed);
        scene.ms = 4_500;
        assert_eq!(scene.report(Some(scene.song("One", 14_600.0))), Step::Same);
        assert_eq!(scene.shown().position_ms, 14_600.0, "it is still the better time");
        assert_eq!(scene.report(Some(scene.song("One", 90_000.0))), Step::Changed);
        let louder = MediaState {
            volume: Some(0.8),
            ..scene.song("One", 90_000.0)
        };
        assert_eq!(scene.report(Some(louder)), Step::Changed);
    }

    #[test]
    fn a_new_song_is_shown_in_one_piece() {
        let mut scene = Scene::new();
        scene.report(Some(scene.song("One", 199_000.0)));
        scene.ms = 1_000;
        assert_eq!(scene.report(Some(scene.song("One", 0.0))), wait(300));
        assert_eq!(scene.shown().position_ms, 199_000.0);
        scene.ms = 1_200;
        assert_eq!(scene.report(Some(scene.song("Two", 200.0))), Step::Changed);
        assert_eq!(scene.shown().title, "Two");

        scene.ms = 61_200;
        assert_eq!(scene.report(Some(scene.song("Two", 0.0))), wait(300));
        scene.ms = 61_500;
        assert_eq!(scene.report(Some(scene.song("Two", 300.0))), Step::Changed, "the same song again");
    }

    #[test]
    fn a_gap_between_songs_is_not_shown() {
        let mut scene = Scene::new();
        scene.report(Some(scene.song("One", 0.0)));
        assert_eq!(scene.report(None), wait(1000));
        scene.ms = 400;
        assert_eq!(scene.report(Some(scene.song("Two", 0.0))), Step::Changed);
        assert_eq!(scene.report(None), wait(1000));
        scene.ms = 1_400;
        assert_eq!(scene.report(None), Step::Changed);
        assert!(scene.display.shown().is_none());

        scene.report(Some(scene.song("Three", 0.0)));
        let now = scene.start + Duration::from_millis(scene.ms);
        assert_eq!(scene.display.update(None, false, now, 1_400.0), Step::Changed, "it was closed");
    }

    #[test]
    fn a_pause_shows_at_once_and_stays() {
        let mut scene = Scene::new();
        scene.report(Some(scene.song("One", 10_000.0)));
        scene.ms = 2_000;
        scene.command(MediaCommand::Pause);
        assert_eq!(scene.report(Some(scene.song("One", 12_000.0))), Step::Changed);
        assert!(!scene.shown().playing);
        scene.ms = 2_200;
        assert_eq!(scene.report(Some(scene.song("One", 12_200.0))), Step::Same, "it fades out");
        assert_eq!(scene.shown().position_at(9_000.0), 12_000.0);
        scene.ms = 2_300;
        let paused = MediaState {
            playing: false,
            ..scene.song("One", 12_130.0)
        };
        assert_eq!(scene.report(Some(paused)), Step::Same);

        scene.command(MediaCommand::Play);
        scene.ms = 3_200;
        let still_paused = MediaState {
            playing: false,
            ..scene.song("One", 12_130.0)
        };
        assert_eq!(scene.report(Some(still_paused)), Step::Changed, "it did not do it");
        assert!(!scene.shown().playing);
    }

    #[test]
    fn seeking_does_not_jump_back() {
        let mut scene = Scene::new();
        scene.report(Some(scene.song("One", 10_000.0)));
        scene.command(MediaCommand::Seek(150_000.0));
        assert_eq!(scene.report(Some(scene.song("One", 10_000.0))), Step::Changed);
        scene.ms = 60;
        assert_eq!(scene.report(Some(scene.song("One", 150_200.0))), Step::Same);
        scene.command(MediaCommand::Seek(5_000.0));
        assert_eq!(scene.report(Some(scene.song("One", 150_200.0))), Step::Changed);
        scene.ms = 120;
        assert_eq!(scene.report(Some(scene.song("One", 5_100.0))), Step::Same);
        assert_eq!(scene.shown().position_ms, 5_100.0);
    }

    #[test]
    fn a_skip_right_after_a_pause_counts() {
        let mut scene = Scene::new();
        scene.report(Some(scene.song("One", 10_000.0)));
        scene.command(MediaCommand::Pause);
        scene.ms = 100;
        assert_eq!(scene.report(Some(scene.song("Two", 0.0))), Step::Changed);
        assert!(scene.shown().playing);
    }
}
