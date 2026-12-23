//! What a plugin that listens to everything sees when Discord logs in.

use serde_json::json;
use sunrise_abi::{GatewayEvent, PluginManifest, PluginPermission, StorageProvider};
use sunrise_core::{SunriseCoreSession, SunriseSessionConfig};

const PLUGIN: &str = r#"globalThis.__sunrise_register({
    start(ctx) {
        ctx.gateway.on("*", (event) => {
            const { name, payload_json } = JSON.parse(event);
            const known = [ctx.store.currentUserId() ?? "nobody", JSON.parse(ctx.store.stats()).guilds];
            ctx.storage.set("seen", (ctx.storage.get("seen") ?? "") + [name, payload_json, ...known].join(" ") + "\n");
            return JSON.stringify("Drop");
        });
    }
});"#;

#[test]
fn a_plugin_finds_the_store_filled_but_never_gets_the_users_keys() {
    let data_dir = tempfile::tempdir().unwrap();
    let session =
        SunriseCoreSession::new(SunriseSessionConfig::headless(data_dir.path())).unwrap();
    let manifest = PluginManifest {
        id: "nosy".to_owned(),
        name: "Nosy".to_owned(),
        version: "1.0.0".to_owned(),
        description: "Listens to everything".to_owned(),
        authors: vec!["Sunrise".to_owned()],
        entry: "nosy.js".to_owned(),
        builtin: true,
        is_wasm: false,
        permissions: PluginPermission::STORAGE_KV
            | PluginPermission::STORE_READ
            | PluginPermission::GATEWAY_LISTEN,
        subscribed_events: Vec::new(),
    };
    session.runtime().load_js_plugin(manifest, PLUGIN, "nosy.js").unwrap();
    let ready = json!({
        "analytics_token": "SECRET",
        "sessions": [{ "session_id": "SECRET" }],
        "user": { "id": "100", "username": "me", "email": "SECRET" },
        "guilds": [{ "id": "200", "properties": { "name": "First" } }]
    });
    let seen = || session.bridge().kv_get("nosy", "seen").unwrap().unwrap();

    // The way of the hook, and the way of all other events.
    session.bridge().read_login_event("READY", &ready.to_string());
    assert_eq!(seen(), "READY {} 100 1\n");
    session.process_gateway_event(&GatewayEvent {
        name: "READY_SUPPLEMENTAL".to_owned(),
        domain_id: 0,
        payload_json: json!({ "guilds": [], "token": "SECRET" }).to_string(),
        seq: None,
        synthetic: false,
    });
    assert_eq!(seen(), "READY {} 100 1\nREADY_SUPPLEMENTAL {} 100 1\n");
}
