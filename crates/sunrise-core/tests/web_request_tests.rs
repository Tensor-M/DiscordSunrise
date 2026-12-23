use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};
use sunrise_abi::StorageProvider;
use sunrise_core::ui_worker::UiJob;
use sunrise_core::{SunriseCoreSession, SunriseSessionConfig};
use sunrise_gpui::native_settings::NativeSettingsAction;

const PLUGIN: &str = r#"
const store = { server: "" };
globalThis.__sunrise_register({
    settings: {
        def: { server: { type: 1, default: "" }, ask: { type: 11 }, askElsewhere: { type: 11 } },
        store,
    },
    start(ctx) { this.ctx = ctx; },
    onSettingChange(key, value) {
        const { ctx } = this;
        if (key === "server") {
            store.server = value;
            return;
        }
        if (key === "askElsewhere") store.server = store.server.replace("localhost", "127.0.0.1");
        ctx.fetch(store.server + "/hello").then(
            (reply) => ctx.storage.set("reply", JSON.stringify(JSON.parse(reply).body)),
            (err) => ctx.storage.set("reply", JSON.stringify(err.message)));
    }
});
"#;

/// Answers every request, for as long as the test runs.
fn start_server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for socket in listener.incoming() {
            let mut socket = socket.unwrap();
            let _ = socket.read(&mut [0; 2048]);
            let _ = socket.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 5\r\n\r\nhallo");
        }
    });
    url
}

fn start_session(data_dir: &Path, plugin_id: &str) -> Arc<SunriseCoreSession> {
    let dist = data_dir.join("dist");
    std::fs::create_dir_all(&dist).unwrap();
    std::fs::write(dist.join("plugin.js"), PLUGIN).unwrap();
    let manifest = serde_json::json!([{
        "id": plugin_id,
        "name": "Asks",
        "version": "1.0.0",
        "description": "Sends requests",
        "permissions": ["EXTERNAL_FETCH", "STORAGE_KV"],
        "entry": "plugin.js",
    }]);
    std::fs::write(dist.join("manifest.json"), manifest.to_string()).unwrap();
    let mut config = SunriseSessionConfig::headless(data_dir);
    config.plugins_dist_dir = Some(dist);
    config.web_requests = true;
    let session = SunriseCoreSession::new(config).expect("session");
    session.install_global_ui_callbacks();
    session
}

fn ask(session: &SunriseCoreSession, plugin_id: &str) -> String {
    press(session, plugin_id, "ask")
}

fn press(session: &SunriseCoreSession, plugin_id: &str, button: &str) -> String {
    let storage = session.bridge().storage();
    storage.kv_delete(plugin_id, "reply").unwrap();
    change(session, NativeSettingsAction::RunPluginAction {
        plugin_id: plugin_id.to_owned(),
        key: button.to_owned(),
    });
    let started = Instant::now();
    loop {
        if let Some(reply) = storage.kv_get(plugin_id, "reply").unwrap() {
            return reply;
        }
        assert!(started.elapsed() < Duration::from_secs(12), "no answer came");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// On the worker, like everything that people do on the settings page.
fn change(session: &SunriseCoreSession, action: NativeSettingsAction) {
    session.queue_ui_job(UiJob::SettingsAction(action));
    assert!(session.wait_for_ui_jobs(Duration::from_secs(10)));
}

fn type_server(session: &SunriseCoreSession, plugin_id: &str, url: &str) {
    change(session, NativeSettingsAction::UpdatePluginSetting {
        plugin_id: plugin_id.to_owned(),
        key: "server".to_owned(),
        value_json: serde_json::json!(url).to_string(),
    });
}

/// The sessions share what `install_global_ui_callbacks` sets up, so there is only one test.
#[test]
fn plugins_only_reach_the_server_that_someone_typed() {
    let url = start_server();
    let other = url.replace("127.0.0.1", "localhost");
    let tmp = tempfile::tempdir().unwrap();
    {
        let session = start_session(tmp.path(), "translate");
        let refused = ask(&session, "translate");
        assert!(refused.contains("http(s) scheme"), "{refused}");

        type_server(&session, "translate", &url);
        assert_eq!(ask(&session, "translate"), "\"hallo\"");

        // The plugin changes the setting itself. That must not open a way.
        type_server(&session, "translate", &other);
        assert_eq!(ask(&session, "translate"), "\"hallo\"");
        let refused = press(&session, "translate", "askElsewhere");
        assert!(refused.contains("network:127.0.0.1"), "{refused}");
        type_server(&session, "translate", &url);
    }
    {
        let session = start_session(tmp.path(), "translate");
        assert_eq!(ask(&session, "translate"), "\"hallo\"", "forgotten after a restart");
        type_server(&session, "translate", "");
        assert!(!ask(&session, "translate").contains("hallo"));
    }
    let tmp = tempfile::tempdir().unwrap();
    let session = start_session(tmp.path(), "someone-elses");
    type_server(&session, "someone-elses", &url);
    let refused = ask(&session, "someone-elses");
    assert!(refused.contains("network:127.0.0.1"), "{refused}");
}
