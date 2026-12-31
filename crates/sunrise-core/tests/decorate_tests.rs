use std::ffi::c_void;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use parking_lot::Mutex;
use serde_json::{Value, json};
use sunrise_abi::{GatewayEvent, GatewayInterceptOutcome, PluginManifest, PluginPermission, ShadowStoreReader};
use sunrise_core::{SunriseCoreSession, SunriseSessionConfig, dispatch_qa_command};
use sunrise_gpui::decorate::global_decorations;
use sunrise_gpui::dom_mutations::install_div_request_layout_orig_ptr;
use sunrise_gpui::splicer::PhoenixHostOps;
use sunrise_gpui::test_support::{DrawableDivLayoutBuilder, mock_div_request_layout_noop};
use sunrise_runtime::PermissionBroker;

const PLUGIN: &str = "rows";
const SOURCE: &str = r#"
    globalThis.__sunrise_register({
        start(ctx) {
            let text = "first";
            ctx.slots.onEvent(9301, (event) => {
                const drawn = JSON.parse(JSON.parse(event).Submit).map((id) => id === "8" ? { id } : {
                    id,
                    root: 1,
                    nodes: [{ id: 1, widget_type: { Text: text }, style: {}, classes: [],
                              on_click: null, on_change: null, children: [] }]
                });
                ctx.gui.setDecorations(9301, JSON.stringify(drawn));
            });
            ctx.slots.onEvent(9302, () => {
                text = "second";
                ctx.gui.refreshDecorations(9301, JSON.stringify(["7"]));
            });
            ctx.gui.addDecorator("row-", 9301);
        }
    });
"#;

static ONE_SESSION: Mutex<()> = Mutex::new(());

fn lay_out(host: &dyn PhoenixHostOps, name: &str) -> usize {
    let children = DrawableDivLayoutBuilder::named(host, name).run_layout();
    global_decorations().on_frame_end();
    children
}

fn start_session(data_dir: &Path) -> Arc<SunriseCoreSession> {
    let mut config = SunriseSessionConfig::headless(data_dir);
    config.marketplace_dir = Some(data_dir.join("marketplace"));
    let session = SunriseCoreSession::new(config).expect("headless core session");
    session.bridge().gpui().install_global_singletons();
    session.install_global_ui_callbacks();
    install_div_request_layout_orig_ptr(mock_div_request_layout_noop as *mut c_void);
    session
}

fn settle(session: &SunriseCoreSession) {
    for _ in 0..2 {
        global_decorations().flush();
        assert!(session.wait_for_ui_jobs(Duration::from_secs(10)));
    }
    global_decorations().flush();
}

#[test]
fn a_plugin_draws_on_rows_until_it_is_turned_off() {
    let _guard = ONE_SESSION.lock();
    let tmp = tempfile::tempdir().expect("tempdir");
    let session = start_session(tmp.path());
    let host = session.bridge().gpui().splicer.host().clone();
    let host = host.as_ref();
    let manifest = PluginManifest {
        id: PLUGIN.to_owned(),
        name: "Rows".to_owned(),
        version: "1.0.0".to_owned(),
        description: "Draws on rows".to_owned(),
        authors: vec!["Sunrise".to_owned()],
        entry: "rows.js".to_owned(),
        builtin: false,
        is_wasm: false,
        permissions: PluginPermission::UI_SLOTS,
        subscribed_events: Vec::new(),
    };
    let broker = PermissionBroker::from_scopes(PLUGIN, &["ui:slots"]).unwrap();
    session
        .runtime()
        .load_js_plugin_with_broker(manifest, broker, SOURCE, "rows.js")
        .expect("load the plugin");

    assert_eq!(lay_out(host, "row-7"), 0);
    assert_eq!(lay_out(host, "row-8"), 0);
    settle(&session);
    assert_eq!(lay_out(host, "row-7"), 1);
    assert_eq!(lay_out(host, "row-8"), 0, "the plugin has nothing to draw here");
    assert_eq!(lay_out(host, "other-7"), 0);

    sunrise_gpui::interaction::emit_owned_ui_event(
        Some(PLUGIN),
        9302,
        None,
        None,
        sunrise_abi::UiEvent::Click,
    );
    assert!(session.wait_for_ui_jobs(Duration::from_secs(10)));
    settle(&session);
    assert_eq!(lay_out(host, "row-7"), 1);

    session.runtime().unload_plugin(PLUGIN).expect("turn the plugin off");
    global_decorations().flush();
    assert_eq!(lay_out(host, "row-7"), 0);
    assert!(!global_decorations().is_active());
}

fn copy_message_logger(marketplace: &Path) {
    let built = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../marketplace-all");
    let index = std::fs::read_to_string(built.join("index.json")).expect("build the plugins first");
    let plugins: Value = serde_json::from_str(&index).unwrap();
    let plugins = plugins["plugins"].as_array().unwrap();
    let plugin = plugins.iter().find(|plugin| plugin["id"] == "message-logger").unwrap();
    let source = plugin["bundle_path_or_url"].as_str().unwrap();
    std::fs::create_dir_all(marketplace.join(source).parent().unwrap()).unwrap();
    std::fs::copy(built.join(source), marketplace.join(source)).unwrap();
    std::fs::write(marketplace.join("index.json"), index).unwrap();
}

#[test]
fn message_logger_shows_what_a_message_said_before() {
    let _guard = ONE_SESSION.lock();
    let tmp = tempfile::tempdir().expect("tempdir");
    copy_message_logger(&tmp.path().join("marketplace"));
    let session = start_session(tmp.path());
    let host = session.bridge().gpui().splicer.host().clone();
    session.install_marketplace_plugin("message-logger").expect("install the plugin");
    let send = |name: &str, payload: Value| {
        let event = GatewayEvent {
            name: name.to_owned(),
            domain_id: 0,
            payload_json: payload.to_string(),
            seq: None,
            synthetic: false,
        };
        let (outcome, _) = session.process_gateway_event(&event);
        assert!(matches!(outcome, GatewayInterceptOutcome::Pass), "{name} must reach Discord as it is");
    };
    let id = 1_300_000_000_000_000_007u64;
    let message = |content: &str| {
        json!({
            "id": id.to_string(), "channel_id": "4001", "type": 0, "content": content, "attachments": [],
            "author": { "id": "1002", "username": "friend_one" },
            "timestamp": "2026-12-20T12:00:00Z", "edited_timestamp": null
        })
    };
    let name = format!("message-content-{id}");
    let drawn = || {
        lay_out(host.as_ref(), &name);
        settle(&session);
        lay_out(host.as_ref(), &name)
    };

    send("READY", json!({ "user": { "id": "1001", "username": "me" }, "guilds": [], "relationships": [] }));
    send("MESSAGE_CREATE", message("one"));
    assert_eq!(drawn(), 0);
    send("MESSAGE_UPDATE", message("two"));
    assert_eq!(drawn(), 1);
    assert_eq!(session.bridge().get_message_edits(id).len(), 1);

    let run = |command: &str| {
        let request = json!({ "cmd": "run-command", "query": command, "id": "4001" });
        serde_json::from_str::<Value>(&dispatch_qa_command(&session, None, &request.to_string())).unwrap()
    };
    assert_eq!(run("/ml-clear")["data"]["notices"], json!(["Cleared 1 message."]));
    assert_eq!(run("/not-a-command")["ok"], json!(false));
    assert_eq!(drawn(), 0);
    assert!(
        session
            .bridge()
            .get_message_edits_for_plugin("message-logger", id)
            .is_empty()
    );
    assert_eq!(session.bridge().get_message_edits(id).len(), 1);
    send("MESSAGE_DELETE", json!({ "id": id.to_string(), "channel_id": "4001" }));
    assert_eq!(drawn(), 0, "nothing is drawn if Discord's part of it was not found");
    session.uninstall_marketplace_plugin("message-logger").expect("turn the plugin off");
    global_decorations().flush();
}
