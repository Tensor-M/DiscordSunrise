use serde::{Deserialize, Serialize};
use std::io::ErrorKind;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;
use sunrise_abi::{BootStage, SunriseCaps};
use windows::Win32::System::Threading::CREATE_NO_WINDOW;

use crate::discord::{RunningDiscord, close_discord, find_running, uses_phoenix};
use crate::error::LauncherError;
use crate::links::{Places, point_to_discord, point_to_sunrise};
use crate::phoenix_locator::{
    PhoenixInstall, locator_cache_path, quarantine_store_path, resolve_phoenix_in_dir,
};
use crate::registry;
use crate::shortcut::{Shortcut, save_shortcut};
use crate::updates::find_update;
use crate::watchdog::{QuarantineStore, build_key, changed_ms, now_unix_ms};

const APP_NAME: &str = "Discord Sunrise";
const CORE_DLL: &str = "sunrise_core.dll";
const RECORD_FILE: &str = "install.json";
const OLD_FILE_MARK: &str = ".old-";
const DELETE_TRIES: u32 = 30;
const DELETE_WAIT: Duration = Duration::from_millis(100);
const LEFTOVER_FILES: &[&str] = &[
    CORE_DLL,
    RECORD_FILE,
    "sunrise-launcher.exe",
    "boot-state.mmap",
    "locators.cache.json",
    "quarantine.json",
    "telemetry_chokes.cache.json",
];
const LEFTOVER_FOLDERS: &[&str] = &["logs", "update", "wasm-cache"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallRecord {
    pub version: String,
    pub core_hash: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    NoDiscord,
    OldDiscord,
    NotInstalled,
    FilesMissing,
    Paused,
    Installed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    pub state: State,
    pub discord_version: Option<String>,
    pub installed: Option<InstallRecord>,
    pub running: Vec<RunningDiscord>,
    pub needs_restart: bool,
    pub new_version: Option<String>,
}

fn read_record(places: &Places) -> Option<InstallRecord> {
    let text = std::fs::read_to_string(places.sunrise_dir.join(RECORD_FILE)).ok()?;
    serde_json::from_str(&text).ok()
}

pub fn is_installed(places: &Places) -> bool {
    read_record(places).is_some() && places.app_exe().is_file()
}

fn find_phoenix(places: &Places) -> Option<PhoenixInstall> {
    if !places.discord_exe().is_file() || !uses_phoenix(&places.discord_dir, &[]) {
        return None;
    }
    resolve_phoenix_in_dir(&places.discord_dir).ok()
}

pub fn get_status(places: &Places) -> Status {
    let phoenix = find_phoenix(places);
    let installed = read_record(places);
    let core = places.sunrise_dir.join(CORE_DLL);
    let state = if !places.discord_exe().is_file() {
        State::NoDiscord
    } else if let Some(phoenix) = &phoenix {
        if installed.is_none() {
            State::NotInstalled
        } else if !core.is_file() || !places.app_exe().is_file() {
            State::FilesMissing
        } else {
            let crashes = QuarantineStore::load(&quarantine_store_path(&places.sunrise_dir));
            let same_build = crashes.made_for == build_key(&phoenix.exe_path, Some(&core));
            if same_build && crashes.last_stage == BootStage::VanillaFallback {
                State::Paused
            } else {
                State::Installed
            }
        }
    } else {
        State::OldDiscord
    };
    let running = find_running(&places.discord_dir);
    let core_changed = changed_ms(&core);
    Status {
        state,
        discord_version: phoenix.map(|phoenix| phoenix.version),
        new_version: installed
            .as_ref()
            .and_then(|_| find_update(places))
            .map(|update| update.version),
        installed,
        needs_restart: !running.is_empty()
            && !running
                .iter()
                .any(|discord| discord.has_sunrise && discord.started_ms >= core_changed),
        running,
    }
}

pub fn count_missing_features(places: &Places) -> Option<usize> {
    let phoenix = find_phoenix(places)?;
    let cache = locator_cache_path(&places.sunrise_dir);
    let cache = is_installed(places).then_some(cache.as_path());
    let found = sunrise_hooks::resolve_binary(&phoenix.exe_path, cache, None, None).ok()?;
    let missing = SunriseCaps::all_verified() - found.caps();
    let crashes = QuarantineStore::load(&quarantine_store_path(&places.sunrise_dir));
    Some(missing.names().len() + crashes.quarantined_hooks.len())
}

fn put_file(path: &Path, bytes: &[u8]) -> Result<(), LauncherError> {
    let new = path.with_extension("new");
    std::fs::write(&new, bytes)?;
    if path.exists() && std::fs::remove_file(path).is_err() {
        let mut old = path.as_os_str().to_owned();
        old.push(format!("{OLD_FILE_MARK}{}", now_unix_ms()));
        std::fs::rename(path, PathBuf::from(old))?;
    }
    std::fs::rename(&new, path)?;
    Ok(())
}

pub fn delete_old_files(places: &Places) {
    let Ok(entries) = std::fs::read_dir(&places.sunrise_dir) else {
        return;
    };
    for entry in entries.flatten() {
        if entry.file_name().to_string_lossy().contains(OLD_FILE_MARK) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

fn app_shortcut(places: &Places) -> PathBuf {
    places.start_menu.join(format!("{APP_NAME}.lnk"))
}

fn add_to_installed_apps(places: &Places, version: &str) -> Result<(), LauncherError> {
    let key = places.uninstall_key();
    let app = places.app_exe();
    registry::write_text(&key, "DisplayName", APP_NAME)?;
    registry::write_text(&key, "DisplayVersion", version)?;
    registry::write_text(&key, "Publisher", "Tensor")?;
    registry::write_text(&key, "DisplayIcon", &app.to_string_lossy())?;
    registry::write_text(&key, "InstallLocation", &places.sunrise_dir.to_string_lossy())?;
    registry::write_text(
        &key,
        "UninstallString",
        &format!("\"{}\" uninstall", app.display()),
    )?;
    registry::write_number(&key, "NoModify", 1)?;
    registry::write_number(&key, "NoRepair", 1)
}

fn put_everything(
    places: &Places,
    app: &Path,
    core: &[u8],
    version: &str,
) -> Result<(), LauncherError> {
    std::fs::create_dir_all(&places.sunrise_dir)?;
    delete_old_files(places);
    put_file(&places.sunrise_dir.join(CORE_DLL), core)?;
    if !is_same_file(app, &places.app_exe()) {
        put_file(&places.app_exe(), &std::fs::read(app)?)?;
    }
    let record = InstallRecord {
        version: version.to_owned(),
        core_hash: blake3::hash(core).to_hex().to_string(),
    };
    put_file(
        &places.sunrise_dir.join(RECORD_FILE),
        &serde_json::to_vec_pretty(&record)?,
    )?;
    QuarantineStore::default().save_atomic(&quarantine_store_path(&places.sunrise_dir))?;
    std::fs::create_dir_all(&places.start_menu)?;
    save_shortcut(
        &app_shortcut(places),
        &Shortcut {
            target: places.app_exe(),
            ..Default::default()
        },
    )?;
    add_to_installed_apps(places, version)?;
    point_to_sunrise(places)
}

pub fn install(
    places: &Places,
    app: &Path,
    core: &[u8],
    version: &str,
) -> Result<(), LauncherError> {
    if find_phoenix(places).is_none() {
        return Err(LauncherError::PhoenixNotFound(
            places.discord_dir.to_string_lossy().into_owned(),
        ));
    }
    let was_installed = is_installed(places);
    let result = put_everything(places, app, core, version);
    if result.is_err() && !was_installed {
        let _ = uninstall(places, false);
    }
    result
}

pub fn uninstall(places: &Places, delete_user_files: bool) -> Result<(), LauncherError> {
    let mut result = close_discord(&places.discord_dir);
    result = result.and(point_to_discord(places));

    let dir = &places.sunrise_dir;
    delete_old_files(places);

    let mut files_result = Ok(());
    for name in LEFTOVER_FILES {
        if *name == RECORD_FILE {
            continue;
        }
        files_result = files_result.and(delete_file(&dir.join(name)));
    }
    for name in LEFTOVER_FOLDERS {
        let _ = std::fs::remove_dir_all(dir.join(name));
    }
    if delete_user_files {
        files_result = files_result.and(delete_user_folder(places));
    }

    let mut uninstaller_result = Ok(());
    if files_result.is_ok() {
        let app_in_use = is_running_from(places);
        if !app_in_use {
            uninstaller_result = uninstaller_result.and(delete_file(&places.app_exe()));
        }
        if uninstaller_result.is_ok() {
            uninstaller_result = uninstaller_result.and(delete_file(&dir.join(RECORD_FILE)));
            let _ = std::fs::remove_file(app_shortcut(places));
            registry::delete_key(&places.uninstall_key());
            let _ = std::fs::remove_dir(dir);
        }
    }

    result.and(files_result).and(uninstaller_result)
}

fn delete_file(path: &Path) -> Result<(), LauncherError> {
    let mut tries = 0;
    loop {
        match std::fs::remove_file(path) {
            Err(err) if err.kind() == ErrorKind::PermissionDenied && tries < DELETE_TRIES => {
                tries += 1;
                std::thread::sleep(DELETE_WAIT);
            }
            Err(err) if err.kind() != ErrorKind::NotFound => return Err(err.into()),
            _ => return Ok(()),
        }
    }
}

fn delete_user_folder(places: &Places) -> Result<(), LauncherError> {
    let Ok(entries) = std::fs::read_dir(&places.sunrise_dir) else {
        return Ok(());
    };
    let record = places.sunrise_dir.join(RECORD_FILE);
    let mut result = Ok(());
    for entry in entries.flatten() {
        let path = entry.path();
        if is_same_file(&path, &places.app_exe()) || is_same_file(&path, &record) {
            continue;
        }
        let deleted = match entry.file_type() {
            Ok(kind) if kind.is_dir() => std::fs::remove_dir_all(path).map_err(Into::into),
            Ok(_) => delete_file(&path),
            Err(err) => Err(err.into()),
        };
        result = result.and(deleted);
    }
    result
}

fn is_same_file(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

pub fn is_running_from(places: &Places) -> bool {
    std::env::current_exe().is_ok_and(|exe| is_same_file(&exe, &places.app_exe()))
}

pub fn delete_app_after_exit(places: &Places) {
    if is_installed(places) || !is_running_from(places) {
        return;
    }
    let delete = format!(
        "/d /c ping -n 3 127.0.0.1 >nul & del /f /q \"{}\" & rd \"{}\" 2>nul",
        places.app_exe().display(),
        places.sunrise_dir.display()
    );
    let _ = Command::new("cmd.exe")
        .raw_arg(delete)
        .current_dir(std::env::temp_dir())
        .creation_flags(CREATE_NO_WINDOW.0)
        .spawn();
}

pub fn clear_crashes(places: &Places) -> Result<(), LauncherError> {
    QuarantineStore::default().save_atomic(&quarantine_store_path(&places.sunrise_dir))
}
