use std::process::Command;
use std::time::{Duration, Instant};
use sunrise_hooks::update::get_update_source;
use sunrise_launcher::discord::{close_discord, find_running, open_without_sunrise};
use sunrise_launcher::error::LauncherError;
use sunrise_launcher::links::Places;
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
        Action::RestartDiscord => {
            close_discord(&places.discord_dir)?;
            open_discord(places)
        }
        Action::TryAgain => {
            clear_crashes(places)?;
            close_discord(&places.discord_dir)?;
            open_discord(places)
        }
        Action::Uninstall => {
            let running = find_running(&places.discord_dir);
            let had_sunrise = running.iter().any(|discord| discord.has_sunrise);
            if had_sunrise {
                close_discord(&places.discord_dir)?;
            }
            uninstall(places, delete_user_files)?;
            if had_sunrise {
                open_without_sunrise(&places.discord_exe(), &[])?;
            }
            Ok(())
        }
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
