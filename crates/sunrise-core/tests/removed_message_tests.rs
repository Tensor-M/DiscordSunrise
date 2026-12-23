//! What plugins hear when the user deletes a message in this Discord.

use serde_json::json;
use sunrise_abi::{GatewayEvent, PluginManifest, PluginPermission, ShadowStoreReader, StorageProvider};
use sunrise_core::{SunriseCoreSession, SunriseSessionConfig};

const PLUGIN: &str = r#"globalThis.__sunrise_register({
    start(ctx) {
        ctx.gateway.on("MESSAGE_DELETE", (event) => {
            const { id, guild_id } = JSON.parse(JSON.parse(event).payload_json);
            const known = ctx.messages.get(id) ? "still there" : "gone";
            ctx.storage.set("heard", (ctx.storage.get("heard") ?? "") + [id, guild_id, known].join(" ") + "\n");
        });
    }
});"#;

#[test]
fn plugins_hear_of_a_delete_once_and_before_discord_removes_the_message() {
    let data_dir = tempfile::tempdir().unwrap();
    let session =
        SunriseCoreSession::new(SunriseSessionConfig::headless(data_dir.path())).unwrap();
    let manifest = PluginManifest {
        id: "listener".to_owned(),
        name: "Listener".to_owned(),
        version: "1.0.0".to_owned(),
        description: "Listens for deleted messages".to_owned(),
        authors: vec!["Sunrise".to_owned()],
        entry: "listener.js".to_owned(),
        builtin: true,
        is_wasm: false,
        permissions: PluginPermission::STORAGE_KV
            | PluginPermission::STORE_READ
            | PluginPermission::GATEWAY_LISTEN,
        subscribed_events: Vec::new(),
    };
    session.runtime().load_js_plugin(manifest, PLUGIN, "listener.js").unwrap();
    let send = |name: &str, payload: serde_json::Value| {
        session.process_gateway_event(&GatewayEvent {
            name: name.to_owned(),
            domain_id: 0,
            payload_json: payload.to_string(),
            seq: None,
            synthetic: false,
        });
    };
    let heard = || session.bridge().kv_get("listener", "heard").unwrap().unwrap_or_default();
    send(
        "CHANNEL_CREATE",
        json!({ "id": "400", "guild_id": "300", "type": 0, "name": "general" }),
    );
    for id in ["15", "16"] {
        send(
            "MESSAGE_CREATE",
            json!({
                "id": id, "channel_id": "400", "guild_id": "300", "type": 0, "content": "hi",
                "author": { "id": "99", "username": "friend" }, "attachments": [],
                "timestamp": "2026-12-20T12:00:00Z", "edited_timestamp": null
            }),
        );
    }

    session.tell_removed_message(400, 15);
    assert_eq!(heard(), "15 300 still there\n");
    assert!(session.bridge().is_message_deleted(15));
    send("MESSAGE_DELETE", json!({ "id": "15", "channel_id": "400", "guild_id": "300" }));
    assert_eq!(heard(), "15 300 still there\n");

    send("MESSAGE_DELETE", json!({ "id": "16", "channel_id": "400", "guild_id": "300" }));
    session.tell_removed_message(400, 16);
    assert_eq!(heard(), "15 300 still there\n16 300 still there\n");
}
