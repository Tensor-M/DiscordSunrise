use std::process::Command;
use std::time::{Duration, Instant};
use sunrise_hooks::update::get_update_source;
use sunrise_launcher::discord::{close_discord, find_running, open_without_sunrise};
use sunrise_launcher::error::LauncherError;
use sunrise_launcher::links::Places;
use sunrise_launcher::old_discord::{keep_old_discord, use_new_discord};
use sunrise_launcher::setup::{clear_crashes, install, uninstall};
use sunrise_launcher::updates::{find_update, install_update};

use crate::payload::read_core;
use crate::summary::{APP_VERSION, Action};

const OPEN_WAIT: Duration = Duration::from_secs(15);

pub fn do_action(
    action: Action,
    places: &Places,
    delete_user_files: bool,
) -> Result<(), LauncherError> {
    match action {
        Action::Update if find_update(places).is_some() => {
            let source = get_update_source();
            if !source.is_some_and(|source| install_update(places, &source.key)) {
                return Err(std::io::Error::other("the download is broken").into());
            }
            Command::new(places.app_exe()).spawn()?;
            std::process::exit(0)
        }
        Action::Install | Action::Update | Action::Repair => install_this_app(places),
        Action::OpenDiscord => open_discord(places),
        Action::RestartDiscord => restart_discord_with(
            || close_discord(&places.discord_dir),
            || open_discord(places),
        ),
        Action::TryAgain => try_again_with(
            || close_discord(&places.discord_dir),
            || clear_crashes(places),
            || open_discord(places),
        ),
        Action::KeepOldDiscord => {
            keep_old_discord(places)?;
            if find_running(&places.discord_dir).is_empty() { open_discord(places) } else { Ok(()) }
        }
        Action::UseNewDiscord => restart_discord_with(
            || use_new_discord(places).and_then(|()| close_discord(&places.discord_dir)),
            || open_discord(places),
        ),
        Action::Uninstall => uninstall_with(
            || find_running(&places.discord_dir),
            || close_discord(&places.discord_dir),
            || uninstall(places, delete_user_files),
            || open_without_sunrise(&places.discord_exe(), &[]).map(|_| ()),
        ),
        Action::GetDiscord => Ok(()),
    }
}

pub fn install_this_app(places: &Places) -> Result<(), LauncherError> {
    let app = std::env::current_exe()?;
    install(places, &app, &read_core()?, APP_VERSION)
}

fn open_discord(places: &Places) -> Result<(), LauncherError> {
    Command::new(places.app_exe()).arg("launch").spawn()?;
    let start = Instant::now();
    while find_running(&places.discord_dir).is_empty() && start.elapsed() < OPEN_WAIT {
        std::thread::sleep(Duration::from_millis(200));
    }
    Ok(())
}

fn restart_discord_with<C, O>(close: C, open: O) -> Result<(), LauncherError>
where
    C: FnOnce() -> Result<(), LauncherError>,
    O: FnOnce() -> Result<(), LauncherError>,
{
    close()?;
    open()
}

fn try_again_with<C, R, O>(close: C, clear: R, open: O) -> Result<(), LauncherError>
where
    C: FnOnce() -> Result<(), LauncherError>,
    R: FnOnce() -> Result<(), LauncherError>,
    O: FnOnce() -> Result<(), LauncherError>,
{
    close()?;
    clear()?;
    open()
}

fn uninstall_with<F, C, U, O>(
    find: F,
    close: C,
    remove: U,
    reopen: O,
) -> Result<(), LauncherError>
where
    F: FnOnce() -> Vec<sunrise_launcher::discord::RunningDiscord>,
    C: FnOnce() -> Result<(), LauncherError>,
    U: FnOnce() -> Result<(), LauncherError>,
    O: FnOnce() -> Result<(), LauncherError>,
{
    let running = find();
    let had_sunrise = running.iter().any(|discord| discord.has_sunrise);
    if had_sunrise {
        close()?;
    }
    remove()?;
    if had_sunrise {
        reopen()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sunrise_launcher::discord::RunningDiscord;

    #[test]
    fn restart_aborts_relaunch_when_close_discord_fails() {
        let mut opened = false;
        let err = restart_discord_with(
            || Err(LauncherError::CloseDiscord("pid 42: access denied".to_owned())),
            || {
                opened = true;
                Ok(())
            },
        )
        .unwrap_err();

        assert!(matches!(err, LauncherError::CloseDiscord(_)));
        assert!(!opened);
    }

    #[test]
    fn try_again_aborts_clear_and_relaunch_when_close_discord_fails() {
        let mut cleared = false;
        let mut opened = false;
        let err = try_again_with(
            || Err(LauncherError::CloseDiscord("pid 42: timed out".to_owned())),
            || {
                cleared = true;
                Ok(())
            },
            || {
                opened = true;
                Ok(())
            },
        )
        .unwrap_err();

        assert!(matches!(err, LauncherError::CloseDiscord(_)));
        assert!(!cleared);
        assert!(!opened);
    }

    #[test]
    fn uninstall_aborts_file_deletion_and_reopen_when_close_discord_fails() {
        let mut removed = false;
        let mut reopened = false;
        let err = uninstall_with(
            || {
                vec![RunningDiscord {
                    pid: 42,
                    has_sunrise: true,
                    started_ms: 1_000,
                }]
            },
            || Err(LauncherError::CloseDiscord("pid 42: access denied".to_owned())),
            || {
                removed = true;
                Ok(())
            },
            || {
                reopened = true;
                Ok(())
            },
        )
        .unwrap_err();

        assert!(matches!(err, LauncherError::CloseDiscord(_)));
        assert!(!removed);
        assert!(!reopened);
    }
}
