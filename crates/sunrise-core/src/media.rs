mod display;
mod mixer;
mod session;
mod window;

use parking_lot::Mutex;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};
use sunrise_abi::{MediaApp, MediaCommand, MediaState, UiEvent};
use sunrise_gpui::interaction::emit_owned_ui_event;
use sunrise_gpui::pictures::add_picture;

use display::{Display, Step};
use session::{Com, Player, Players};

const LOOK_AGAIN: Duration = Duration::from_secs(5);
const COVER_CHECKS: [Duration; 2] = [Duration::from_millis(1000), Duration::from_millis(3000)];

const TELL_AGAIN: Duration = Duration::from_secs(1);
const MAX_TIMES_TOLD: u8 = 4;

struct AppNames {
    session_ids: &'static [&'static str],
    program: &'static str,
    link: &'static str,
}

const SPOTIFY: AppNames = AppNames {
    session_ids: &["spotify.exe", "spotifyab.spotifymusic_*"],
    program: "spotify.exe",
    link: "spotify:",
};

impl AppNames {
    fn of(app: MediaApp) -> &'static Self {
        match app {
            MediaApp::Spotify => &SPOTIFY,
        }
    }

    fn is_session(&self, id: &str) -> bool {
        let id = id.to_ascii_lowercase();
        self.session_ids.iter().any(|known| match known.strip_suffix('*') {
            Some(start) => id.starts_with(start),
            None => id == *known,
        })
    }
}

enum Wake {
    Look,
    Song,
    Players,
    Command(MediaApp, MediaCommand),
}

struct Watch {
    app: MediaApp,
    plugin_id: String,
    id: u32,
    news: News,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct News {
    times_left: u8,
    told_at: Option<Instant>,
}

impl News {
    fn fresh() -> Self {
        Self {
            times_left: MAX_TIMES_TOLD,
            told_at: None,
        }
    }

    fn is_due(&mut self, now: Instant) -> bool {
        let is_waiting = self.told_at.is_some_and(|at| now < at + TELL_AGAIN);
        if self.times_left == 0 || is_waiting {
            return false;
        }
        self.times_left -= 1;
        self.told_at = Some(now);
        true
    }
}

#[derive(Default)]
struct Hub {
    watches: Vec<Watch>,
    states: Vec<(MediaApp, MediaState)>,
    worker: Option<Sender<Wake>>,
    generation: u64,
}

static HUB: Mutex<Hub> = Mutex::new(Hub {
    watches: Vec::new(),
    states: Vec::new(),
    worker: None,
    generation: 0,
});

struct WorkerGuard {
    generation: u64,
}

impl Drop for WorkerGuard {
    fn drop(&mut self) {
        let mut hub = HUB.lock();
        if hub.generation == self.generation {
            hub.worker = None;
        }
    }
}

fn panic_message(payload: &(dyn std::any::Any + Send)) -> &str {
    if let Some(msg) = payload.downcast_ref::<&str>() {
        msg
    } else if let Some(msg) = payload.downcast_ref::<String>() {
        msg.as_str()
    } else {
        "non-string panic payload"
    }
}

fn run_worker(generation: u64, body: impl FnOnce() + std::panic::UnwindSafe) {
    let _guard = WorkerGuard { generation };
    if let Err(payload) = std::panic::catch_unwind(body) {
        tracing::error!(
            generation,
            panic = panic_message(payload.as_ref()),
            "sunrise-media worker panicked"
        );
    }
}

fn spawn_worker(hub: &mut Hub) -> std::io::Result<()> {
    let (wake, wakes) = channel();
    let generation = hub.generation + 1;
    let worker = Worker::new(generation, wake.clone());
    std::thread::Builder::new()
        .name("sunrise-media".to_owned())
        .spawn(move || {
            run_worker(
                generation,
                std::panic::AssertUnwindSafe(move || {
                    let _com = Com::enter();
                    worker.run(&wakes);
                }),
            );
        })?;
    hub.generation = generation;
    hub.worker = Some(wake);
    Ok(())
}

pub(crate) fn watch(app: MediaApp, plugin_id: &str, id: u32) -> std::io::Result<()> {
    let mut hub = HUB.lock();
    if hub.worker.is_none() {
        spawn_worker(&mut hub)?;
    }
    hub.watches.push(Watch {
        app,
        plugin_id: plugin_id.to_owned(),
        id,
        news: News::default(),
    });
    send(&mut hub, Wake::Players);
    Ok(())
}

pub(crate) fn unwatch(plugin_id: &str, id: u32) {
    unwatch_in(&mut HUB.lock(), plugin_id, id);
}

fn unwatch_in(hub: &mut Hub, plugin_id: &str, id: u32) {
    hub.watches
        .retain(|watch| !(watch.id == id && watch.plugin_id == plugin_id));
    if hub.watches.is_empty() {
        send(hub, Wake::Look);
        hub.worker = None;
        hub.states.clear();
        hub.generation += 1;
    }
}

pub(crate) fn heard(plugin_id: &str, id: u32) {
    let mut hub = HUB.lock();
    if let Some(watch) = hub
        .watches
        .iter_mut()
        .find(|watch| watch.id == id && watch.plugin_id == plugin_id)
    {
        watch.news = News::default();
    }
}

pub(crate) fn state(app: MediaApp) -> Option<MediaState> {
    let hub = HUB.lock();
    let (_, state) = hub.states.iter().find(|(known, _)| *known == app)?;
    Some(state.clone())
}

pub(crate) fn control(app: MediaApp, command: MediaCommand) {
    send(&mut HUB.lock(), Wake::Command(app, command));
}

fn send(hub: &mut Hub, wake: Wake) {
    send_with(hub, wake, spawn_worker);
}

fn send_with(hub: &mut Hub, wake: Wake, spawn: impl FnOnce(&mut Hub) -> std::io::Result<()>) {
    let wake = match &hub.worker {
        Some(worker) => match worker.send(wake) {
            Ok(()) => return,
            Err(std::sync::mpsc::SendError(wake)) => {
                tracing::warn!(
                    generation = hub.generation,
                    "sunrise-media worker channel closed; resetting worker"
                );
                hub.worker = None;
                hub.generation += 1;
                wake
            }
        },
        None => {
            if hub.watches.is_empty() {
                return;
            }
            wake
        }
    };
    if !hub.watches.is_empty() {
        match spawn(hub) {
            Ok(()) => {
                if let Some(worker) = &hub.worker {
                    let _ = worker.send(wake);
                }
            }
            Err(err) => {
                tracing::error!(error = %err, "failed to respawn sunrise-media worker");
            }
        }
    }
}

fn publish(generation: u64, app: MediaApp, state: Option<&MediaState>, is_news: bool) -> bool {
    let now = Instant::now();
    let (listeners, is_unheard) = {
        let mut hub = HUB.lock();
        if hub.generation != generation {
            return false;
        }
        hub.states.retain(|(known, _)| *known != app);
        hub.states.extend(state.map(|state| (app, state.clone())));
        let mut listeners = Vec::new();
        for watch in hub.watches.iter_mut().filter(|watch| watch.app == app) {
            if is_news {
                watch.news = News::fresh();
            }
            if watch.news.is_due(now) {
                listeners.push((watch.plugin_id.clone(), watch.id));
            }
        }
        let is_unheard = hub.watches.iter().any(|watch| watch.news.times_left > 0);
        (listeners, is_unheard)
    };
    for (plugin_id, watch) in listeners {
        let news = UiEvent::Input(String::new());
        emit_owned_ui_event(Some(&plugin_id), watch, None, None, news);
    }
    is_unheard
}

struct Followed {
    app: MediaApp,
    player: Option<Player>,
    display: Display,
    cover_of: Option<[String; 3]>,
    cover: Option<String>,
    cover_checks: Vec<Instant>,
}

impl Followed {
    fn new(app: MediaApp) -> Self {
        Self {
            app,
            player: None,
            display: Display::default(),
            cover_of: None,
            cover: None,
            cover_checks: Vec::new(),
        }
    }

    fn look(&mut self, generation: u64, song_changed: bool) -> Option<Duration> {
        let now = Instant::now();
        let reading = self.player.as_ref().and_then(|player| player.read().ok());
        if reading.is_none() {
            self.player = None;
        }
        let state = reading.flatten().map(|mut state| {
            state.cover = self.cover(&state, now, song_changed);
            state.volume = mixer::volume(AppNames::of(self.app).program);
            state
        });
        let step = self.display.update(state, now, sunrise_gpui::ui_kit::unix_ms());
        let is_news = step == Step::Changed;
        let is_unheard = publish(generation, self.app, self.display.shown(), is_news);
        let wait = match step {
            Step::Wait(wait) => Some(wait),
            Step::Same | Step::Changed => None,
        };
        let until_cover = self.cover_checks.iter().min();
        [
            wait,
            is_unheard.then_some(TELL_AGAIN),
            until_cover.map(|at| at.saturating_duration_since(now)),
            self.display.command_time_left(now).filter(|left| !left.is_zero()),
        ]
        .into_iter()
        .flatten()
        .min()
    }

    fn cover(&mut self, state: &MediaState, now: Instant, song_changed: bool) -> Option<String> {
        let song = [&state.title, &state.artist, &state.album].map(String::clone);
        let is_new = self.cover_of.as_ref() != Some(&song);
        if is_new {
            self.cover_of = Some(song);
            self.cover_checks = COVER_CHECKS.map(|wait| now + wait).to_vec();
        }
        let due = self.cover_checks.len();
        self.cover_checks.retain(|at| *at > now);
        if is_new || song_changed || self.cover_checks.len() != due {
            let file = self.player.as_ref().and_then(Player::cover);
            self.cover = file.and_then(|file| add_picture(&file));
        }
        self.cover.clone()
    }

    fn run(&mut self, command: MediaCommand) {
        let names = AppNames::of(self.app);
        match command {
            MediaCommand::Open => window::open(names.program, names.link),
            MediaCommand::Volume(volume) => mixer::set_volume(names.program, volume),
            _ => {
                let (Some(player), Some(shown)) = (&self.player, self.display.shown()) else {
                    return;
                };
                if !can_run(shown, command) {
                    return;
                }
                if let Err(err) = player.run(command) {
                    tracing::debug!(error = %err, ?command, "the player did not take a command");
                    return;
                }
            }
        }
        self.display.expect(command, Instant::now(), sunrise_gpui::ui_kit::unix_ms());
    }
}

fn can_run(shown: &MediaState, command: MediaCommand) -> bool {
    match command {
        MediaCommand::Play | MediaCommand::Pause => shown.can.play,
        MediaCommand::Next => shown.can.next,
        MediaCommand::Previous => shown.can.previous,
        MediaCommand::Seek(_) => shown.can.seek,
        MediaCommand::Shuffle(_) => shown.shuffle.is_some(),
        MediaCommand::Repeat(_) => shown.repeat.is_some(),
        MediaCommand::Volume(_) | MediaCommand::Open => true,
    }
}

fn is_outdated(command: &(MediaApp, MediaCommand), newer: &[(MediaApp, MediaCommand)]) -> bool {
    newer.iter().any(|(app, next)| {
        *app == command.0
            && matches!(
                (command.1, next),
                (MediaCommand::Volume(_), MediaCommand::Volume(_))
                    | (MediaCommand::Seek(_), MediaCommand::Seek(_))
            )
    })
}

struct Worker {
    generation: u64,
    wake: Sender<Wake>,
    followed: Vec<Followed>,
}

impl Worker {
    fn new(generation: u64, wake: Sender<Wake>) -> Self {
        Self {
            generation,
            wake,
            followed: Vec::new(),
        }
    }

    fn run(mut self, wakes: &Receiver<Wake>) {
        let mut players = None;
        let mut wait = Duration::ZERO;
        loop {
            let first = match wakes.recv_timeout(wait) {
                Ok(wake) => Some(wake),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return,
            };
            if HUB.lock().generation != self.generation {
                return;
            }
            let (mut commands, mut song_changed, mut players_changed) = (Vec::new(), false, false);
            for wake in first.into_iter().chain(wakes.try_iter()) {
                match wake {
                    Wake::Look => {}
                    Wake::Song => song_changed = true,
                    Wake::Players => players_changed = true,
                    Wake::Command(app, command) => commands.push((app, command)),
                }
            }
            if players.is_none() {
                players = Players::connect(self.wake.clone())
                    .inspect_err(|err| tracing::debug!(error = %err, "no access to media sessions"))
                    .ok();
            }
            self.follow_watched_apps();
            for (at, command) in commands.iter().enumerate() {
                if is_outdated(command, &commands[at + 1..]) {
                    continue;
                }
                if let Some(followed) = self.followed.iter_mut().find(|f| f.app == command.0) {
                    followed.run(command.1);
                }
            }
            wait = LOOK_AGAIN;
            for followed in &mut self.followed {
                if followed.player.is_none() || players_changed {
                    let names = AppNames::of(followed.app);
                    followed.player = players
                        .as_ref()
                        .and_then(|players| players.find(|id| names.is_session(id)));
                }
                wait = followed
                    .look(self.generation, song_changed)
                    .map_or(wait, |next| next.min(wait));
            }
        }
    }

    fn follow_watched_apps(&mut self) {
        let watched: Vec<MediaApp> = HUB.lock().watches.iter().map(|watch| watch.app).collect();
        self.followed.retain(|followed| watched.contains(&followed.app));
        for app in watched {
            if !self.followed.iter().any(|followed| followed.app == app) {
                self.followed.push(Followed::new(app));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_spotify_counts_as_spotify() {
        for id in [
            "Spotify.exe",
            "SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify",
        ] {
            assert!(SPOTIFY.is_session(id), "{id}");
        }
        for id in ["Chrome", "msedge.exe", "NotSpotify.exe", "spotify.exe.other", ""] {
            assert!(!SPOTIFY.is_session(id), "{id}");
        }
    }

    #[test]
    fn news_come_again_until_they_are_heard() {
        let start = Instant::now();
        let after = |ms| start + Duration::from_millis(ms);
        let mut news = News::default();
        assert!(!news.is_due(start), "nothing happened yet");
        news = News::fresh();
        assert!(news.is_due(start));
        assert!(!news.is_due(after(999)));
        assert!(news.is_due(after(1_000)));
        assert!(news.is_due(after(2_000)));
        assert!(news.is_due(after(3_000)));
        assert!(!news.is_due(after(9_000)), "it does not go on forever");
    }

    #[test]
    fn dragging_a_slider_sends_only_its_last_value() {
        let spotify = |command| (MediaApp::Spotify, command);
        let commands = [
            spotify(MediaCommand::Volume(0.1)),
            spotify(MediaCommand::Next),
            spotify(MediaCommand::Volume(0.2)),
            spotify(MediaCommand::Next),
        ];
        let sent: Vec<_> = (0..commands.len())
            .filter(|&at| !is_outdated(&commands[at], &commands[at + 1..]))
            .collect();
        assert_eq!(sent, [1, 2, 3]);
    }

    #[test]
    fn heard_only_clears_news_for_the_owning_plugin() {
        let watch_id = 0x7FFF_0001;
        {
            let mut hub = HUB.lock();
            hub.watches.push(Watch {
                app: MediaApp::Spotify,
                plugin_id: "owner-plugin".to_owned(),
                id: watch_id,
                news: News::fresh(),
            });
        }
        heard("other-plugin", watch_id);
        {
            let hub = HUB.lock();
            let watch = hub.watches.iter().find(|w| w.id == watch_id).unwrap();
            assert_eq!(watch.news.times_left, MAX_TIMES_TOLD);
        }
        heard("owner-plugin", watch_id);
        {
            let mut hub = HUB.lock();
            let watch = hub.watches.iter().find(|w| w.id == watch_id).unwrap();
            assert_eq!(watch.news, News::default());
            hub.watches.retain(|w| w.id != watch_id);
        }
    }

    static TEST_HUB_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn unwatch_only_removes_watch_for_the_owning_plugin() {
        let watch_id = 0x7FFF_0002;
        let (dead_tx, dead_rx) = channel();
        drop(dead_rx);
        let mut hub = Hub {
            watches: vec![Watch {
                app: MediaApp::Spotify,
                plugin_id: "owner-plugin".to_owned(),
                id: watch_id,
                news: News::fresh(),
            }],
            states: Vec::new(),
            worker: Some(dead_tx),
            generation: 5,
        };

        unwatch_in(&mut hub, "other-plugin", watch_id);
        assert_eq!(hub.watches.len(), 1);
        assert!(hub.worker.is_some());
        assert_eq!(hub.generation, 5);

        unwatch_in(&mut hub, "owner-plugin", watch_id);
        assert!(hub.watches.is_empty());
        assert!(hub.worker.is_none());
        assert!(hub.generation > 5);
    }

    #[test]
    fn worker_guard_clears_matching_generation_and_preserves_newer_generation() {
        let _serial = TEST_HUB_LOCK.lock();

        let (tx1, _rx1) = channel();
        let gen1 = {
            let mut hub = HUB.lock();
            hub.generation += 1;
            let generation = hub.generation;
            hub.worker = Some(tx1);
            generation
        };

        run_worker(gen1, || panic!("simulated media worker panic"));
        assert!(HUB.lock().worker.is_none());

        let (tx2, _rx2) = channel();
        let (stale_gen, newer_gen) = {
            let mut hub = HUB.lock();
            hub.generation += 1;
            let stale = hub.generation;
            hub.generation += 1;
            let newer = hub.generation;
            hub.worker = Some(tx2);
            (stale, newer)
        };

        run_worker(stale_gen, || {});
        {
            let mut hub = HUB.lock();
            assert_eq!(hub.generation, newer_gen);
            assert!(hub.worker.is_some());
            hub.worker = None;
            hub.generation += 1;
        }
    }

    #[test]
    fn send_recovers_dead_channel_only_when_watches_remain() {
        let (dead_tx, dead_rx) = channel();
        drop(dead_rx);
        let mut hub = Hub {
            watches: vec![Watch {
                app: MediaApp::Spotify,
                plugin_id: "owner-plugin".to_owned(),
                id: 0x7FFF_0003,
                news: News::default(),
            }],
            states: Vec::new(),
            worker: Some(dead_tx),
            generation: 10,
        };

        let mut spawned = 0;
        let mut new_rx = None;
        send_with(&mut hub, Wake::Players, |hub| {
            spawned += 1;
            let (tx, rx) = channel();
            hub.generation += 1;
            hub.worker = Some(tx);
            new_rx = Some(rx);
            Ok(())
        });

        assert_eq!(spawned, 1);
        assert!(hub.worker.is_some());
        assert!(hub.generation > 10);
        assert!(matches!(new_rx.unwrap().try_recv(), Ok(Wake::Players)));

        let (dead_tx2, dead_rx2) = channel();
        drop(dead_rx2);
        let mut empty_hub = Hub {
            watches: Vec::new(),
            states: Vec::new(),
            worker: Some(dead_tx2),
            generation: 20,
        };
        let mut empty_spawned = 0;
        send_with(&mut empty_hub, Wake::Look, |_hub| {
            empty_spawned += 1;
            Ok(())
        });

        assert_eq!(empty_spawned, 0);
        assert!(empty_hub.worker.is_none());
        assert_eq!(empty_hub.generation, 21);
    }
}
