use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use sunrise_hooks::update::get_update_source;

use crate::discord::{find_running, open_without_sunrise, phoenix_args, uses_phoenix};
use crate::error::LauncherError;
use crate::injector::SpawnRequest;
use crate::links::{Places, point_to_sunrise};
use crate::old_discord::pick_to_open;
use crate::phoenix_locator::{
    boot_state_path, quarantine_store_path, resolve_core_dll, resolve_phoenix_in_dir,
};
use crate::setup::{delete_old_files, is_installed};
use crate::updates::install_update;
use crate::watchdog::{LaunchOutcome, WatchdogConfig, run_watched_launch};

const OLD_DISCORD_VAR: &str = "SUNRISE_OLD_DISCORD";

#[derive(Debug, Clone, Default)]
pub struct LaunchOptions {
    pub exe: Option<PathBuf>,
    pub dll: Option<PathBuf>,
    pub data_dir: Option<PathBuf>,
    pub safe_mode: bool,
    pub background: bool,
    pub early_window_ms: Option<u64>,
    pub args: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Opened {
    Updated,
    WithSunrise(LaunchOutcome),
    WithoutSunrise { pid: u32 },
}

pub fn open_discord(options: &LaunchOptions, places: &Places) -> Result<Opened, LauncherError> {
    if let Some(exe) = &options.exe {
        let newest = resolve_phoenix_in_dir(&places.discord_dir).ok();
        let exe = match newest.filter(|newest| is_installed(places) && newest.exe_path == *exe) {
            Some(newest) => pick_to_open(places, newest)?.exe_path,
            None => exe.clone(),
        };
        return open_with_sunrise(options, places, &exe, options.args.clone())
            .map(Opened::WithSunrise);
    }

    if is_installed(places) {
        delete_old_files(places);
        if find_running(&places.discord_dir).is_empty() && open_updated(places) {
            return Ok(Opened::Updated);
        }
        let _ = point_to_sunrise(places);
    }
    let opened = open_newest(options, places).or_else(|err| {
        if matches!(err, LauncherError::AsksForVersion) {
            return Err(err);
        }
        tracing::warn!(%err, "opening Discord without Sunrise");
        open_without_sunrise(&places.discord_exe(), &options.args)
            .map(|pid| Opened::WithoutSunrise { pid })
            .map_err(|_| err)
    })?;
    if is_installed(places) {
        let _ = point_to_sunrise(places);
    }
    Ok(opened)
}

fn open_updated(places: &Places) -> bool {
    let has_updated = get_update_source().is_some_and(|source| install_update(places, &source.key));
    has_updated
        && Command::new(places.app_exe())
            .args(std::env::args_os().skip(1))
            .spawn()
            .is_ok()
}

fn open_newest(options: &LaunchOptions, places: &Places) -> Result<Opened, LauncherError> {
    if !uses_phoenix(&places.discord_dir, &options.args) {
        let pid = open_without_sunrise(&places.discord_exe(), &options.args)?;
        return Ok(Opened::WithoutSunrise { pid });
    }
    let mut phoenix = resolve_phoenix_in_dir(&places.discord_dir)?;
    if is_installed(places) {
        phoenix = pick_to_open(places, phoenix)?;
    }
    let exe = phoenix.exe_path;
    let args = phoenix_args(&options.args);
    if !find_running(&places.discord_dir).is_empty() {
        let pid = open_without_sunrise(&exe, &args)?;
        return Ok(Opened::WithoutSunrise { pid });
    }
    open_with_sunrise(options, places, &exe, args).map(Opened::WithSunrise)
}

fn open_with_sunrise(
    options: &LaunchOptions,
    places: &Places,
    exe: &Path,
    args: Vec<String>,
) -> Result<LaunchOutcome, LauncherError> {
    let data_dir = options.data_dir.as_ref().unwrap_or(&places.sunrise_dir);
    let mut config = WatchdogConfig {
        force_safe_mode: options.safe_mode,
        ..Default::default()
    };
    if let Some(ms) = options.early_window_ms {
        config.early_window_ms = ms;
    }

    let mut env_overrides = BTreeMap::new();
    env_overrides.insert(
        "SUNRISE_DATA_DIR".to_owned(),
        data_dir.to_string_lossy().into_owned(),
    );
    if let Ok(self_exe) = std::env::current_exe() {
        env_overrides.insert(
            "SUNRISE_LAUNCHER_EXE".to_owned(),
            self_exe.to_string_lossy().into_owned(),
        );
    }
    let is_old = is_installed(places)
        && resolve_phoenix_in_dir(&places.discord_dir).is_ok_and(|newest| newest.exe_path != exe);
    env_overrides.insert(OLD_DISCORD_VAR.to_owned(), u8::from(is_old).to_string());
    if options.background {
        env_overrides.insert("SUNRISE_BACKGROUND".to_owned(), "1".to_owned());
    }

    run_watched_launch(
        &SpawnRequest {
            exe_path: exe.to_path_buf(),
            args,
            working_dir: None,
            env_overrides,
            inherit_env: true,
            dll_path: resolve_core_dll(options.dll.as_deref()).ok(),
            use_job_object: false,
            background: options.background,
        },
        &boot_state_path(data_dir),
        &quarantine_store_path(data_dir),
        &config,
    )
}
