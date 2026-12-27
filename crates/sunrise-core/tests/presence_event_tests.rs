use parking_lot::Mutex;
use serde_json::json;
use std::sync::Arc;
use sunrise_abi::{
    GatewayEvent, OwnedUiEvent, PluginManifest, PluginPermission, PresenceFeed, StorageProvider,
    UiEvent,
};
use sunrise_core::{SunriseCoreSession, SunriseSessionConfig};
use sunrise_gpui::interaction::register_owned_ui_event_sink;

const PLUGIN_ID: &str = "presence-click-guard";
const WATCHER_HANDLER_ID: u32 = 4242;

const PLUGIN_SOURCE: &str = r#"
globalThis.__sunrise_register({
    start(ctx) {
        ctx.slots.onEvent(4242, (event) => {
            ctx.storage.set("last_event", String(event));
            try {
                ctx.host.account.setShowActivity(true);
                ctx.storage.set("activity_result", "allowed");
            } catch (error) {
                ctx.storage.set("activity_result", String(error));
            }
        });
    }
});
"#;

#[test]
fn presence_update_emits_non_click_event_and_does_not_arm_click_pass() {
    let data_dir = tempfile::tempdir().expect("tempdir");
    let session = SunriseCoreSession::new(SunriseSessionConfig::headless(data_dir.path()))
        .expect("headless core session");

    let manifest = PluginManifest {
        id: PLUGIN_ID.to_owned(),
        name: "Presence Click Guard".to_owned(),
        version: "1.0.0".to_owned(),
        description: "Tests that presence updates cannot arm ClickPass".to_owned(),
        authors: vec!["Sunrise".to_owned()],
        entry: "presence_click_guard.js".to_owned(),
        builtin: true,
        is_wasm: false,
        permissions: PluginPermission::STORE_READ
            | PluginPermission::ACCOUNT_ACTIONS
            | PluginPermission::STORAGE_KV
            | PluginPermission::UI_SLOTS,
        subscribed_events: Vec::new(),
    };
    session
        .runtime()
        .load_js_plugin(manifest, PLUGIN_SOURCE, "presence_click_guard.js")
        .expect("load plugin");

    let captured: Arc<Mutex<Vec<OwnedUiEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let sink_captured = captured.clone();
    register_owned_ui_event_sink(move |event| {
        if event.plugin_id == PLUGIN_ID && event.handler_id == WATCHER_HANDLER_ID {
            sink_captured.lock().push(event);
        }
    });

    session
        .bridge()
        .watch_presences(PLUGIN_ID, WATCHER_HANDLER_ID)
        .expect("watch_presences");

    session.process_gateway_event(&GatewayEvent {
        name: "PRESENCE_UPDATE".to_owned(),
        domain_id: 0,
        payload_json: json!({
            "user": { "id": "3003" },
            "status": "online",
            "client_status": { "desktop": "online" }
        })
        .to_string(),
        seq: None,
        synthetic: true,
    });

    let events = captured.lock().clone();
    assert_eq!(events.len(), 1, "expected one presence notification event");
    let emitted = &events[0];
    assert!(
        !matches!(emitted.event, UiEvent::Click | UiEvent::Toggle(_)),
        "presence notification must not emit Click or Toggle, got {:?}",
        emitted.event
    );
    assert_eq!(emitted.event, UiEvent::Input(String::new()));

    session
        .runtime()
        .js_host()
        .dispatch_ui_event(&emitted.plugin_id, emitted.handler_id, &emitted.event)
        .expect("dispatch presence ui event");

    let result = session
        .bridge()
        .kv_get(PLUGIN_ID, "activity_result")
        .expect("kv_get")
        .unwrap_or_default();
    assert!(
        result.contains("once for each click"),
        "expected account.setShowActivity to be rejected without a click, got: {result}"
    );

    // Control check: a genuine UiEvent::Click passes the click-pass check (even if the headless
    // host has no Discord account action hook installed).
    session
        .runtime()
        .js_host()
        .dispatch_ui_event(PLUGIN_ID, WATCHER_HANDLER_ID, &UiEvent::Click)
        .expect("dispatch genuine click event");

    let click_result = session
        .bridge()
        .kv_get(PLUGIN_ID, "activity_result")
        .expect("kv_get")
        .unwrap_or_default();
    assert!(
        !click_result.contains("once for each click"),
        "genuine click should pass check_click, got: {click_result}"
    );
}
