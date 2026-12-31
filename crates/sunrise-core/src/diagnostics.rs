//! The files from "Diagnostics Report" and "Diagnostics Report With Log". People post the first one
//! in public, so nothing personal may be in it: no names, no IDs, no folders, no messages and no
//! logins. Redaction cannot promise that for the log, so that is only in the second one.

use std::collections::HashSet;
use std::fmt::Write;
use std::path::{Path, PathBuf};

use regex::{NoExpand, Regex, RegexBuilder};
use sunrise_abi::{ShadowStoreReader, SunriseCaps};
use sunrise_data::MarketplaceClient;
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

pub(crate) fn save(session: &SunriseCoreSession, with_log: bool) -> std::io::Result<PathBuf> {
    let now = unsafe { GetLocalTime() };
    let log = with_log.then(|| read_end(&session.data_dir().join("logs").join("sunrise.log")));
    let text = Redaction::of_this_pc().apply(&report(session, log.as_deref()));
    let folder = if sunrise_abi::is_sandbox_isolated() {
        None
    } else {
        directories::UserDirs::new().and_then(|dirs| dirs.download_dir().map(Path::to_path_buf))
    };
    let folder = folder.unwrap_or_else(|| session.data_dir().join("logs"));
    let path = folder.join(file_name(now, with_log));
    std::fs::write(&path, text)?;
    Ok(path)
}

pub(crate) fn show_in_explorer(path: &Path) {
    let select = HSTRING::from(format!("/select,\"{}\"", path.display()));
    unsafe {
        ShellExecuteW(None, w!("open"), w!("explorer.exe"), &select, PCWSTR::null(), SW_SHOWNORMAL)
    };
}

pub(crate) fn open_folder(folder: &Path) {
    let folder = HSTRING::from(folder.as_os_str());
    unsafe { ShellExecuteW(None, w!("open"), &folder, PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL) };
}

fn file_name(now: SYSTEMTIME, with_log: bool) -> String {
    let name = if with_log { "sunrise-diagnostics-with-log" } else { "sunrise-diagnostics" };
    format!(
        "{name}-{}-{:02}-{:02}-{:02}{:02}{:02}.txt",
        now.wYear, now.wMonth, now.wDay, now.wHour, now.wMinute, now.wSecond
    )
}

fn read_end(path: &Path) -> String {
    let bytes = std::fs::read(path).unwrap_or_default();
    let start = bytes.len().saturating_sub(MAX_LOG_BYTES);
    String::from_utf8_lossy(&bytes[start..]).into_owned()
}

struct PluginNames {
    public: HashSet<String>,
    local: Vec<String>,
}

impl PluginNames {
    fn new(marketplace: &MarketplaceClient) -> Self {
        let index = marketplace.registry_url().and_then(|_| marketplace.cached_index_arc());
        let public = index.iter().flat_map(|index| &index.plugins).map(|plugin| plugin.id.clone());
        Self { public: public.collect(), local: Vec::new() }
    }

    fn describe(&mut self, plugin_id: &str, details: &str) -> String {
        if self.public.contains(plugin_id) {
            return format!("{plugin_id} {details}");
        }
        let known = self.local.iter().position(|id| id == plugin_id);
        let at = known.unwrap_or_else(|| {
            self.local.push(plugin_id.to_owned());
            self.local.len() - 1
        });
        format!("local plugin {}", at + 1)
    }
}

fn report(session: &SunriseCoreSession, log: Option<&str>) -> String {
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
    let mut names = PluginNames::new(session.marketplace());

    section("Versions", vec![
        format!("Sunrise {VERSION}"),
        format!("Discord {}", session.build_version()),
        format!("start: {:?}", session.boot_stage()),
        format!("turned off after a crash: {:?}", locators.crashed_hooks()),
        format!("changed in this Discord: {:?}", locators.hook_problems),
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
    let additions = gpui.mutations.overview();
    drawing.extend(additions.iter().map(|(rule, counts)| {
        let place = format!("{} in {}", rule.rule_id, rule.selector.canonical_text());
        format!("  {}: {counts}", names.describe(&rule.plugin_id, &place))
    }));
    drawing.push("room:".to_owned());
    drawing.extend(narrow::overview().into_iter().filter_map(|(plugin, rule_id, room)| {
        additions
            .iter()
            .find(|(rule, _)| rule.plugin_id == plugin && rule.rule_id == rule_id)?;
        Some(format!("  {}: {room}", names.describe(&plugin, &rule_id)))
    }));
    drawing.push("rows:".to_owned());
    drawing.extend(decorate::global_decorations().overview().into_iter().map(
        |(plugin, prefix, seen, drawn)| {
            format!("  {}: {seen} seen, {drawn} drawn", names.describe(&plugin, &prefix))
        },
    ));
    drawing.extend(gpui.chatbar.list_buttons().into_iter().map(|button| {
        format!("  chat bar: {} {:?}", names.describe(&button.plugin_id, &button.id), button.anchor)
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
            let name = names.describe(id, &plugin.manifest.version);
            format!("{name}: on {}, running {is_running}", plugin.enabled)
        })
        .collect();
    plugins.push(format!("themes on: {}", drawer.themes.iter().filter(|theme| theme.enabled).count()));
    drop(drawer);
    section("Plugins", plugins);

    if let Some(log) = log {
        section("Log (can contain private details, read it before you share this)", log_lines(log));
    }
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
    use sunrise_abi::{PluginManifest, PluginPermission};
    use sunrise_gpui::chatbar::ChatbarButtonSpec;
    use sunrise_gpui::dom_mutations::{ElementSelector, GuiMutationOp, GuiMutationRule};
    use sunrise_gpui::drawer::{DrawerPluginEntry, DrawerThemeEntry};

    use super::*;
    use crate::session::SunriseSessionConfig;

    const LOG: &str = "2026-12-24T11:00:00Z  INFO sunrise entrypoint bootstrap started version=\"0.3.1\"\n\
                       2026-12-24T11:00:01Z  INFO loaded js plugins dir=D:\\PrivateProject\\plugins";

    fn session_with_plugins(dir: &Path, registry_url: Option<&str>) -> std::sync::Arc<SunriseCoreSession> {
        let mut config = SunriseSessionConfig::headless(dir);
        config.marketplace_dir =
            Some(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../marketplace-all"));
        config.registry_url = registry_url.map(str::to_owned);
        let session = SunriseCoreSession::new(config).unwrap();
        let gpui = session.bridge().gpui();
        for (id, version) in [("quick-reply", "1.0.0"), ("private-project", "private-version")] {
            gpui.drawer.lock().plugins.push(DrawerPluginEntry {
                manifest: PluginManifest {
                    id: id.to_owned(),
                    name: id.to_owned(),
                    version: version.to_owned(),
                    description: String::new(),
                    authors: Vec::new(),
                    entry: String::new(),
                    builtin: false,
                    is_wasm: false,
                    permissions: PluginPermission::empty(),
                    subscribed_events: Vec::new(),
                },
                enabled: true,
                settings_defs: Vec::new(),
                settings_values: Default::default(),
            });
            gpui.mutations
                .register_rule(GuiMutationRule {
                    rule_id: format!("{id}:hide:0"),
                    plugin_id: id.to_owned(),
                    selector: ElementSelector::parse(&format!("#{id}-place")),
                    op: GuiMutationOp::Hide,
                    priority: 0,
                    enabled: true,
                })
                .unwrap();
            let button = format!("{id}-button");
            gpui.chatbar.upsert_button(ChatbarButtonSpec::custom_svg(button, id, "", "", None, false, None));
        }
        gpui.drawer.lock().themes.push(DrawerThemeEntry {
            id: "private-theme".to_owned(),
            name: "private-theme".to_owned(),
            author: None,
            description: None,
            enabled: true,
            is_legacy: false,
            diagnostics: Vec::new(),
        });
        session
    }

    #[test]
    fn only_plugins_from_the_marketplace_are_named() {
        let tmp = tempfile::tempdir().unwrap();
        let session = session_with_plugins(tmp.path(), Some(sunrise_data::CATALOG_URL));
        let text = report(&session, None);
        assert!(!text.to_lowercase().contains("private"), "{text}");
        for line in [
            "quick-reply 1.0.0: on true, running false",
            "local plugin 1: on true, running false",
            "  quick-reply quick-reply:hide:0 in #quick-reply-place: never asked for",
            "  local plugin 1: never asked for",
            "  chat bar: quick-reply quick-reply-button LeftOfGift",
            "  chat bar: local plugin 1 LeftOfGift",
            "themes on: 1",
        ] {
            assert!(text.lines().any(|shown| shown == line), "{line:?} is not in {text}");
        }
    }

    #[test]
    fn plugins_from_a_marketplace_on_this_pc_are_not_named() {
        let tmp = tempfile::tempdir().unwrap();
        let text = report(&session_with_plugins(tmp.path(), None), None);
        assert!(!text.contains("quick-reply"), "{text}");
        assert!(text.contains("\nlocal plugin 2: on true"), "{text}");
    }

    #[test]
    fn the_log_is_only_in_the_file_when_asked_for() {
        let tmp = tempfile::tempdir().unwrap();
        let session = session_with_plugins(tmp.path(), None);
        assert!(!report(&session, None).contains("== Log"));
        let text = report(&session, Some(LOG));
        assert!(text.contains("== Log (can contain private details"), "{text}");
        assert!(text.contains(r"dir=D:\PrivateProject\plugins"), "{text}");
    }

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
