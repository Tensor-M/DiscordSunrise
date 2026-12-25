use serde::{Deserialize, Serialize};
use std::io::ErrorKind;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};
use sunrise_abi::{BootStage, SunriseCaps};
use sunrise_hooks::update::{Update, get_update_source, is_newer, read_update};
use windows::Win32::System::Threading::CREATE_NO_WINDOW;

use crate::discord::{ProcessModuleCache, RunningDiscord, find_running, find_running_cached};
use crate::error::LauncherError;
use crate::links::{Places, point_to_discord, point_to_sunrise};
use crate::phoenix_locator::{
    PhoenixInstall, locator_cache_path, parse_launcher_distribution, parse_phoenix_state_version,
    quarantine_store_path, resolve_phoenix_with_state,
};
use crate::registry;
use crate::shortcut::{Shortcut, save_shortcut};
use crate::updates::{VERSION as APP_UPDATE_VERSION, find_update};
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

fn read_launcher_distribution(discord_dir: &Path) -> Option<String> {
    let text = std::fs::read_to_string(discord_dir.join("launcher_settings.toml")).ok()?;
    parse_launcher_distribution(&text).ok().flatten()
}

fn read_phoenix_state_version(discord_dir: &Path) -> Option<String> {
    let text = std::fs::read_to_string(
        discord_dir.join("install-state").join("phoenix.toml"),
    )
    .ok()?;
    parse_phoenix_state_version(&text).ok().flatten()
}

fn find_phoenix(places: &Places) -> Option<PhoenixInstall> {
    if !places.discord_exe().is_file() {
        return None;
    }
    let distribution = read_launcher_distribution(&places.discord_dir);
    if !distribution.as_deref().is_none_or(|picked| picked == "phoenix") {
        return None;
    }
    let state_version = read_phoenix_state_version(&places.discord_dir);
    resolve_phoenix_with_state(
        &places.discord_dir,
        distribution.as_deref(),
        state_version.as_deref(),
    )
    .ok()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileStamp {
    modified: SystemTime,
    len: u64,
}

enum StampLookup {
    Hit(FileStamp),
    Absent,
    MetadataError,
}

fn lookup_stamp(path: &Path) -> StampLookup {
    match std::fs::metadata(path) {
        Ok(meta) if meta.is_file() => match meta.modified() {
            Ok(modified) => StampLookup::Hit(FileStamp {
                modified,
                len: meta.len(),
            }),
            Err(_) => StampLookup::MetadataError,
        },
        Ok(_) => StampLookup::Absent,
        Err(err) if err.kind() == ErrorKind::NotFound => StampLookup::Absent,
        Err(_) => StampLookup::MetadataError,
    }
}

#[derive(Debug)]
struct CachedFile<T> {
    entry: Option<(PathBuf, FileStamp, T)>,
}

impl<T> Default for CachedFile<T> {
    fn default() -> Self {
        Self { entry: None }
    }
}

impl<T: Clone> CachedFile<T> {
    fn get_or_load<F>(&mut self, path: &Path, absent: T, load: F) -> T
    where
        F: FnOnce(&Path) -> T,
    {
        match lookup_stamp(path) {
            StampLookup::Hit(stamp) => {
                if let Some((cached_path, cached_stamp, cached_value)) = &self.entry
                    && cached_path == path
                    && *cached_stamp == stamp
                {
                    return cached_value.clone();
                }
                let value = load(path);
                self.entry = Some((path.to_path_buf(), stamp, value.clone()));
                value
            }
            StampLookup::Absent => {
                self.entry = None;
                absent
            }
            StampLookup::MetadataError => {
                self.entry = None;
                load(path)
            }
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct MonitorStats {
    pub polls: u64,
    pub launcher_settings_parses: u64,
    pub phoenix_state_parses: u64,
    pub install_record_parses: u64,
    pub quarantine_parses: u64,
    pub update_verifications: u64,
    pub module_snapshots: u64,
}

#[derive(Debug)]
pub struct StatusMonitor {
    launcher_settings: CachedFile<Option<String>>,
    phoenix_state: CachedFile<Option<String>>,
    install_record: CachedFile<Option<InstallRecord>>,
    quarantine: CachedFile<QuarantineStore>,
    update_manifest: CachedFile<Option<Update>>,
    process_cache: ProcessModuleCache,
    update_key: Option<[u8; 32]>,
    last_core_changed_ms: Option<u64>,
    stats: MonitorStats,
}

impl Default for StatusMonitor {
    fn default() -> Self {
        Self::new()
    }
}

impl StatusMonitor {
    pub fn new() -> Self {
        Self::with_update_key(get_update_source().map(|source| source.key))
    }

    pub fn with_update_key(update_key: Option<[u8; 32]>) -> Self {
        Self {
            launcher_settings: CachedFile::default(),
            phoenix_state: CachedFile::default(),
            install_record: CachedFile::default(),
            quarantine: CachedFile::default(),
            update_manifest: CachedFile::default(),
            process_cache: ProcessModuleCache::new(),
            update_key,
            last_core_changed_ms: None,
            stats: MonitorStats::default(),
        }
    }

    pub fn invalidate_processes(&mut self) {
        self.process_cache.invalidate();
    }

    pub fn invalidate_negative_processes(&mut self) {
        self.process_cache.invalidate_negative();
    }

    pub fn stats(&self) -> MonitorStats {
        MonitorStats {
            module_snapshots: self.process_cache.module_scans(),
            ..self.stats
        }
    }

    pub fn poll(&mut self, places: &Places) -> Status {
        self.poll_inner(places, |cache| {
            find_running_cached(&places.discord_dir, cache)
        })
    }

    pub fn poll_with_processes<F>(
        &mut self,
        places: &Places,
        processes: &[(u32, u64)],
        probe: F,
    ) -> Status
    where
        F: FnMut(u32) -> bool,
    {
        self.poll_inner(places, |cache| cache.inspect_with(processes, probe))
    }

    fn poll_inner<F>(&mut self, places: &Places, scan_running: F) -> Status
    where
        F: FnOnce(&mut ProcessModuleCache) -> Vec<RunningDiscord>,
    {
        self.stats.polls += 1;

        let discord_exists = places.discord_exe().is_file();
        let phoenix = if discord_exists {
            let settings_path = places.discord_dir.join("launcher_settings.toml");
            let distribution = self.launcher_settings.get_or_load(&settings_path, None, |path| {
                self.stats.launcher_settings_parses += 1;
                std::fs::read_to_string(path)
                    .ok()
                    .and_then(|text| parse_launcher_distribution(&text).ok().flatten())
            });
            if distribution.as_deref().is_none_or(|picked| picked == "phoenix") {
                let state_path = places.discord_dir.join("install-state").join("phoenix.toml");
                let state_version = self.phoenix_state.get_or_load(&state_path, None, |path| {
                    self.stats.phoenix_state_parses += 1;
                    std::fs::read_to_string(path)
                        .ok()
                        .and_then(|text| parse_phoenix_state_version(&text).ok().flatten())
                });
                resolve_phoenix_with_state(
                    &places.discord_dir,
                    distribution.as_deref(),
                    state_version.as_deref(),
                )
                .ok()
            } else {
                None
            }
        } else {
            None
        };

        let record_path = places.sunrise_dir.join(RECORD_FILE);
        let installed = self.install_record.get_or_load(&record_path, None, |path| {
            self.stats.install_record_parses += 1;
            let text = std::fs::read_to_string(path).ok()?;
            serde_json::from_str(&text).ok()
        });

        let core = places.sunrise_dir.join(CORE_DLL);
        let core_changed = changed_ms(&core);
        if let Some(prev) = self.last_core_changed_ms
            && prev != core_changed
        {
            self.process_cache.invalidate_negative();
        }
        self.last_core_changed_ms = Some(core_changed);

        let state = if !discord_exists {
            State::NoDiscord
        } else if let Some(phoenix) = &phoenix {
            if installed.is_none() {
                State::NotInstalled
            } else if !core.is_file() || !places.app_exe().is_file() {
                State::FilesMissing
            } else {
                let q_path = quarantine_store_path(&places.sunrise_dir);
                let crashes = self.quarantine.get_or_load(
                    &q_path,
                    QuarantineStore::default(),
                    |path| {
                        self.stats.quarantine_parses += 1;
                        QuarantineStore::load(path)
                    },
                );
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

        let running = scan_running(&mut self.process_cache);

        let new_version = installed
            .as_ref()
            .and_then(|_| self.cached_update(places))
            .map(|update| update.version);

        Status {
            state,
            discord_version: phoenix.map(|phoenix| phoenix.version),
            new_version,
            installed,
            needs_restart: !running.is_empty()
                && !running
                    .iter()
                    .any(|discord| discord.has_sunrise && discord.started_ms >= core_changed),
            running,
        }
    }

    fn cached_update(&mut self, places: &Places) -> Option<Update> {
        let key = self.update_key?;
        let update_dir = places.sunrise_dir.join("update");
        let manifest_path = update_dir.join("update.json");
        let verified = self.update_manifest.get_or_load(&manifest_path, None, |path| {
            self.stats.update_verifications += 1;
            let json = std::fs::read(path).ok()?;
            read_update(&json, &key).ok()
        })?;
        let is_ready =
            is_newer(&verified.version, APP_UPDATE_VERSION) && update_dir.join("sunrise.exe").is_file();
        is_ready.then_some(verified)
    }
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
    let mut result = point_to_discord(places);

    let dir = &places.sunrise_dir;
    delete_old_files(places);
    for name in LEFTOVER_FILES {
        if *name != RECORD_FILE {
            result = result.and(delete_file(&dir.join(name)));
        }
    }
    for name in LEFTOVER_FOLDERS {
        let _ = std::fs::remove_dir_all(dir.join(name));
    }
    if delete_user_files {
        result = result.and(delete_user_folder(places));
    }
    result?;

    if !is_running_from(places) {
        delete_file(&places.app_exe())?;
    }
    delete_file(&dir.join(RECORD_FILE))?;
    let _ = std::fs::remove_file(app_shortcut(places));
    registry::delete_key(&places.uninstall_key());
    let _ = std::fs::remove_dir(dir);
    Ok(())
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
