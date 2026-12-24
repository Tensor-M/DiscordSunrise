use std::path::{Path, PathBuf};

use crate::error::LauncherError;
use crate::phoenix_locator::{default_discord_base_dir, default_sunrise_data_dir};
use crate::registry;
use crate::shortcut::{Shortcut, read_shortcut, save_shortcut};

pub const APP_EXE: &str = "sunrise.exe";
const STARTUP_VALUE: &str = "Discord";
const SHORTCUT_FOLDER_DEPTH: usize = 2;

#[derive(Debug, Clone)]
pub struct Places {
    pub discord_dir: PathBuf,
    pub sunrise_dir: PathBuf,
    pub start_menu: PathBuf,
    pub shortcut_dirs: Vec<PathBuf>,
    pub registry_root: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Opens {
    Discord,
    Sunrise,
    Other,
}

impl Places {
    pub fn find() -> Self {
        if let Some(root) = std::env::var_os("SUNRISE_SETUP_ROOT").filter(|root| !root.is_empty()) {
            return Self::inside(Path::new(&root));
        }
        let roaming = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_default();
        let start_menu = roaming.join(r"Microsoft\Windows\Start Menu\Programs");
        let mut shortcut_dirs = vec![
            start_menu.clone(),
            roaming.join(r"Microsoft\Internet Explorer\Quick Launch"),
        ];
        if let Some(desktop) =
            directories::UserDirs::new().and_then(|dirs| dirs.desktop_dir().map(Path::to_path_buf))
        {
            shortcut_dirs.push(desktop);
        }
        Self {
            discord_dir: default_discord_base_dir().unwrap_or_default(),
            sunrise_dir: default_sunrise_data_dir(),
            start_menu,
            shortcut_dirs,
            registry_root: "Software".to_owned(),
        }
    }

    pub fn inside(root: &Path) -> Self {
        let start_menu = root.join("Start Menu");
        let name = root.file_name().unwrap_or_default().to_string_lossy();
        Self {
            discord_dir: root.join("Discord"),
            sunrise_dir: root.join("DiscordSunrise"),
            shortcut_dirs: vec![start_menu.clone(), root.join("Desktop")],
            start_menu,
            registry_root: format!(r"Software\SunriseSetupTest\{name}"),
        }
    }

    pub fn app_exe(&self) -> PathBuf {
        self.sunrise_dir.join(APP_EXE)
    }

    pub fn discord_exe(&self) -> PathBuf {
        self.discord_dir.join("Discord.exe")
    }

    pub fn update_exe(&self) -> PathBuf {
        self.discord_dir.join("Update.exe")
    }

    fn restore_target(&self, args: &str) -> PathBuf {
        let updater = self.update_exe();
        if is_updater_args(args) && updater.is_file() {
            updater
        } else {
            self.discord_exe()
        }
    }

    pub fn startup_key(&self) -> String {
        format!(r"{}\Microsoft\Windows\CurrentVersion\Run", self.registry_root)
    }

    pub fn url_key(&self) -> String {
        format!(r"{}\Classes\discord\shell\open\command", self.registry_root)
    }

    pub fn uninstall_key(&self) -> String {
        format!(
            r"{}\Microsoft\Windows\CurrentVersion\Uninstall\DiscordSunrise",
            self.registry_root
        )
    }

    fn what_opens(&self, exe: &Path, args: &str) -> Opens {
        let exe_text = exe.to_string_lossy().to_ascii_lowercase();
        let sunrise = self.app_exe().to_string_lossy().to_ascii_lowercase();
        if exe_text == sunrise {
            return if args.trim_start().starts_with("launch") {
                Opens::Sunrise
            } else {
                Opens::Other
            };
        }
        let discord_dir = self.discord_dir.to_string_lossy().to_ascii_lowercase();
        let Some(inner) = exe_text.strip_prefix(&format!(r"{discord_dir}\")) else {
            return Opens::Other;
        };
        let is_updater = inner == "update.exe" && args.to_ascii_lowercase().contains("discord.exe");
        if is_updater || inner.rsplit('\\').next() == Some("discord.exe") {
            Opens::Discord
        } else {
            Opens::Other
        }
    }

    fn registry_commands(&self) -> [(String, &'static str); 2] {
        [(self.startup_key(), STARTUP_VALUE), (self.url_key(), "")]
    }

    fn shortcuts(&self) -> Vec<(PathBuf, Shortcut)> {
        let mut paths = Vec::new();
        for dir in &self.shortcut_dirs {
            find_shortcuts(dir, SHORTCUT_FOLDER_DEPTH, &mut paths);
        }
        paths
            .into_iter()
            .filter_map(|path| read_shortcut(&path).ok().map(|shortcut| (path, shortcut)))
            .collect()
    }
}

fn find_shortcuts(dir: &Path, depth: usize, found: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for path in entries.flatten().map(|entry| entry.path()) {
        if path.is_dir() {
            if depth > 0 {
                find_shortcuts(&path, depth - 1, found);
            }
        } else if path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("lnk")) {
            found.push(path);
        }
    }
}

pub fn split_command(command: &str) -> Option<(PathBuf, &str)> {
    let command = command.trim();
    if let Some(rest) = command.strip_prefix('"') {
        let (exe, args) = rest.split_once('"')?;
        return Some((PathBuf::from(exe), args.trim()));
    }
    let end = command.to_ascii_lowercase().find(".exe")? + 4;
    Some((PathBuf::from(&command[..end]), command[end..].trim()))
}

fn sunrise_args(discord_args: &str) -> String {
    let discord_args = discord_args.trim();
    if discord_args.is_empty() {
        "launch".to_owned()
    } else {
        format!("launch -- {discord_args}")
    }
}

fn discord_args(sunrise_args: &str) -> &str {
    let args = sunrise_args.trim().strip_prefix("launch").unwrap_or_default().trim();
    args.strip_prefix("--").unwrap_or(args).trim()
}

fn is_updater_args(args: &str) -> bool {
    let lower = args.to_ascii_lowercase();
    lower.contains("--processstart") && lower.contains("discord.exe")
}

fn join_command(exe: &Path, args: &str) -> String {
    format!("\"{}\" {args}", exe.display()).trim_end().to_owned()
}

pub fn point_to_sunrise(places: &Places) -> Result<(), LauncherError> {
    let mut result = Ok(());
    let app = places.app_exe();
    for (path, shortcut) in places.shortcuts() {
        if places.what_opens(&shortcut.target, &shortcut.args) != Opens::Discord {
            continue;
        }
        let mut icon = shortcut.icon;
        if icon.is_empty() {
            icon = places.discord_exe().to_string_lossy().into_owned();
        }
        let saved = save_shortcut(
            &path,
            &Shortcut {
                target: app.clone(),
                args: sunrise_args(&shortcut.args),
                icon,
                icon_index: shortcut.icon_index,
            },
        );
        result = result.and(saved);
    }
    for (key, name) in places.registry_commands() {
        let Some(command) = registry::read_text(&key, name) else {
            continue;
        };
        let Some((exe, args)) = split_command(&command) else {
            continue;
        };
        if places.what_opens(&exe, args) == Opens::Discord {
            let command = join_command(&app, &sunrise_args(args));
            result = result.and(registry::write_text(&key, name, &command));
        }
    }
    result
}

pub fn point_to_discord(places: &Places) -> Result<(), LauncherError> {
    let mut result = Ok(());
    for (path, shortcut) in places.shortcuts() {
        if places.what_opens(&shortcut.target, &shortcut.args) != Opens::Sunrise {
            continue;
        }
        let restored_args = discord_args(&shortcut.args);
        let saved = save_shortcut(
            &path,
            &Shortcut {
                target: places.restore_target(restored_args),
                args: restored_args.to_owned(),
                ..shortcut
            },
        );
        result = result.and(saved);
    }
    for (key, name) in places.registry_commands() {
        let Some(command) = registry::read_text(&key, name) else {
            continue;
        };
        let Some((exe, args)) = split_command(&command) else {
            continue;
        };
        if places.what_opens(&exe, args) == Opens::Sunrise {
            let restored_args = discord_args(args);
            let target = places.restore_target(restored_args);
            let command = join_command(&target, restored_args);
            result = result.and(registry::write_text(&key, name, &command));
        }
    }
    result
}
