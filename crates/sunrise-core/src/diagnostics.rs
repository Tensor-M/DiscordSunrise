//! The file from "Produce Diagnostics Log". People send it to others, so nothing personal may be
//! in it: no names, no IDs, no messages and no logins.

use std::fmt::Write;
use std::path::{Path, PathBuf};

use regex::{NoExpand, Regex, RegexBuilder};
use sunrise_abi::{ShadowStoreReader, SunriseCaps};
use sunrise_gpui::{decorate, live_overlay, narrow, node_tree, share_activity, wndproc, zoom};
use windows::Win32::Foundation::SYSTEMTIME;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CMONITORS, SW_SHOWNORMAL};
use windows::core::{HSTRING, PCWSTR, w};

use crate::session::SunriseCoreSession;

pub(crate) const VERSION: &str = env!("CARGO_PKG_VERSION");
/// Set for what a plugin wrote itself. That can be a message, so it stays out of the file.
pub(crate) const PLUGIN_TEXT: &str = " said_by=";
pub(crate) const SESSION_START: &str = "sunrise entrypoint bootstrap started";
const MAX_LOG_LINES: usize = 500;
const MAX_LOG_BYTES: usize = 4 * 1024 * 1024;

pub(crate) fn save(session: &SunriseCoreSession) -> std::io::Result<PathBuf> {
    let now = unsafe { GetLocalTime() };
    let log = read_end(&session.data_dir().join("logs").join("sunrise.log"));
    let text = Redaction::of_this_pc().apply(&report(session, &log));
    let folder = if sunrise_abi::is_sandbox_isolated() {
        None
    } else {
        directories::UserDirs::new().and_then(|dirs| dirs.download_dir().map(Path::to_path_buf))
    };
    let folder = folder.unwrap_or_else(|| session.data_dir().join("logs"));
    let path = folder.join(file_name(now));
    std::fs::write(&path, text)?;
    Ok(path)
}

pub(crate) fn show_in_explorer(path: &Path) {
    let select = HSTRING::from(format!("/select,\"{}\"", path.display()));
    unsafe {
        ShellExecuteW(None, w!("open"), w!("explorer.exe"), &select, PCWSTR::null(), SW_SHOWNORMAL)
    };
}

fn file_name(now: SYSTEMTIME) -> String {
    format!(
        "sunrise-diagnostics-{}-{:02}-{:02}-{:02}{:02}{:02}.txt",
        now.wYear, now.wMonth, now.wDay, now.wHour, now.wMinute, now.wSecond
    )
}

fn read_end(path: &Path) -> String {
    let bytes = std::fs::read(path).unwrap_or_default();
    let start = bytes.len().saturating_sub(MAX_LOG_BYTES);
    String::from_utf8_lossy(&bytes[start..]).into_owned()
}

fn report(session: &SunriseCoreSession, log: &str) -> String {
    let mut out = String::new();
    let mut section = |title: &str, lines: Vec<String>| {
        let _ = writeln!(out, "== {title}");
        for line in lines {
            let _ = writeln!(out, "{line}");
        }
        out.push('\n');
    };
    let gpui = session.bridge().gpui();
    let locators = gpui.locators.read().clone();
    let missing_caps = (SunriseCaps::all_verified() - locators.caps()).names();

    section("Versions", vec![
        format!("Sunrise {VERSION}"),
        format!("Discord {}", session.build_version()),
        format!("start: {:?}", session.boot_stage()),
        format!("turned off after a crash: {:?}", locators.quarantined_hooks),
        format!("not found in this Discord: {missing_caps:?}"),
        format!(
            "missing places: {:?} {:?} {:?}",
            locators.missing_rvas(),
            locators.missing_globals(),
            locators.missing_offsets()
        ),
    ]);

    let mut window = vec![
        format!("Discord's zoom: {:.0}%", zoom::last_zoom() * 100.0),
        format!("monitors: {}", unsafe { GetSystemMetrics(SM_CMONITORS) }),
    ];
    match wndproc::subclassed_hwnd() {
        Some(hwnd) => {
            let (width, height, scale) = live_overlay::query_hwnd_metrics(hwnd);
            window.push(format!("size: {width}x{height}, Windows scale: {:.0}%", scale * 100.0));
        }
        None => window.push("Sunrise does not know the window".to_owned()),
    }
    section("Window", window);

    let (nodes, ns_per_node) = node_tree::node_cost();
    let mut drawing = vec![
        format!("can draw: {}", node_tree::can_draw_on_nodes()),
        format!("nodes: {nodes}, {ns_per_node} ns each"),
        "additions:".to_owned(),
    ];
    drawing.extend(gpui.mutations.overview().into_iter().map(|line| format!("  {line}")));
    drawing.push("room:".to_owned());
    drawing.extend(narrow::overview().into_iter().map(|line| format!("  {line}")));
    drawing.push("rows:".to_owned());
    drawing.extend(decorate::global_decorations().overview().into_iter().map(
        |(plugin, prefix, seen, drawn)| format!("  {plugin} {prefix}: {seen} seen, {drawn} drawn"),
    ));
    drawing.extend(gpui.chatbar.list_buttons().into_iter().map(|button| {
        format!("  chat bar: {} {:?}", button.id, button.anchor)
    }));
    section("Drawing", drawing);

    let store = session.bridge().shadow_store();
    section("Account", vec![
        format!("user known: {}", store.current_user_id().is_some()),
        format!("shares activity: {:?}", share_activity::shows_activity()),
        format!("presences known: {}", store.list_presences().len()),
        format!("relationships known: {}", store.get_relationships().len()),
    ]);

    let running = session.runtime().js_host().loaded_plugin_ids();
    let drawer = gpui.drawer.lock();
    let mut plugins: Vec<String> = drawer
        .plugins
        .iter()
        .map(|plugin| {
            let id = &plugin.manifest.id;
            let is_running = running.contains(id);
            format!("{id} {}: on {}, running {is_running}", plugin.manifest.version, plugin.enabled)
        })
        .collect();
    plugins.extend(
        drawer.themes.iter().filter(|theme| theme.enabled).map(|theme| format!("theme {}", theme.id)),
    );
    drop(drawer);
    section("Plugins", plugins);

    section("Log", log_lines(log));
    out
}

/// A line in the log is always one record, or the rest of it could not be left out.
pub(crate) fn in_one_line(text: &str) -> String {
    text.replace(['\r', '\n'], " ")
}

/// Only starts of Sunrise that marked what comes from plugins.
fn log_lines(log: &str) -> Vec<String> {
    let mut is_marked = false;
    let mut lines: Vec<String> = Vec::new();
    for line in log.lines() {
        if line.contains(SESSION_START) {
            is_marked = line.contains(" version=");
        }
        let has_time = line.as_bytes().get(..5).is_some_and(|start| {
            start[..4].iter().all(u8::is_ascii_digit) && start[4] == b'-'
        });
        if !is_marked || !has_time {
            // The rest of a text with several lines. Who said it comes last.
            if is_marked && line.contains(PLUGIN_TEXT) {
                lines.pop();
            }
            continue;
        }
        if !line.contains(PLUGIN_TEXT) {
            let without_arguments = line.split(" cmd=").next().unwrap_or(line);
            lines.push(without_arguments.to_owned());
        }
    }
    lines.split_off(lines.len().saturating_sub(MAX_LOG_LINES))
}

struct Redaction(Vec<(Regex, &'static str)>);

impl Redaction {
    fn of_this_pc() -> Self {
        let value = |name: &str| std::env::var(name).ok();
        Self::new(value("USERPROFILE"), [value("USERNAME"), value("COMPUTERNAME")])
    }

    fn new(home: Option<String>, names: [Option<String>; 2]) -> Self {
        let mut rules = Vec::new();
        let mut add = |pattern: &str, shown| {
            let regex = RegexBuilder::new(pattern).case_insensitive(true).build();
            rules.extend(regex.ok().map(|regex| (regex, shown)));
        };
        if let Some(home) = home.filter(|home| home.len() > 3) {
            let parts: Vec<String> = home.split(['\\', '/']).map(regex::escape).collect();
            add(&parts.join(r"[\\/]+"), "%USERPROFILE%");
        }
        add(r"[A-Z]:[\\/]+Users[\\/]+[^\\/\s]+", "%USERPROFILE%");
        for name in names.into_iter().flatten().filter(|name| !name.trim().is_empty()) {
            add(&format!(r"\b{}\b", regex::escape(&name)), "(name)");
        }
        add(r"[\w.+-]+@[\w-]+\.[\w.-]+", "(email)");
        add(r"[\w-]{20,}\.[\w-]{5,}\.[\w-]{20,}", "(secret)");
        add(r"\b(token|authorization|password|api[_-]?key)(\W{1,4})[^\s,]+", "(secret)");
        add(r"\d{15,}", "(id)");
        Self(rules)
    }

    fn apply(&self, text: &str) -> String {
        self.0.iter().fold(text.to_owned(), |text, (regex, shown)| {
            regex.replace_all(&text, NoExpand(shown)).into_owned()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_personal_is_left() {
        let redaction = Redaction::new(
            Some(r"C:\Users\Jane Doe".to_owned()),
            [Some("Jane Doe".to_owned()), Some("JANE-PC".to_owned())],
        );
        let text = redaction.apply(
            "dir=C:\\Users\\Jane Doe\\AppData dir=\"c:\\\\users\\\\jane doe\\\\x\" D:/Users/other/y \
             on jane-pc by JANE DOE, jane@example.com /channels/100000000000000001/messages \
             MTAwMDAwMDAwMDAwMDAwMDAx.GabcdE.abcdefghijklmnopqrstuvwxyz0123 token=abc zoom 75%",
        );
        assert_eq!(
            text,
            "dir=%USERPROFILE%\\AppData dir=\"%USERPROFILE%\\\\x\" %USERPROFILE%/y \
             on (name) by (name), (email) /channels/(id)/messages \
             (secret) (secret) zoom 75%"
        );
    }

    #[test]
    fn what_plugins_wrote_stays_out() {
        let log = format!(
            "2026-12-24T10:00:00Z  INFO {SESSION_START} pid=1\n\
             2026-12-24T10:00:01Z  INFO an old message plugin=translate level=Info\n\
             2026-12-24T11:00:00Z  INFO {SESSION_START} version=\"0.3.1\"\n\
             2026-12-24T11:00:01Z  INFO good morning said_by=translate level=Info\n\
             2026-12-24T11:00:02Z  INFO first line\nsecond line\nthird line said_by=x\n\
             2026-12-24T11:00:03Z  INFO started app=a.exe cmd=\"a.exe --secret\"\n\
             2026-12-24T11:00:04Z  WARN failed to start plugin=x error=oops"
        );
        let lines = log_lines(&log);
        let kept: Vec<&str> = lines.iter().map(|line| line[27..].trim_start()).collect();
        assert_eq!(
            kept,
            [
                format!("{SESSION_START} version=\"0.3.1\"").as_str(),
                "started app=a.exe",
                "failed to start plugin=x error=oops",
            ]
        );
    }
}
