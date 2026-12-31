use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use sunrise_abi::{CompiledStylesheet, LayerOrder, StylesheetRegistry, ThemeImportDiagnostic};
use sunrise_css::{WatchSource, parse_stylesheet};
use sunrise_gpui::fonts::ThemeFonts;
use sunrise_gpui::theme_colors::{are_theme_colors_found, hard_to_read, unknown_colors};

use super::{CONFIG_ENABLED_THEMES, SunriseCoreSession};

pub(super) const QUICK_CSS: &str = "quick-css.user";
const WAIT_FOR_SAVE: Duration = Duration::from_millis(100);
const INCLUDED: [(&str, &str); 3] = [
    ("midnight.sunrise.css", include_str!("../../../../plugins/themes/midnight.sunrise.css")),
    ("minimal.sunrise.css", include_str!("../../../../plugins/themes/minimal.sunrise.css")),
    ("slate.sunrise.css", include_str!("../../../../plugins/themes/slate.sunrise.css")),
];
const NOT_COLORS: [&str; 14] = [
    "--font-primary",
    "--font-display",
    "--font-code",
    "--font-headline",
    "--app-bg",
    "--wallpaper-url",
    "--wallpaper-opacity",
    "--wallpaper-blur",
    "--wallpaper-animated",
    "--background-image",
    "--background-opacity",
    "--background-blur",
    "--backdrop-blur",
    "--bg-image",
];

pub(super) fn theme_id(file: &Path) -> String {
    let name = file.file_name().and_then(|name| name.to_str()).unwrap_or("theme.css");
    name.trim_end_matches(".sunrise.css")
        .trim_end_matches(".theme.css")
        .trim_end_matches(".css")
        .to_owned()
}

pub(super) fn css_files(folder: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(folder)?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|end| end.eq_ignore_ascii_case("css")))
        .collect();
    files.sort();
    Ok(files)
}

pub(super) fn read_css(file: &Path) -> std::io::Result<String> {
    let bytes = sunrise_css::read_stylesheet_bytes(file)?;
    Ok(String::from_utf8_lossy(&bytes).trim_start_matches('\u{feff}').to_owned())
}

impl SunriseCoreSession {
    pub fn themes_folder(&self) -> PathBuf {
        self.data_dir().join("themes")
    }

    pub fn use_themes(self: &Arc<Self>) -> usize {
        let own = self.themes_folder();
        if let Err(err) = std::fs::create_dir_all(&own) {
            tracing::warn!(error = %err, folder = %own.display(), "could not make the themes folder");
        }
        let count = self.read_themes_again();
        let session = Arc::downgrade(self);
        let watcher = sunrise_css::watch_folder(&own, WAIT_FOR_SAVE, move || {
            if let Some(session) = session.upgrade() {
                session.read_themes_again();
            }
        });
        match watcher {
            Ok(watcher) => *self.themes_watcher.lock() = Some(watcher),
            Err(err) => tracing::warn!(error = %err, "changed themes only show after a restart"),
        }
        count
    }

    pub(super) fn quick_css_file(&self) -> PathBuf {
        self.data_dir().join("quick.sunrise.css")
    }

    pub fn use_quick_css(&self) -> bool {
        let path = self.quick_css_file();
        let Ok(css) = read_css(&path) else {
            return false;
        };
        self.bridge.gpui().drawer.lock().quick_css = css;
        if self.keeps_plugins_off() {
            return false;
        }
        let file = WatchSource {
            id: QUICK_CSS.to_owned(),
            path,
            layer: LayerOrder::User,
            is_legacy_theme: false,
            alias_map: None,
        };
        self.start_stylesheet_watcher(vec![file], Duration::from_millis(25)).is_ok()
    }

    fn read_themes_again(&self) -> usize {
        let own = css_files(&self.themes_folder()).unwrap_or_default();
        let own: BTreeMap<String, PathBuf> =
            own.into_iter().map(|file| (theme_id(&file), file)).collect();
        let included: BTreeMap<String, (&Path, &str)> = INCLUDED
            .iter()
            .map(|&(file, css)| (theme_id(Path::new(file)), (Path::new(file), css)))
            .filter(|(id, _)| !own.contains_key(id))
            .collect();
        for theme in self.loaded_themes() {
            if !own.contains_key(&theme.id) && !included.contains_key(&theme.id) {
                self.forget_theme(&theme.id);
            }
        }
        let turned_on = self.load_string_set_config(CONFIG_ENABLED_THEMES);
        for (id, (file, css)) in &included {
            if let Err(err) = self.load_theme(file, css, turned_on.contains(id)) {
                tracing::warn!(error = %err, theme = %id, "could not load a theme");
            }
        }
        for (id, file) in &own {
            if let Err(err) = self.load_theme_file_inner(file, turned_on.contains(id)) {
                tracing::warn!(error = %err, file = %file.display(), "could not read a theme");
            }
        }
        self.sync_native_settings_snapshot();
        own.len() + included.len()
    }

    fn forget_theme(&self, id: &str) {
        let _ = self.bridge.remove_stylesheet(id);
        self.bridge.gpui().drawer.lock().themes.retain(|theme| theme.id != id);
        self.loaded_themes.write().retain(|theme| theme.id != id);
    }
}

pub(super) fn note_text(note: &ThemeImportDiagnostic) -> String {
    match note.line {
        0 => note.message.clone(),
        line => format!("Line {line}: {}", note.message),
    }
}

pub(super) fn notes_on(source: &str, sheet: &CompiledStylesheet) -> Vec<ThemeImportDiagnostic> {
    let ast = parse_stylesheet(source);
    let mut notes = sheet.diagnostics.clone();
    let note = |line: usize, message: String| ThemeImportDiagnostic {
        line,
        severity: "warning".to_owned(),
        message,
    };
    let known: Vec<usize> = notes.iter().map(|note| note.line).collect();
    let unused = sunrise_css::what_does_nothing(&ast, &sheet.tokens);
    notes.extend(unused.into_iter().filter(|note| !known.contains(&note.line)));

    let variables = sunrise_css::page_variables(&ast);
    let unknown = unknown_colors(variables.iter().map(|variable| variable.name.as_str()));
    let colors = variables.iter().filter(|variable| {
        are_theme_colors_found() && !NOT_COLORS.contains(&variable.name.as_str())
    });
    for variable in colors {
        let name = variable.name.as_str();
        if unknown.contains(&name) {
            if !sunrise_css::is_variable_used(&ast, name) {
                notes.push(note(variable.line, format!("Discord has no color called {name}")));
            }
        } else if sheet.tokens.get(name).is_some_and(|value| {
            sunrise_css::parse_rgba(value, &BTreeMap::new()).is_none()
        }) {
            notes.push(note(variable.line, format!("\"{}\" is not a color", variable.value)));
        }
    }

    let written = |discord_name: &str| {
        variables.iter().find(|variable| {
            let name = variable.name.trim_start_matches("--").to_ascii_lowercase();
            name == discord_name || sunrise_css::discord_colors_for(&name).contains(&discord_name)
        })
    };
    for (text, background, _) in hard_to_read(sheet) {
        if let (Some(text), Some(background)) = (written(text), written(background)) {
            let message = format!("{} is hard to read on {}", text.name, background.name);
            notes.push(note(text.line, message));
        }
    }
    if sheet.wallpaper.is_some() {
        notes.push(note(0, "Wallpapers do not work yet".to_owned()));
    }
    for font in ThemeFonts::of(sheet).missing() {
        notes.push(note(0, format!("The font {font} is not installed")));
    }
    notes.sort_by_key(|note| note.line);
    notes.dedup();
    notes
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::SunriseSessionConfig;
    use std::time::Instant;
    use sunrise_abi::BootStage;
    use sunrise_gpui::drawer::DrawerCommand;
    use sunrise_gpui::theme_colors::ThemeColors;

    fn wait_for(what: &str, is_done: impl Fn() -> bool) {
        let started = Instant::now();
        while !is_done() {
            assert!(started.elapsed() < Duration::from_secs(20), "{what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn typed_css_is_there_after_a_restart() {
        let tmp = tempfile::tempdir().unwrap();
        let start = || SunriseCoreSession::new(SunriseSessionConfig::headless(tmp.path())).unwrap();
        let color = |session: &SunriseCoreSession| {
            let gpui = session.bridge().gpui();
            let colors = ThemeColors::of(gpui.scope_tree.read().merged_stylesheet());
            colors.dark.get("bg-primary").map(|color| color[0])
        };
        let css = ":root { --bg-primary: #445566; }".to_owned();
        let session = start();
        assert!(!session.use_quick_css());
        session.apply_drawer_command(&DrawerCommand::ApplyQuickCss { css: css.clone() });
        assert_eq!(color(&session), Some(0x44));
        drop(session);

        let after_crash = SunriseSessionConfig {
            boot_stage: BootStage::PartialSafeMode,
            ..SunriseSessionConfig::headless(tmp.path())
        };
        let session = SunriseCoreSession::new(after_crash).unwrap();
        assert!(!session.use_quick_css());
        assert_eq!(color(&session), None);
        assert_eq!(session.bridge().gpui().drawer.lock().quick_css, css);
        drop(session);

        let session = start();
        assert_eq!(color(&session), None);
        assert!(session.use_quick_css());
        assert_eq!(color(&session), Some(0x44));
        assert_eq!(session.bridge().gpui().drawer.lock().quick_css, css);
        session.apply_drawer_command(&DrawerCommand::ApplyQuickCss { css: String::new() });
        assert_eq!(color(&session), None);
    }

    #[test]
    fn themes_follow_their_files() {
        let tmp = tempfile::tempdir().unwrap();
        let session = SunriseCoreSession::new(SunriseSessionConfig::headless(tmp.path())).unwrap();
        assert_eq!(session.use_themes(), INCLUDED.len());

        let color = || {
            let gpui = session.bridge().gpui();
            let colors = ThemeColors::of(gpui.scope_tree.read().merged_stylesheet());
            colors.dark.get("background-primary").map(|color| color[0])
        };
        let names = || -> Vec<String> {
            session.loaded_themes().into_iter().map(|theme| theme.name).collect()
        };
        assert_eq!((names().len(), color()), (INCLUDED.len(), None));
        let turn = |theme_id: &str, enabled: bool| {
            let theme_id = theme_id.to_owned();
            session.apply_drawer_command(&DrawerCommand::ToggleTheme { theme_id, enabled });
        };
        turn("slate", true);
        let slate = color();
        assert!(slate.is_some());

        let own = session.themes_folder().join("slate.css");
        std::fs::write(&own, "\u{feff}/** @name Own */ :root { --background-primary: #222222; }").unwrap();
        wait_for("an own file wins over the included one", || color() == Some(0x22));
        assert!(names().contains(&"Own".to_owned()) && names().len() == INCLUDED.len());
        std::fs::write(&own, ":root { --background-primary: #333333; }\n#rail { order: 1; }").unwrap();
        wait_for("an edit shows", || color() == Some(0x33));
        wait_for("so do its mistakes", || {
            let themes = session.loaded_themes();
            themes.iter().flat_map(|theme| &theme.diagnostics).map(note_text).collect::<Vec<_>>()
                == ["Line 2: \"order: 1\" does nothing"]
        });
        std::fs::remove_file(&own).unwrap();
        wait_for("the included one is back", || color() == slate);
        turn("slate", false);
        assert_eq!(color(), None);
    }

    #[test]
    fn read_css_rejects_oversized_files_and_strips_bom() {
        let tmp = tempfile::tempdir().unwrap();
        let valid = tmp.path().join("bom.css");
        std::fs::write(&valid, "\u{feff}:root { --bg: #111111; }").unwrap();
        assert_eq!(read_css(&valid).unwrap(), ":root { --bg: #111111; }");

        let oversized = tmp.path().join("oversized.css");
        let f = std::fs::File::create(&oversized).unwrap();
        f.set_len((sunrise_css::MAX_STYLESHEET_BYTES as u64) + 1).unwrap();
        drop(f);
        let err = read_css(&oversized).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    }
}
