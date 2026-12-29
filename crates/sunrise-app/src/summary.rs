use sunrise_hooks::update::is_newer;
use sunrise_launcher::setup::{State, Status};

const MAX_LIST_CHARS: usize = 28;
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Install,
    Update,
    Repair,
    TryAgain,
    OpenDiscord,
    RestartDiscord,
    GetDiscord,
    KeepOldDiscord,
    UseNewDiscord,
    Uninstall,
}

impl Action {
    pub fn label(self) -> &'static str {
        match self {
            Self::Install => "Install",
            Self::Update => "Update",
            Self::Repair => "Repair",
            Self::TryAgain => "Try again",
            Self::OpenDiscord => "Open Discord",
            Self::RestartDiscord => "Restart Discord",
            Self::GetDiscord => "Get Discord",
            Self::KeepOldDiscord => "Keep old version",
            Self::UseNewDiscord => "Use new version",
            Self::Uninstall => "Uninstall",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dot {
    Online,
    Idle,
    Busy,
    Offline,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Summary {
    pub dot: Dot,
    pub text: &'static str,
    pub action: Option<Action>,
}

pub fn new_version(status: &Status, core_hash: Option<&str>) -> Option<String> {
    if status.new_version.is_some() {
        return status.new_version.clone();
    }
    let installed = status.installed.as_ref()?;
    let has_other_core = core_hash.is_some_and(|core_hash| installed.core_hash != core_hash);
    let can_update = has_other_core && !is_newer(&installed.version, APP_VERSION);
    can_update.then(|| APP_VERSION.to_owned())
}

pub fn list_features(names: &[&str]) -> String {
    let fits = |count: &usize| names[..*count].join(", ").len() <= MAX_LIST_CHARS;
    let shown = (1..=names.len()).take_while(fits).last().unwrap_or(1);
    let mut text = names[..shown].join(", ");
    if shown < names.len() {
        text += &format!(", {} more", names.len() - shown);
    }
    text
}

pub fn summarize(status: &Status, core_hash: Option<&str>) -> Summary {
    let (dot, text, action) = match status.state {
        State::NoDiscord => (
            Dot::Offline,
            "Discord isn't installed",
            Some(Action::GetDiscord),
        ),
        State::OldDiscord => (Dot::Offline, "Needs Discord Phoenix", None),
        State::NotInstalled => (Dot::Offline, "Not installed", Some(Action::Install)),
        State::FilesMissing => (Dot::Busy, "Files are missing", Some(Action::Repair)),
        _ if new_version(status, core_hash).is_some() => (Dot::Idle, "Update ready", Some(Action::Update)),
        State::Paused => (
            Dot::Idle,
            "Paused, Discord kept crashing",
            Some(Action::TryAgain),
        ),
        State::Installed if status.offer.is_some() => (
            Dot::Idle,
            "The new Discord turns features off",
            Some(Action::KeepOldDiscord),
        ),
        State::Installed if status.needs_restart => (
            Dot::Idle,
            "Starts after a restart",
            Some(Action::RestartDiscord),
        ),
        State::Installed if status.keeps_old_discord => (
            Dot::Idle,
            "Keeping the old Discord for now",
            Some(Action::UseNewDiscord),
        ),
        State::Installed if !status.running.is_empty() => {
            (Dot::Online, "Running in Discord", Some(Action::OpenDiscord))
        }
        State::Installed => (Dot::Online, "Installed", Some(Action::OpenDiscord)),
    };
    Summary { dot, text, action }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sunrise_launcher::discord::RunningDiscord;
    use sunrise_launcher::old_discord::Offer;
    use sunrise_launcher::setup::InstallRecord;

    fn status(state: State, installed: bool) -> Status {
        Status {
            state,
            discord_version: Some("2.0.101989".to_owned()),
            installed: installed.then(|| InstallRecord {
                version: "0.1.0".to_owned(),
                core_hash: "old".to_owned(),
            }),
            running: Vec::new(),
            needs_restart: false,
            new_version: None,
            keeps_old_discord: false,
            offer: None,
        }
    }

    #[test]
    fn a_long_list_of_features_stays_short() {
        assert_eq!(list_features(&["Themes"]), "Themes");
        assert_eq!(list_features(&["Themes", "Slash commands"]), "Themes, Slash commands");
        assert_eq!(
            list_features(&["Themes", "Slash commands", "Plugin buttons", "Quick replies"]),
            "Themes, Slash commands, 2 more"
        );
    }

    #[test]
    fn every_state_offers_the_right_button() {
        let pick = |status: &Status, hash| summarize(status, Some(hash)).action;
        assert_eq!(
            pick(&status(State::NoDiscord, false), "old"),
            Some(Action::GetDiscord)
        );
        assert_eq!(pick(&status(State::OldDiscord, true), "new"), None);
        assert_eq!(
            pick(&status(State::NotInstalled, false), "old"),
            Some(Action::Install)
        );
        assert_eq!(
            pick(&status(State::FilesMissing, true), "new"),
            Some(Action::Repair)
        );
        assert_eq!(
            pick(&status(State::Paused, true), "old"),
            Some(Action::TryAgain)
        );
        assert_eq!(
            pick(&status(State::Paused, true), "new"),
            Some(Action::Update)
        );
        assert_eq!(
            pick(&status(State::Installed, true), "new"),
            Some(Action::Update)
        );

        let mut newer = status(State::Installed, true);
        newer.installed.as_mut().unwrap().version = "999.0.0".to_owned();
        assert_eq!(pick(&newer, "new"), Some(Action::OpenDiscord));
        newer.new_version = Some("999.1.0".to_owned());
        assert_eq!(pick(&newer, "old"), Some(Action::Update));

        let mut old = status(State::Installed, true);
        old.offer = Some(Offer {
            old: "2.0.101989".to_owned(),
            new: "2.0.102170".to_owned(),
            lost: vec!["Themes"],
        });
        assert_eq!(pick(&old, "old"), Some(Action::KeepOldDiscord));
        assert_eq!(pick(&old, "new"), Some(Action::Update));
        old.offer = None;
        old.keeps_old_discord = true;
        assert_eq!(pick(&old, "old"), Some(Action::UseNewDiscord));

        let mut open = status(State::Installed, true);
        assert_eq!(summarize(&open, Some("old")).text, "Installed");
        open.running.push(RunningDiscord {
            pid: 1,
            has_sunrise: true,
            started_ms: 1,
        });
        assert_eq!(summarize(&open, Some("old")).text, "Running in Discord");
        open.needs_restart = true;
        assert_eq!(pick(&open, "old"), Some(Action::RestartDiscord));
    }
}
