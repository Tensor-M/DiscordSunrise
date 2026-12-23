//! Plugins that are too slow to start. "Too slow" is an endless loop here, so that it does not
//! matter how busy the PC is.

use parking_lot::Mutex;
use std::sync::Arc;
use std::time::{Duration, Instant};
use sunrise_abi::StorageProvider;
use sunrise_core::{SunriseCoreSession, SunriseSessionConfig};
use sunrise_gpui::drawer::DrawerCommand;

static SESSION_LOCK: Mutex<()> = Mutex::new(());
const RETRY_AFTER: Duration = Duration::from_secs(11);

/// Hangs while "hang" is stored, at most as often as it says.
const SOURCE: &str = r#"globalThis.__sunrise_register({
    start(ctx) {
        const left = Number(ctx.storage.get("hang") || 0);
        if (left > 0) {
            ctx.storage.set("hang", String(left - 1));
            while (true) {}
        }
    }
});"#;

struct Setup {
    session: Arc<SunriseCoreSession>,
    dir: tempfile::TempDir,
}

impl Setup {
    fn new(hangs: &str) -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let manifest = serde_json::json!([{
            "id": "slow", "name": "Slow", "version": "1.0.0", "description": "Can hang",
            "permissions": ["STORAGE_KV"], "entry": "slow.js",
        }]);
        std::fs::write(dir.path().join("manifest.json"), manifest.to_string()).unwrap();
        std::fs::write(dir.path().join("slow.js"), SOURCE).unwrap();
        let config = SunriseSessionConfig::headless(dir.path().join("data"));
        let session = SunriseCoreSession::new(config).expect("core session");
        let setup = Self { session, dir };
        setup.hang(hangs);
        setup
    }

    fn hang(&self, times: &str) {
        self.session.bridge().kv_set("slow", "hang", times, None).unwrap();
    }

    fn load(&self) {
        self.session.load_plugins_from_dist(self.dir.path()).expect("load");
    }

    fn toggle(&self, enabled: bool) {
        self.session.apply_drawer_command(&DrawerCommand::TogglePlugin {
            plugin_id: "slow".to_owned(),
            enabled,
        });
    }

    /// Whether the plugin runs. The settings page has to say the same.
    fn is_running(&self) -> bool {
        let is_loaded = !self.session.runtime().js_host().loaded_plugin_ids().is_empty();
        let drawer = self.session.bridge().gpui().drawer.lock();
        assert_eq!(drawer.plugins.len(), 1);
        assert_eq!(drawer.plugins[0].enabled, is_loaded);
        is_loaded
    }

    fn is_saved_as_off(&self) -> bool {
        let saved = self.session.bridge().storage().configs.get("_sunrise_disabled_plugins");
        saved.unwrap().is_some_and(|ids| ids.contains("slow"))
    }
}

#[test]
fn a_plugin_that_was_too_slow_at_first_starts_by_itself_later() {
    let _guard = SESSION_LOCK.lock();
    let t = Setup::new("1");
    t.session.install_global_ui_callbacks();
    t.load();
    assert!(!t.is_running());
    let started = Instant::now();
    while t.session.runtime().js_host().loaded_plugin_ids().is_empty() {
        assert!(started.elapsed() < Duration::from_secs(120), "there is no second chance");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(t.session.wait_for_ui_jobs(Duration::from_secs(60)));
    assert!(t.is_running());
}

#[test]
fn turning_on_a_slow_plugin_does_not_turn_it_off_for_good() {
    let _guard = SESSION_LOCK.lock();
    let t = Setup::new("0");
    t.load();
    t.toggle(false);
    assert!(!t.is_running() && t.is_saved_as_off());

    t.hang("1");
    t.toggle(true);
    assert!(!t.is_running() && !t.is_saved_as_off());
    t.session.retry_slow_plugins(Instant::now());
    assert!(!t.is_running(), "that was too early");
    t.session.retry_slow_plugins(Instant::now() + RETRY_AFTER);
    assert!(t.is_running() && !t.is_saved_as_off());
}

#[test]
fn a_plugin_that_the_user_turned_off_meanwhile_stays_off() {
    let _guard = SESSION_LOCK.lock();
    let t = Setup::new("1");
    t.load();
    t.toggle(false);
    t.session.retry_slow_plugins(Instant::now() + RETRY_AFTER);
    assert!(!t.is_running() && t.is_saved_as_off());
}
