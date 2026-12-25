use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::fs::File;
use std::io::{ErrorKind, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use sunrise_abi::{BootStage, SunriseCaps};
use windows::Win32::System::Threading::CREATE_NO_WINDOW;

use crate::discord::{RunningDiscord, find_running, uses_phoenix};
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
const NEW_FILE_MARK: &str = ".new-";
const DELETE_TRIES: u32 = 30;
const DELETE_WAIT: Duration = Duration::from_millis(100);
const DELETE_AFTER_EXIT_SCRIPT: &str = "\
Wait-Process -Id ([int]$env:SUNRISE_DELETE_PID) -Timeout 30 -ErrorAction SilentlyContinue; \
$exe = $env:SUNRISE_DELETE_EXE; \
$dir = $env:SUNRISE_DELETE_DIR; \
if ($exe) { \
    for ($i = 0; $i -lt 30; $i++) { \
        if (-not (Test-Path -LiteralPath $exe)) { break } \
        Remove-Item -LiteralPath $exe -Force -ErrorAction SilentlyContinue; \
        if (-not (Test-Path -LiteralPath $exe)) { break } \
        Start-Sleep -Milliseconds 100 \
    } \
} \
if ($dir -and (Test-Path -LiteralPath $dir -PathType Container)) { \
    if (@(Get-ChildItem -LiteralPath $dir -Force -ErrorAction SilentlyContinue).Length -eq 0) { \
        Remove-Item -LiteralPath $dir -ErrorAction SilentlyContinue \
    } \
}";
static NEXT_FILE_SEQ: AtomicU64 = AtomicU64::new(0);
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

#[derive(Debug, Clone)]
struct FileBackup {
    target: PathBuf,
    backup: PathBuf,
}

fn unique_sibling_path(path: &Path, marker: &str) -> PathBuf {
    let seq = NEXT_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut sibling: OsString = path.as_os_str().to_owned();
    sibling.push(format!("{marker}{}-{}-{seq}", std::process::id(), now_unix_ms()));
    PathBuf::from(sibling)
}

fn write_staged_file(staged: &Path, bytes: &[u8]) -> Result<(), LauncherError> {
    let result = (|| -> std::io::Result<()> {
        let mut file = File::create(staged)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(err) = result {
        let _ = std::fs::remove_file(staged);
        return Err(err.into());
    }
    Ok(())
}

fn put_file_with_rename<F>(
    path: &Path,
    bytes: &[u8],
    mut rename_fn: F,
) -> Result<Option<PathBuf>, LauncherError>
where
    F: FnMut(&Path, &Path) -> std::io::Result<()>,
{
    let staged = unique_sibling_path(path, NEW_FILE_MARK);
    write_staged_file(&staged, bytes)?;

    let backup_candidate = unique_sibling_path(path, OLD_FILE_MARK);
    let backup = match rename_fn(path, &backup_candidate) {
        Ok(()) => Some(backup_candidate),
        Err(err) if err.kind() == ErrorKind::NotFound => None,
        Err(err) => {
            let _ = std::fs::remove_file(&staged);
            return Err(err.into());
        }
    };

    if let Err(rename_err) = rename_fn(&staged, path) {
        let _ = std::fs::remove_file(&staged);
        if let Some(backup_path) = &backup
            && let Err(restore_err) = rename_fn(backup_path, path)
        {
            tracing::error!(
                backup = %backup_path.display(),
                target = %path.display(),
                error = %restore_err,
                "failed to restore backup file after replacement rename error"
            );
        }
        return Err(rename_err.into());
    }

    Ok(backup)
}

fn put_file(path: &Path, bytes: &[u8]) -> Result<Option<PathBuf>, LauncherError> {
    put_file_with_rename(path, bytes, |from, to| std::fs::rename(from, to))
}

fn restore_backups(backups: &[FileBackup]) {
    for entry in backups.iter().rev() {
        if let Err(err) = std::fs::rename(&entry.backup, &entry.target) {
            tracing::error!(
                backup = %entry.backup.display(),
                target = %entry.target.display(),
                error = %err,
                "failed to restore backup file during upgrade rollback"
            );
        }
    }
}

fn cleanup_backups(backups: &[FileBackup]) {
    for entry in backups {
        let _ = std::fs::remove_file(&entry.backup);
    }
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
    backups: &mut Vec<FileBackup>,
) -> Result<(), LauncherError> {
    std::fs::create_dir_all(&places.sunrise_dir)?;
    delete_old_files(places);
    let core_path = places.sunrise_dir.join(CORE_DLL);
    if let Some(backup) = put_file(&core_path, core)? {
        backups.push(FileBackup {
            target: core_path,
            backup,
        });
    }
    let app_path = places.app_exe();
    if !is_same_file(app, &app_path) {
        let app_bytes = std::fs::read(app)?;
        if let Some(backup) = put_file(&app_path, &app_bytes)? {
            backups.push(FileBackup {
                target: app_path,
                backup,
            });
        }
    }
    let record = InstallRecord {
        version: version.to_owned(),
        core_hash: blake3::hash(core).to_hex().to_string(),
    };
    let record_path = places.sunrise_dir.join(RECORD_FILE);
    if let Some(backup) = put_file(&record_path, &serde_json::to_vec_pretty(&record)?)? {
        backups.push(FileBackup {
            target: record_path,
            backup,
        });
    }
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
    let mut backups = Vec::new();
    let result = put_everything(places, app, core, version, &mut backups);
    if result.is_err() {
        if was_installed {
            restore_backups(&backups);
        } else {
            let _ = uninstall(places, false);
        }
    } else {
        cleanup_backups(&backups);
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

fn build_delete_after_exit_command(places: &Places, pid: u32) -> Command {
    let mut cmd = Command::new("powershell.exe");
    cmd.args([
        "-NoProfile",
        "-NonInteractive",
        "-WindowStyle",
        "Hidden",
        "-Command",
        DELETE_AFTER_EXIT_SCRIPT,
    ])
    .env("SUNRISE_DELETE_PID", pid.to_string())
    .env("SUNRISE_DELETE_EXE", places.app_exe())
    .env("SUNRISE_DELETE_DIR", &places.sunrise_dir)
    .current_dir(std::env::temp_dir())
    .creation_flags(CREATE_NO_WINDOW.0);
    cmd
}

pub fn delete_app_after_exit(places: &Places) {
    if is_installed(places) || !is_running_from(places) {
        return;
    }
    let _ = build_delete_after_exit_command(places, std::process::id()).spawn();
}

pub fn clear_crashes(places: &Places) -> Result<(), LauncherError> {
    QuarantineStore::default().save_atomic(&quarantine_store_path(&places.sunrise_dir))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    fn make_installed_layout(root: &Path) -> Places {
        let places = Places::inside(root);
        let phoenix = places.discord_dir.join("phoenix-2.0.101989");
        std::fs::create_dir_all(&phoenix).unwrap();
        std::fs::create_dir_all(places.discord_dir.join("install-state")).unwrap();
        std::fs::create_dir_all(&places.sunrise_dir).unwrap();
        std::fs::write(
            places.discord_dir.join("launcher_settings.toml"),
            "distribution = \"phoenix\"\n",
        )
        .unwrap();
        std::fs::write(
            places.discord_dir.join("install-state").join("phoenix.toml"),
            "next = \"2.0.101989\"\n",
        )
        .unwrap();
        std::fs::write(places.discord_exe(), b"discord").unwrap();
        std::fs::write(phoenix.join("Discord.exe"), b"phoenix-discord").unwrap();

        std::fs::write(places.sunrise_dir.join(CORE_DLL), b"old core").unwrap();
        std::fs::write(places.app_exe(), b"old app").unwrap();
        let record = InstallRecord {
            version: "0.1.0".to_owned(),
            core_hash: blake3::hash(b"old core").to_hex().to_string(),
        };
        std::fs::write(
            places.sunrise_dir.join(RECORD_FILE),
            serde_json::to_vec_pretty(&record).unwrap(),
        )
        .unwrap();
        places
    }

    #[test]
    fn put_file_creates_backup_for_existing_and_none_for_new() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("sunrise_core.dll");

        let first_backup = put_file(&target, b"v1").unwrap();
        assert!(first_backup.is_none());
        assert_eq!(std::fs::read(&target).unwrap(), b"v1");

        let second_backup = put_file(&target, b"v2").unwrap();
        let backup_path = second_backup.expect("expected backup path when replacing existing file");
        assert!(
            backup_path
                .file_name()
                .unwrap()
                .to_string_lossy()
                .contains(OLD_FILE_MARK)
        );
        assert_eq!(std::fs::read(&backup_path).unwrap(), b"v1");
        assert_eq!(std::fs::read(&target).unwrap(), b"v2");
    }

    #[test]
    fn put_file_restores_backup_when_final_rename_fails() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("sunrise_core.dll");
        std::fs::write(&target, b"original-bytes").unwrap();

        let mut step = 0usize;
        let err = put_file_with_rename(&target, b"replacement-bytes", |from, to| {
            step += 1;
            if step == 2 {
                return Err(std::io::Error::new(
                    ErrorKind::PermissionDenied,
                    "simulated final rename failure",
                ));
            }
            std::fs::rename(from, to)
        })
        .unwrap_err();

        assert!(matches!(
            err,
            LauncherError::Io(ref io_err) if io_err.kind() == ErrorKind::PermissionDenied
        ));
        assert_eq!(std::fs::read(&target).unwrap(), b"original-bytes");

        let entries: Vec<PathBuf> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        assert_eq!(entries, vec![target]);
    }

    #[test]
    fn put_file_returns_original_error_when_backup_restore_fails() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("sunrise_core.dll");
        std::fs::write(&target, b"original-bytes").unwrap();

        let mut step = 0usize;
        let err = put_file_with_rename(&target, b"replacement-bytes", |from, to| {
            step += 1;
            match step {
                1 => std::fs::rename(from, to),
                2 => Err(std::io::Error::new(
                    ErrorKind::PermissionDenied,
                    "original rename failure",
                )),
                3 => Err(std::io::Error::new(
                    ErrorKind::ResourceBusy,
                    "transient restore lock",
                )),
                _ => unreachable!("unexpected rename call"),
            }
        })
        .unwrap_err();

        assert!(matches!(
            err,
            LauncherError::Io(ref io_err) if io_err.kind() == ErrorKind::PermissionDenied
        ));
    }

    #[test]
    fn upgrade_rollback_preserves_installed_state_on_mid_upgrade_failure() {
        let root = tempfile::tempdir().unwrap();
        let places = make_installed_layout(root.path());
        assert_eq!(get_status(&places).state, State::Installed);

        let missing_app = root.path().join("missing-sunrise.exe");
        let err = install(&places, &missing_app, b"new core", "0.2.0");
        assert!(err.is_err());

        let status = get_status(&places);
        assert_eq!(status.state, State::Installed);
        assert_eq!(status.installed.unwrap().version, "0.1.0");
        assert_eq!(
            std::fs::read(places.sunrise_dir.join(CORE_DLL)).unwrap(),
            b"old core"
        );
        assert_eq!(std::fs::read(places.app_exe()).unwrap(), b"old app");
    }

    #[test]
    fn upgrade_rollback_restores_all_replaced_files_in_reverse_order() {
        let root = tempfile::tempdir().unwrap();
        let places = make_installed_layout(root.path());
        // Create a file at start_menu so create_dir_all(&places.start_menu) fails
        // after sunrise_core.dll, sunrise.exe, and install.json have all been replaced.
        std::fs::write(&places.start_menu, b"not a directory").unwrap();
        let new_app = root.path().join("new-sunrise.exe");
        std::fs::write(&new_app, b"new app").unwrap();

        assert_eq!(get_status(&places).state, State::Installed);
        let err = install(&places, &new_app, b"new core", "0.2.0");
        assert!(err.is_err());

        let status = get_status(&places);
        assert_eq!(status.state, State::Installed);
        assert_eq!(status.installed.unwrap().version, "0.1.0");
        assert_eq!(
            std::fs::read(places.sunrise_dir.join(CORE_DLL)).unwrap(),
            b"old core"
        );
        assert_eq!(std::fs::read(places.app_exe()).unwrap(), b"old app");
    }

    #[test]
    fn delete_after_exit_command_avoids_shell_interpolation_for_metacharacters() {
        let meta_root = Path::new(r#"C:\Users\a&b^c%TEMP%"d|e\root"#);
        let places = Places::inside(meta_root);
        let cmd = build_delete_after_exit_command(&places, 4242);

        assert_eq!(cmd.get_program(), OsStr::new("powershell.exe"));

        let args: Vec<&OsStr> = cmd.get_args().collect();
        assert_eq!(args[0], OsStr::new("-NoProfile"));
        assert_eq!(args[1], OsStr::new("-NonInteractive"));
        assert_eq!(args[2], OsStr::new("-WindowStyle"));
        assert_eq!(args[3], OsStr::new("Hidden"));
        assert_eq!(args[4], OsStr::new("-Command"));
        let script = args[5].to_string_lossy();
        assert!(script.contains("$env:SUNRISE_DELETE_PID"));
        assert!(script.contains("$env:SUNRISE_DELETE_EXE"));
        assert!(script.contains("$env:SUNRISE_DELETE_DIR"));
        assert!(script.contains("-LiteralPath"));

        for arg in &args {
            let text = arg.to_string_lossy();
            assert!(!text.contains(r#"a&b^c%TEMP%"d|e"#));
            assert!(!text.contains(&places.app_exe().to_string_lossy().into_owned()));
            assert!(!text.contains(&places.sunrise_dir.to_string_lossy().into_owned()));
        }

        let envs: Vec<(&OsStr, Option<&OsStr>)> = cmd.get_envs().collect();
        assert!(envs.contains(&(OsStr::new("SUNRISE_DELETE_PID"), Some(OsStr::new("4242")))));
        assert!(envs.contains(&(
            OsStr::new("SUNRISE_DELETE_EXE"),
            Some(places.app_exe().as_os_str()),
        )));
        assert!(envs.contains(&(
            OsStr::new("SUNRISE_DELETE_DIR"),
            Some(places.sunrise_dir.as_os_str()),
        )));
    }
}
