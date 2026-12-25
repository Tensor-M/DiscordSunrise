use serde::Deserialize;
use std::path::{Path, PathBuf};

use crate::error::LauncherError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhoenixInstall {
    pub base_dir: PathBuf,
    pub version: String,
    pub exe_path: PathBuf,
    pub source: String,
}

#[derive(Debug, Deserialize)]
struct LauncherSettingsFile {
    distribution: Option<String>,
}

#[derive(Debug, Deserialize)]
struct PhoenixStateFile {
    next: Option<String>,
    current: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct VersionKey(u64, u64, u64, u64);

pub fn parse_launcher_distribution(content: &str) -> Result<Option<String>, LauncherError> {
    let parsed: LauncherSettingsFile = toml::from_str(content)?;
    Ok(parsed.distribution)
}

pub fn parse_phoenix_state_version(content: &str) -> Result<Option<String>, LauncherError> {
    let parsed: PhoenixStateFile = toml::from_str(content)?;
    Ok(parsed.next.or(parsed.current))
}

fn parse_version_key(version: &str) -> Option<VersionKey> {
    let mut parts = version.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = parts.next()?.parse::<u64>().ok()?;
    let build = parts
        .next()
        .and_then(|p| p.parse::<u64>().ok())
        .unwrap_or(0);
    if parts.next().is_some() {
        return None;
    }
    Some(VersionKey(major, minor, patch, build))
}

pub fn resolve_phoenix_with_state(
    base_dir: &Path,
    distribution: Option<&str>,
    state_version: Option<&str>,
) -> Result<PhoenixInstall, LauncherError> {
    if let Some(version) = state_version {
        let candidate = base_dir.join(format!("phoenix-{version}")).join("Discord.exe");
        if candidate.is_file() {
            let source = match distribution {
                Some("phoenix") => "launcher_settings+install-state".to_owned(),
                _ => "install-state".to_owned(),
            };
            return Ok(PhoenixInstall {
                base_dir: base_dir.to_path_buf(),
                version: version.to_owned(),
                exe_path: candidate,
                source,
            });
        }
    }

    let mut best: Option<(VersionKey, String, PathBuf)> = None;
    if let Ok(entries) = std::fs::read_dir(base_dir) {
        for entry in entries.flatten() {
            let file_name = entry.file_name();
            let Some(name) = file_name.to_str() else {
                continue;
            };
            let Some(version) = name.strip_prefix("phoenix-") else {
                continue;
            };
            let Some(key) = parse_version_key(version) else {
                continue;
            };
            let exe = entry.path().join("Discord.exe");
            if !exe.is_file() {
                continue;
            }
            if best.as_ref().map(|(k, _, _)| key > *k).unwrap_or(true) {
                best = Some((key, version.to_owned(), exe));
            }
        }
    }

    if let Some((_, version, exe_path)) = best {
        return Ok(PhoenixInstall {
            base_dir: base_dir.to_path_buf(),
            version,
            exe_path,
            source: "semver-scan".to_owned(),
        });
    }

    Err(LauncherError::PhoenixNotFound(
        base_dir.to_string_lossy().into_owned(),
    ))
}

pub fn resolve_phoenix_in_dir(base_dir: &Path) -> Result<PhoenixInstall, LauncherError> {
    let settings_path = base_dir.join("launcher_settings.toml");
    let mut distribution = None;
    if settings_path.is_file()
        && let Ok(content) = std::fs::read_to_string(&settings_path)
    {
        distribution = parse_launcher_distribution(&content).ok().flatten();
    }

    let state_path = base_dir.join("install-state").join("phoenix.toml");
    let mut state_version = None;
    if state_path.is_file()
        && let Ok(content) = std::fs::read_to_string(&state_path)
    {
        state_version = parse_phoenix_state_version(&content).ok().flatten();
    }

    resolve_phoenix_with_state(base_dir, distribution.as_deref(), state_version.as_deref())
}

pub fn default_discord_base_dir() -> Option<PathBuf> {
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let p = PathBuf::from(local).join("Discord");
        if p.exists() {
            return Some(p);
        }
    }
    directories::BaseDirs::new().map(|d| d.data_local_dir().join("Discord"))
}

pub fn default_sunrise_data_dir() -> PathBuf {
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        return PathBuf::from(local).join("DiscordSunrise");
    }
    directories::BaseDirs::new()
        .map(|d| d.data_local_dir().join("DiscordSunrise"))
        .unwrap_or_else(|| PathBuf::from(".sunrise"))
}

pub fn resolve_core_dll(explicit: Option<&Path>) -> Result<PathBuf, LauncherError> {
    if let Some(path) = explicit {
        if path.is_file() {
            return Ok(path.to_path_buf());
        }
        return Err(LauncherError::DllNotFound(
            path.to_string_lossy().into_owned(),
        ));
    }

    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let sibling = dir.join("sunrise_core.dll");
            if sibling.is_file() {
                return Ok(sibling);
            }
        }
    }

    let data_dir_dll = default_sunrise_data_dir().join("sunrise_core.dll");
    if data_dir_dll.is_file() {
        return Ok(data_dir_dll);
    }

    Err(LauncherError::DllNotFound("sunrise_core.dll".to_owned()))
}

pub fn boot_state_path(data_dir: &Path) -> PathBuf {
    data_dir.join("boot-state.mmap")
}

pub fn locator_cache_path(data_dir: &Path) -> PathBuf {
    data_dir.join("locators.cache.json")
}

pub fn quarantine_store_path(data_dir: &Path) -> PathBuf {
    data_dir.join("quarantine.json")
}
