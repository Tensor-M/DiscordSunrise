use std::sync::Arc;
use std::time::Duration;
use sunrise_abi::{AccountActions, MarkAllRead, StorageProvider};
use sunrise_core::{SunriseCoreSession, SunriseSessionConfig};
use sunrise_gpui::title_bar_buttons::click_title_bar_button;

/// Every plugin counts its handlers from 1000, so both have the same ones.
const SOURCE: &str = r#"globalThis.__sunrise_register({
    start(ctx) {
        ctx.gui.addTitleBarButton(JSON.stringify({ button_id: "a", handler_id: 1000 }));
        ctx.slots.onEvent(1000, (event) => ctx.storage.set("event", String(event)));
    }
});"#;

fn load_two_plugins(dir: &tempfile::TempDir) -> Arc<SunriseCoreSession> {
    let manifest = ["first", "second"].map(|id| {
        std::fs::write(dir.path().join(format!("{id}.js")), SOURCE).unwrap();
        serde_json::json!({
            "id": id, "name": id, "version": "1.0.0", "description": "Has a button",
            "permissions": ["STORAGE_KV", "UI_SLOTS"], "entry": format!("{id}.js"),
        })
    });
    std::fs::write(dir.path().join("manifest.json"), serde_json::json!(manifest).to_string()).unwrap();
    let config = SunriseSessionConfig::headless(dir.path().join("data"));
    let session = SunriseCoreSession::new(config).expect("core session");
    session.load_plugins_from_dist(dir.path()).expect("load");
    session.install_global_ui_callbacks();
    session
}

#[test]
fn a_click_goes_to_the_plugin_of_the_button() {
    let dir = tempfile::tempdir().expect("tempdir");
    let session = load_two_plugins(&dir);
    let event = |id: &str| session.bridge().kv_get(id, "event").unwrap();

    assert!(click_title_bar_button("first", "a"));
    assert!(session.wait_for_ui_jobs(Duration::from_secs(30)));
    assert_eq!((event("first").as_deref(), event("second")), (Some("\"Click\""), None));

    assert!(click_title_bar_button("second", "a"));
    assert!(session.wait_for_ui_jobs(Duration::from_secs(30)));
    assert_eq!(event("second").as_deref(), Some("\"Click\""));
    assert!(!click_title_bar_button("second", "b"));
}

#[test]
fn not_knowing_any_server_is_not_the_same_as_nothing_unread() {
    let dir = tempfile::tempdir().expect("tempdir");
    let session = load_two_plugins(&dir);
    let problem = || {
        let request = MarkAllRead {
            plugin_id: "first".to_owned(),
            dms: true,
            muted_servers: true,
            handler_id: 1000,
        };
        session.bridge().mark_all_read(request).unwrap_err().to_string()
    };
    assert!(problem().contains("does not know your servers"), "{}", problem());
    let ready = r#"{ "private_channels": [{ "id": "30", "type": 1 }] }"#;
    session.bridge().shadow_store().ingest_event("READY", ready).unwrap();
    // There is no Discord in a test.
    assert!(problem().contains("cannot mark everything"), "{}", problem());
}
