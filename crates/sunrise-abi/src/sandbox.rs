use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const SANDBOX_ENV_VAR: &str = "SUNRISE_SANDBOX_ISOLATE";

pub const REQUIRED_SANDBOX_FLAGS: &[&str] = &[
    "--multi-instance",
    "--no-tray",
    "--no-store",
    "--secrets",
    "file",
    "--in-window-popups",
];

pub const FORBIDDEN_SANDBOX_FILES: &[&str] = &[
    "discord_wer.dll",
    "DiscordSystemHelper.exe",
];

pub const BLOCKED_HKCU_SUBKEYS: &[&str] = &[
    "windows error reporting",
    "software\\classes",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxPaths {
    pub root: PathBuf,
    pub binary_dir: PathBuf,
    pub data_dir: PathBuf,
    pub roaming_dir: PathBuf,
    pub user_data_dir: PathBuf,
    pub log_dir: PathBuf,
    pub local_dir: PathBuf,
    pub known_folders_dir: PathBuf,
    pub webview_dir: PathBuf,
    pub secrets_dir: PathBuf,
}

impl SandboxPaths {
    pub fn from_root(root: impl Into<PathBuf>, version_dir: &str) -> Self {
        let root = root.into();
        Self {
            binary_dir: root.join(version_dir),
            data_dir: root.join("data"),
            roaming_dir: root.join("roaming"),
            user_data_dir: root.join("user-data"),
            log_dir: root.join("logs"),
            local_dir: root.join("local"),
            known_folders_dir: root.join("known-folders"),
            webview_dir: root.join("sunrise-webview"),
            secrets_dir: root.join("secrets"),
            root,
        }
    }

    pub fn build_env(&self) -> BTreeMap<String, String> {
        let mut env = BTreeMap::new();
        env.insert("DISCORD_DESKTOP_MULTI_INSTANCE".to_owned(), "1".to_owned());
        env.insert("DISCORD_DESKTOP_NO_TRAY".to_owned(), "1".to_owned());
        env.insert("DISCORD_DESKTOP_UPDATER".to_owned(), "0".to_owned());
        env.insert("LIBDISCORD_DATA_DIR".to_owned(), self.data_dir.to_string_lossy().into_owned());
        env.insert("LIBDISCORD_ROAMING_DIR".to_owned(), self.roaming_dir.to_string_lossy().into_owned());
        env.insert("DISCORD_USER_DATA_DIR".to_owned(), self.user_data_dir.to_string_lossy().into_owned());
        env.insert("DISCORD_DESKTOP_LOG_DIR".to_owned(), self.log_dir.to_string_lossy().into_owned());
        env.insert("APPDATA".to_owned(), self.roaming_dir.to_string_lossy().into_owned());
        env.insert("LOCALAPPDATA".to_owned(), self.local_dir.to_string_lossy().into_owned());
        env.insert(SANDBOX_ENV_VAR.to_owned(), "1".to_owned());
        env.insert("SUNRISE_SANDBOX_KNOWN_FOLDERS".to_owned(), self.known_folders_dir.to_string_lossy().into_owned());
        env.insert("SUNRISE_WEBVIEW_DATA_DIR".to_owned(), self.webview_dir.to_string_lossy().into_owned());
        env.insert("SUNRISE_SANDBOX_SECRETS_DIR".to_owned(), self.secrets_dir.to_string_lossy().into_owned());
        env
    }
}

pub fn build_sandbox_args(width: u32, height: u32) -> Vec<String> {
    vec![
        "--multi-instance".to_owned(),
        "--no-tray".to_owned(),
        "--no-store".to_owned(),
        "--secrets".to_owned(),
        "file".to_owned(),
        "--in-window-popups".to_owned(),
        "--size".to_owned(),
        format!("{width}x{height}"),
    ]
}

pub fn is_sandbox_isolated() -> bool {
    std::env::var(SANDBOX_ENV_VAR)
        .map(|v| v == "1")
        .unwrap_or(false)
}

pub fn normalize_win_path(path: &Path) -> String {
    path.to_string_lossy()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_lowercase()
}

pub fn is_path_inside(candidate: &Path, forbidden_root: &Path) -> bool {
    let cand = normalize_win_path(candidate);
    let root = normalize_win_path(forbidden_root);
    if root.is_empty() {
        return false;
    }
    if cand == root {
        return true;
    }
    match cand.strip_prefix(&root) {
        Some(rest) => rest.starts_with('\\'),
        None => false,
    }
}

pub fn is_blocked_registry_subkey(subkey: &str) -> bool {
    let lower = subkey.replace('/', "\\").to_ascii_lowercase();
    BLOCKED_HKCU_SUBKEYS.iter().any(|needle| lower.contains(needle))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxGuardEvent {
    pub api_name: String,
    pub action: String,
    pub target: String,
}
