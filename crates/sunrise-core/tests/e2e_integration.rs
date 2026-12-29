use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use http::{Request, Response, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use parking_lot::Mutex;
use rustls::pki_types::{CertificateDer, ServerName};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use sunrise_abi::{
    BindTarget, GatewayEvent, GatewayInterceptOutcome, HttpMethod, LayerOrder, OwnedUiEvent,
    RestDispatcher, RestRequest, RestResponse, SettingOptionType, ShadowStoreReader,
    SlotCommitSink, StorageProvider, StylesheetRegistry, UiEvent,
};
use sunrise_core::{SunriseCoreSession, SunriseSessionConfig};
use sunrise_css::WatchSource;
use sunrise_data::{
    DataError, GatewayCompression, GatewayStreamRelay, RestHookOutcome, RestTransport,
    UpstreamOverride, ZlibStreamCompressor, ZlibStreamDecompressor, ZstdStreamCompressor,
    ZstdStreamDecompressor,
};
use sunrise_gpui::dcomp::ClipRectF;
use sunrise_gpui::scope_tree::TaffyGeometrySnapshot;
use sunrise_gpui::slots::BoundsTreeSnapshot;
use sunrise_hooks::should_allow_pinned_loopback_cert;
use sunrise_runtime::SlotEvalResult;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsConnector;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::Role;
use tokio_tungstenite::WebSocketStream;

const DISCORD_EPOCH_MS: u64 = 1_420_070_400_000;
static FULL_SESSION_LOCK: Mutex<()> = Mutex::new(());

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("workspace root")
}

fn snowflake_for_unix_ms(unix_ms: u64, seq: u64) -> u64 {
    ((unix_ms - DISCORD_EPOCH_MS) << 22) | (seq & 0x3F_FFFF)
}

#[derive(Default)]
struct RecordingRestTransport {
    requests: Mutex<Vec<RestRequest>>,
}

impl RestTransport for RecordingRestTransport {
    fn send(
        &self,
        request: &RestRequest,
        _host_headers: &BTreeMap<String, String>,
    ) -> Result<RestResponse, DataError> {
        self.requests.lock().push(request.clone());
        Ok(RestResponse {
            status: 200,
            headers: BTreeMap::new(),
            body: r#"{"ok":true}"#.to_owned(),
        })
    }
}

fn copy_dir_all(src: &Path, dst: &Path) {
    std::fs::create_dir_all(dst).expect("mkdir dst");
    for entry in std::fs::read_dir(src).expect("read_dir src") {
        let entry = entry.expect("dir entry");
        let ty = entry.file_type().expect("file_type");
        let target = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_all(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).expect("copy file");
        }
    }
}

fn build_default_session(
    data_dir: &Path,
    transport: Option<Arc<dyn RestTransport>>,
    enable_proxy: bool,
    upstream_override: Option<UpstreamOverride>,
) -> Arc<SunriseCoreSession> {
    let root = repo_root();
    let mp_dst = data_dir.join("marketplace");
    copy_dir_all(&root.join("marketplace-all"), &mp_dst);
    let mut cfg = SunriseSessionConfig::headless(data_dir);
    cfg.plugins_dist_dir = Some(root.join("plugins/dist"));
    cfg.themes_dir = Some(root.join("plugins/themes"));
    cfg.marketplace_dir = Some(mp_dst);
    cfg.rest_transport = transport;
    cfg.enable_loopback_proxy = enable_proxy;
    cfg.upstream_override = upstream_override;
    SunriseCoreSession::new(cfg).expect("create core session")
}

fn load_test_plugins(session: &SunriseCoreSession) {
    for (id, source) in [
        ("clean-links", include_str!("plugins/clean-links.js")),
        ("slow-badge", include_str!("plugins/slow-badge.js")),
    ] {
        let manifest = sunrise_abi::PluginManifest {
            id: id.to_owned(),
            name: id.to_owned(),
            version: "1.0.0".to_owned(),
            description: String::new(),
            authors: Vec::new(),
            entry: format!("{id}.js"),
            builtin: false,
            is_wasm: false,
            permissions: sunrise_abi::PluginPermission::GATEWAY_LISTEN
                | sunrise_abi::PluginPermission::GATEWAY_MUTATE
                | sunrise_abi::PluginPermission::REST_INTERCEPT
                | sunrise_abi::PluginPermission::UI_SLOTS
                | sunrise_abi::PluginPermission::COMMANDS,
            subscribed_events: vec!["MESSAGE_CREATE".to_owned()],
        };
        session
            .runtime()
            .load_js_plugin(manifest, source, &format!("{id}.js"))
            .unwrap_or_else(|e| panic!("load test plugin {id}: {e}"));
    }
}

fn build_full_session(
    data_dir: &Path,
    transport: Option<Arc<dyn RestTransport>>,
    enable_proxy: bool,
    upstream_override: Option<UpstreamOverride>,
) -> Arc<SunriseCoreSession> {
    let root = repo_root();
    let session = build_default_session(data_dir, transport, enable_proxy, upstream_override);
    let catalog_ids: Vec<String> = session
        .marketplace()
        .cached_index()
        .expect("marketplace catalog loaded")
        .plugins
        .into_iter()
        .filter(|p| p.source_path.starts_with("plugins/builtin/"))
        .map(|p| p.id)
        .collect();
    assert_eq!(catalog_ids.len(), 11, "11 built-in catalog plugins expected");
    for id in catalog_ids {
        session
            .install_marketplace_plugin(&id)
            .unwrap_or_else(|e| panic!("install marketplace plugin {id}: {e}"));
    }
    load_test_plugins(&session);

    let wasm_path = root.join(
        "plugins/wasm-code-highlight/target/wasm32-unknown-unknown/release/sunrise_wasm_code_highlight.wasm",
    );
    assert!(
        wasm_path.is_file(),
        "missing built wasm plugin at {}",
        wasm_path.display()
    );
    let wasm_id = session
        .load_wasm_plugin(&["ui:slots"], &wasm_path)
        .expect("load code-highlight wasm plugin");
    assert_eq!(wasm_id, "code-highlight");
    session
}

#[test]
fn e2e_loads_all_js_plugins_wasm_and_5_themes_and_drives_gateway_rest_slots() {
    let _guard = FULL_SESSION_LOCK.lock();
    sunrise_hooks::clear_all_endpoint_rules();
    let tmp = tempfile::tempdir().expect("tempdir");
    let transport = Arc::new(RecordingRestTransport::default());
    let session = build_full_session(tmp.path(), Some(transport.clone()), false, None);

    assert_eq!(
        session.runtime().js_host().loaded_plugin_ids().len(),
        13,
        "11 built-in and 2 test plugins must load"
    );
    assert_eq!(
        session.loaded_manifests().len(),
        12,
        "11 built-in and 1 WASM plugin manifests expected"
    );
    assert_eq!(
        session.loaded_themes().len(),
        5,
        "all 5 themes (3 sunrise + 2 legacy) must load"
    );

    let ready_evt = GatewayEvent {
        name: "READY".to_owned(),
        domain_id: 0,
        payload_json: json!({
            "user": { "id": "1001", "username": "sunrise_user", "discriminator": "0", "bot": false },
            "guilds": [{ "id": "2001", "unavailable": true }],
            "relationships": []
        })
        .to_string(),
        seq: Some(1),
        synthetic: false,
    };
    let (ready_out, _) = session.process_gateway_event(&ready_evt);
    assert!(matches!(ready_out, GatewayInterceptOutcome::Pass));
    assert_eq!(session.bridge().current_user_id(), Some(1001));

    let guild_evt = GatewayEvent {
        name: "GUILD_CREATE".to_owned(),
        domain_id: 0,
        payload_json: json!({
            "id": "2001",
            "name": "Sunrise Test Guild",
            "owner_id": "1001",
            "member_count": 42,
            "roles": [
                { "id": "2001", "name": "@everyone", "color": 0, "position": 0, "permissions": "1024", "hoist": false },
                { "id": "3001", "name": "Maintainer", "color": 0x5865F2, "position": 5, "permissions": "8", "hoist": true }
            ],
            "channels": [
                { "id": "4001", "type": 0, "name": "general", "guild_id": "2001" },
                { "id": "4002", "type": 2, "name": "voice-lounge", "guild_id": "2001" }
            ],
            "members": [
                {
                    "user": { "id": "1001", "username": "sunrise_user", "discriminator": "0", "bot": false },
                    "roles": ["3001"],
                    "nick": "Tensor"
                },
                {
                    "user": { "id": "1002", "username": "friend_one", "discriminator": "0", "bot": false },
                    "roles": ["3001"]
                }
            ]
        })
        .to_string(),
        seq: Some(2),
        synthetic: false,
    };
    session.process_gateway_event(&guild_evt);
    assert_eq!(
        session
            .bridge()
            .get_guild(2001)
            .expect("guild stored")
            .name,
        "Sunrise Test Guild"
    );

    let channel_evt = GatewayEvent {
        name: "CHANNEL_CREATE".to_owned(),
        domain_id: 0,
        payload_json: json!({
            "id": "4003",
            "guild_id": "2001",
            "type": 0,
            "name": "announcements"
        })
        .to_string(),
        seq: Some(3),
        synthetic: false,
    };
    session.process_gateway_event(&channel_evt);
    assert_eq!(
        session
            .bridge()
            .get_channel(4003)
            .and_then(|c| c.name)
            .as_deref(),
        Some("announcements")
    );

    let base_ms = 1_730_000_000_000u64;
    let slow_nonce = snowflake_for_unix_ms(base_ms, 1);
    let slow_msg_id = snowflake_for_unix_ms(base_ms + 3400, 2);
    let fast_nonce = snowflake_for_unix_ms(base_ms + 10_000, 3);
    let fast_msg_id = snowflake_for_unix_ms(base_ms + 10_450, 4);

    let slow_msg_evt = GatewayEvent {
        name: "MESSAGE_CREATE".to_owned(),
        domain_id: 0,
        payload_json: json!({
            "id": slow_msg_id.to_string(),
            "nonce": slow_nonce.to_string(),
            "channel_id": "4001",
            "guild_id": "2001",
            "author": { "id": "1002", "username": "friend_one", "discriminator": "0", "bot": false },
            "content": "Check this link: https://example.com/item?utm_source=ads&fbclid=xyz&keep=42",
            "timestamp": "2026-12-20T12:00:00.000Z"
        })
        .to_string(),
        seq: Some(4),
        synthetic: false,
    };
    let (slow_outcome, slow_effective) = session.process_gateway_event(&slow_msg_evt);
    let mutated_json = match slow_outcome {
        GatewayInterceptOutcome::MutateJson(j) => j,
        other => panic!("expected clean-links MutateJson on MESSAGE_CREATE, got {other:?}"),
    };
    assert!(
        !mutated_json.contains("utm_source") && !mutated_json.contains("fbclid"),
        "tracking query parameters should be stripped: {mutated_json}"
    );
    assert!(
        mutated_json.contains("keep=42"),
        "non-tracking param must survive: {mutated_json}"
    );
    assert!(
        !mutated_json.contains("3.4s"),
        "a template must never change the message"
    );
    let stored_slow = session
        .bridge()
        .get_message(slow_msg_id)
        .expect("slow message in shadow store");
    assert_eq!(
        stored_slow.content,
        "Check this link: https://example.com/item?keep=42"
    );
    assert!(slow_effective.is_some());

    let fast_msg_evt = GatewayEvent {
        name: "MESSAGE_CREATE".to_owned(),
        domain_id: 0,
        payload_json: json!({
            "id": fast_msg_id.to_string(),
            "nonce": fast_nonce.to_string(),
            "channel_id": "4001",
            "guild_id": "2001",
            "author": { "id": "1002", "username": "friend_one", "discriminator": "0", "bot": false },
            "content": "Fast message without trackers",
            "timestamp": "2026-12-20T12:00:10.000Z"
        })
        .to_string(),
        seq: Some(5),
        synthetic: false,
    };
    let (fast_outcome, _) = session.process_gateway_event(&fast_msg_evt);
    assert!(matches!(fast_outcome, GatewayInterceptOutcome::Pass));

    let slow_templates = session.evaluate_slot("message.time", slow_msg_id);
    let latency_rendered = slow_templates
        .iter()
        .find_map(|res| match res {
            SlotEvalResult::Template(t) if t.plugin_id == "slow-badge" => Some(t),
            _ => None,
        })
        .expect("the template must render for a 3.4s delta");
    assert_eq!(latency_rendered.text, "3.4s");

    let fast_templates = session.evaluate_slot("message.time", fast_msg_id);
    assert!(
        !fast_templates.iter().any(|res| matches!(
            res,
            SlotEvalResult::Template(t) if t.plugin_id == "slow-badge"
        )),
        "no badge below 2.0s"
    );

    let update_evt = GatewayEvent {
        name: "MESSAGE_UPDATE".to_owned(),
        domain_id: 0,
        payload_json: json!({
            "id": fast_msg_id.to_string(),
            "channel_id": "4001",
            "guild_id": "2001",
            "author": { "id": "1002", "username": "friend_one", "discriminator": "0", "bot": false },
            "content": "Edited message content",
            "edited_timestamp": "2026-12-20T12:00:12.000Z"
        })
        .to_string(),
        seq: Some(6),
        synthetic: false,
    };
    session.process_gateway_event(&update_evt);

    let edits = session.bridge().get_message_edits(fast_msg_id);
    assert_eq!(edits.len(), 1);
    assert_eq!(edits[0].previous_content, "Fast message without trackers");

    let delete_evt = GatewayEvent {
        name: "MESSAGE_DELETE".to_owned(),
        domain_id: 0,
        payload_json: json!({
            "id": fast_msg_id.to_string(),
            "channel_id": "4001",
            "guild_id": "2001"
        })
        .to_string(),
        seq: Some(7),
        synthetic: false,
    };
    let (delete_outcome, _) = session.process_gateway_event(&delete_evt);
    assert!(
        matches!(delete_outcome, GatewayInterceptOutcome::Pass),
        "Discord must delete the message itself"
    );
    assert!(session.bridge().is_message_deleted(fast_msg_id));
    let saved = session.bridge().kv_list_keys("message-logger", "").expect("kv_list_keys");
    assert_eq!(saved, Vec::<String>::new(), "messages must not be saved to the disk");

    for extra_evt in [
        GatewayEvent {
            name: "TYPING_START".to_owned(),
            domain_id: 0,
            payload_json: json!({
                "channel_id": "4001",
                "guild_id": "2001",
                "user_id": "1002",
                "timestamp": 1730000020
            })
            .to_string(),
            seq: Some(8),
            synthetic: false,
        },
        GatewayEvent {
            name: "VOICE_STATE_UPDATE".to_owned(),
            domain_id: 0,
            payload_json: json!({
                "guild_id": "2001",
                "channel_id": "4002",
                "user_id": "1001",
                "session_id": "sess-1",
                "deaf": false,
                "mute": false,
                "self_deaf": false,
                "self_mute": false,
                "self_stream": false,
                "self_video": false
            })
            .to_string(),
            seq: Some(9),
            synthetic: false,
        },
        GatewayEvent {
            name: "PRESENCE_UPDATE".to_owned(),
            domain_id: 0,
            payload_json: json!({
                "user": { "id": "1002" },
                "guild_id": "2001",
                "status": "online",
                "client_status": { "desktop": "online", "mobile": "idle" },
                "activities": [{
                    "name": "Spotify",
                    "type": 2,
                    "details": "Sunrise Track",
                    "state": "Test Artist"
                }]
            })
            .to_string(),
            seq: Some(10),
            synthetic: false,
        },
        GatewayEvent {
            name: "RELATIONSHIP_ADD".to_owned(),
            domain_id: 0,
            payload_json: json!({
                "id": "1002",
                "type": 1,
                "user": { "id": "1002", "username": "friend_one", "discriminator": "0", "bot": false }
            })
            .to_string(),
            seq: Some(11),
            synthetic: false,
        },
    ] {
        session.process_gateway_event(&extra_evt);
    }

    assert!(!session.bridge().get_typing(4001).is_empty());
    assert_eq!(
        session
            .bridge()
            .get_voice_state(1001)
            .and_then(|v| v.channel_id),
        Some(4002)
    );
    assert!(sunrise_core::updates::is_in_call(session.bridge()));
    assert_eq!(
        session
            .bridge()
            .get_presence(1002)
            .and_then(|p| p.desktop_status)
            .as_deref(),
        Some("online")
    );
    assert_eq!(session.bridge().get_relationships().len(), 1);

    let typing_req = RestRequest {
        method: HttpMethod::Post,
        path: "/api/v9/channels/4001/typing".to_owned(),
        headers: BTreeMap::new(),
        body: None,
    };
    assert!(
        matches!(
            session.process_rest_request("client", Some("discord.com"), &typing_req),
            RestHookOutcome::Cancel(_)
        ),
        "SilentTyping must drop outbound typing REST request"
    );

    let outbound_msg = RestRequest {
        method: HttpMethod::Post,
        path: "/api/v9/channels/4001/messages".to_owned(),
        headers: BTreeMap::new(),
        body: Some(
            json!({
                "content": "Meet {{ts:unix:1700000000:R}} :shrug: ```:shrug:``` https://example.com/x?utm_medium=email&ok=1"
            })
            .to_string(),
        ),
    };
    let mutated_req = match session.process_rest_request("client", Some("discord.com"), &outbound_msg)
    {
        RestHookOutcome::MutateRequest(req) => req,
        other => panic!("expected MutateRequest from slow-badge + clean-links, got {other:?}"),
    };
    let body_json: Value =
        serde_json::from_str(mutated_req.body.as_deref().unwrap()).expect("parse body");
    let content = body_json["content"].as_str().unwrap();
    assert!(
        content.contains("<t:1700000000:R>"),
        "timestamp missing: {content}"
    );
    assert!(
        content.contains("¯\\_(ツ)_/¯"),
        "text outside the code block must change: {content}"
    );
    assert!(
        content.contains("```:shrug:```"),
        "the code block must stay: {content}"
    );
    assert!(
        !content.contains("utm_medium") && content.contains("ok=1"),
        "clean-links failed on outbound message: {content}"
    );

    let cmd_res = session
        .execute_command("/timestamp unix:1700000000 R", Some(4001), Some(2001))
        .expect("execute /timestamp")
        .expect("matched /timestamp");
    assert!(cmd_res.ok);
    assert_eq!(cmd_res.send_content.as_deref(), Some("<t:1700000000:R>"));

    let rest_ok = session
        .bridge()
        .dispatch_rest(
            "read-all-notifications",
            RestRequest {
                method: HttpMethod::Get,
                path: "/api/v9/channels/4001/messages".to_owned(),
                headers: BTreeMap::from([(
                    "Authorization".to_owned(),
                    "leaked-token-must-be-scrubbed".to_owned(),
                )]),
                body: None,
            },
        )
        .expect("allowed REST request must pass");
    assert_eq!(rest_ok.status, 200);
    let recorded_reqs = transport.requests.lock();
    assert_eq!(recorded_reqs.len(), 1);
    assert!(!recorded_reqs[0].headers.contains_key("Authorization"));

    for (lang, snippet, expected_token) in [
        ("rust", "pub fn sunrise() -> u32 { 42 }", "pub"),
        ("javascript", "const total = 123; return total;", "const"),
        ("json", r#"{"theme":"frosted","enabled":true}"#, "frosted"),
    ] {
        let highlighted = session
            .runtime()
            .wasm_host()
            .transform_code_block("code-highlight", lang, snippet)
            .expect("wasm highlight call")
            .expect("highlighted json");
        let parsed: Value = serde_json::from_str(&highlighted).expect("valid transform payload json");
        let ui_op: sunrise_abi::UiOp =
            serde_json::from_value(parsed["ui_op"].clone()).expect("valid UiOp ReplaceTree");
        let sunrise_abi::UiOp::ReplaceTree { root, nodes } = ui_op else {
            panic!("expected ReplaceTree for {lang}");
        };
        assert!(root.is_some());
        assert!(nodes.len() >= 3, "expected colored token spans for {lang}");
        let spans = parsed["spans"].as_array().expect("spans array");
        assert!(!spans.is_empty(), "expected colored spans for {lang}");
        assert!(
            highlighted.contains(expected_token),
            "token {expected_token} missing in {lang} highlight output"
        );
    }

    session.bridge().gpui().drawer.lock().set_open(true);
    let frame_out = session.tick_ui_frame(1280.0, 720.0, 1.0, 1000, 16, &BoundsTreeSnapshot::new());
    assert!(frame_out.overlay_active);
    let diag = session.bridge().gpui().drawer.lock().diagnostics.clone();
    assert!(diag.telemetry_shield_enabled);
    assert_eq!(session.bridge().gpui().drawer.lock().plugins.len(), 12);
    assert_eq!(session.bridge().gpui().drawer.lock().themes.len(), 5);
}

#[test]
fn e2e_always_on_telemetry_blocker_and_guard_even_without_no_track_plugin() {
    let _guard = FULL_SESSION_LOCK.lock();
    let tmp = tempfile::tempdir().expect("tempdir");
    let transport = Arc::new(RecordingRestTransport::default());
    let mut cfg = SunriseSessionConfig::headless(tmp.path());
    cfg.rest_transport = Some(transport.clone());
    let session = SunriseCoreSession::new(cfg).expect("session without plugins");

    assert!(session.runtime().js_host().loaded_plugin_ids().is_empty());
    assert!(session.bridge().telemetry_blocker().is_enabled());

    assert!(
        session
            .bridge()
            .telemetry_blocker()
            .check_connect_host("o64374.ingest.us.sentry.io")
            .is_some()
    );
    assert!(
        session
            .bridge()
            .telemetry_blocker()
            .check_connect_host("o64374.ingest.sentry.io")
            .is_some()
    );

    let blocked_paths = [
        (HttpMethod::Post, Some("discord.com"), "/api/v9/science", 204u16),
        (HttpMethod::Post, Some("discord.com"), "/api/v9/beaker", 204u16),
        (HttpMethod::Post, Some("discord.com"), "/metrics/v2", 204u16),
        (HttpMethod::Post, Some("discord.com"), "/api/v9/metrics/v2", 204u16),
        (HttpMethod::Post, Some("discord.com"), "/sentry/events", 200u16),
        (
            HttpMethod::Post,
            Some("o64374.ingest.us.sentry.io"),
            "/api/4505053715759104/minidump/",
            200u16,
        ),
        (
            HttpMethod::Post,
            Some("o64374.ingest.us.sentry.io"),
            "/api/4512273212899328/envelope/",
            200u16,
        ),
        (
            HttpMethod::Post,
            Some("discord.com"),
            "/api/v9/guilds/2001/analytics",
            204u16,
        ),
    ];
    for (method, host, path, expected_status) in blocked_paths {
        let req = RestRequest {
            method,
            path: path.to_owned(),
            headers: BTreeMap::new(),
            body: Some("{}".to_owned()),
        };
        match session.process_rest_request("phoenix", host, &req) {
            RestHookOutcome::Cancel(resp) => {
                assert_eq!(resp.status, expected_status, "wrong status for {path}");
                assert_eq!(
                    resp.headers.get("x-sunrise-blocked").map(String::as_str),
                    Some("telemetry")
                );
            }
            other => panic!("expected telemetry block for {path}, got {other:?}"),
        }
    }

    for (method, path) in [
        (HttpMethod::Get, "/api/v9/guilds/2001/analytics"),
        (HttpMethod::Post, "/api/v9/client-integrity"),
        (HttpMethod::Get, "/api/v9/channels/4001/messages"),
    ] {
        let req = RestRequest {
            method,
            path: path.to_owned(),
            headers: BTreeMap::new(),
            body: None,
        };
        assert!(
            matches!(
                session.process_rest_request("phoenix", Some("discord.com"), &req),
                RestHookOutcome::Pass
            ),
            "path must remain allowed: {method:?} {path}"
        );
    }

    let stats = session.bridge().telemetry_blocker().stats();
    assert!(stats.total >= 10);
    assert!(transport.requests.lock().is_empty());

    session.refresh_drawer_diagnostics(sunrise_abi::BootPhase::Healthy, 0);
    let diagnostics = session.bridge().gpui().drawer.lock().diagnostics.clone();
    assert_eq!(diagnostics.blocked_crash_reports, stats.crash_reports + stats.sentry);
    assert_eq!(
        diagnostics.blocked_telemetry_requests,
        stats.total - stats.crash_reports - stats.sentry
    );
}

#[test]
fn e2e_all_5_themes_compile_into_gpui_and_watcher_hot_reloads() {
    let _guard = FULL_SESSION_LOCK.lock();
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = repo_root();
    let themes_dir = root.join("plugins/themes");

    let cfg = SunriseSessionConfig::headless(tmp.path());
    let session = SunriseCoreSession::new(cfg).expect("session");

    let compact = session
        .load_theme_file(&themes_dir.join("compact-grid.sunrise.css"), true)
        .expect("compact-grid");
    assert!(!compact.is_legacy);
    assert!(compact.rule_count >= 10);

    let tokens_after_compact = session.bridge().gpui().seams.theme_tokens.read().clone();
    assert_eq!(tokens_after_compact.background_primary, [0x1a, 0x1d, 0x24, 255]);

    {
        let mut tree = session.bridge().gpui().scope_tree.write();
        tree.on_scope_push("message-row-999".to_owned());
        tree.on_taffy_node_sync(
            1,
            &[],
            TaffyGeometrySnapshot {
                bounds: ClipRectF::new(0.0, 0.0, 640.0, 32.0),
                ..TaffyGeometrySnapshot::default()
            },
        );
        tree.on_scope_drop();
    }
    let eval_report = session.bridge().gpui().run_pre_compute_selector_pass();
    assert!(eval_report.evaluated_nodes >= 1);
    assert!(
        session
            .bridge()
            .gpui()
            .scope_tree
            .read()
            .last_resolved_patch(1)
            .is_some(),
        "compact-grid selector must match message-row-999"
    );

    session
        .bridge()
        .set_stylesheet_enabled(&compact.id, false)
        .expect("disable compact");

    let frosted = session
        .load_theme_file(&themes_dir.join("frosted-midnight.sunrise.css"), true)
        .expect("frosted-midnight");
    assert!(!frosted.is_legacy);
    assert!(frosted.has_wallpaper);
    assert!(
        session
            .bridge()
            .gpui()
            .scope_tree
            .read()
            .merged_stylesheet()
            .wallpaper
            .is_some()
    );
    session
        .bridge()
        .set_stylesheet_enabled(&frosted.id, false)
        .expect("disable frosted");

    let right_rail = session
        .load_theme_file(&themes_dir.join("right-rail-minimal.sunrise.css"), true)
        .expect("right-rail-minimal");
    assert!(!right_rail.is_legacy);
    assert!(right_rail.rule_count >= 8);
    session
        .bridge()
        .set_stylesheet_enabled(&right_rail.id, false)
        .expect("disable right-rail");

    let legacy_midnight = session
        .load_theme_file(&themes_dir.join("legacy-midnight.theme.css"), true)
        .expect("legacy-midnight");
    assert!(legacy_midnight.is_legacy);
    assert_eq!(legacy_midnight.name, "Midnight Legacy Fixture");
    assert!(!legacy_midnight.diagnostics.is_empty());
    let tokens_after_legacy = session.bridge().gpui().seams.theme_tokens.read().clone();
    assert_eq!(tokens_after_legacy.background_primary, [0x11, 0x13, 0x1a, 255]);
    session
        .bridge()
        .set_stylesheet_enabled(&legacy_midnight.id, false)
        .expect("disable legacy-midnight");

    let legacy_wallpaper = session
        .load_theme_file(&themes_dir.join("legacy-wallpaper.theme.css"), true)
        .expect("legacy-wallpaper");
    assert!(legacy_wallpaper.is_legacy);
    assert_eq!(legacy_wallpaper.name, "Wallpaper Legacy Fixture");
    assert!(legacy_wallpaper.has_wallpaper);

    let live_css = tmp.path().join("quick.sunrise.css");
    std::fs::write(&live_css, "@layer user { :root { --bg-primary: #223344; } }")
        .expect("write live css");
    session
        .start_stylesheet_watcher(
            vec![WatchSource {
                id: "quick.user".to_owned(),
                path: live_css.clone(),
                layer: LayerOrder::User,
                is_legacy_theme: false,
                alias_map: None,
            }],
            Duration::from_millis(15),
        )
        .expect("start watcher");
    assert_eq!(
        session
            .bridge()
            .gpui()
            .seams
            .theme_tokens
            .read()
            .background_primary,
        [0x22, 0x33, 0x44, 255]
    );

    std::fs::write(&live_css, "@layer user { :root { --bg-primary: #445566; } }")
        .expect("update live css");
    let compile_us = session
        .reload_watched_stylesheets_now()
        .expect("reload now")
        .expect("compile_us");
    assert!(compile_us < 100_000);
    assert_eq!(
        session
            .bridge()
            .gpui()
            .seams
            .theme_tokens
            .read()
            .background_primary,
        [0x44, 0x55, 0x66, 255]
    );
}

#[test]
fn e2e_loopback_proxy_tls_cert_pin_telemetry_block_and_zlib_zstd_ws_relay() {
    let _guard = FULL_SESSION_LOCK.lock();
    let tmp = tempfile::tempdir().expect("tempdir");
    let upstream_rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("upstream tokio rt");

    let upstream_paths = Arc::new(Mutex::new(Vec::<String>::new()));
    let upstream_paths_srv = upstream_paths.clone();

    let (upstream_addr, upstream_handle) = upstream_rt.block_on(async move {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let paths = upstream_paths_srv.clone();
                tokio::spawn(async move {
                    let svc = service_fn(move |mut req: Request<Incoming>| {
                        let paths = paths.clone();
                        async move {
                            let is_ws = req
                                .headers()
                                .get(http::header::UPGRADE)
                                .and_then(|v| v.to_str().ok())
                                .map(|v| v.eq_ignore_ascii_case("websocket"))
                                .unwrap_or(false);
                            if is_ws {
                                let uri = req.uri().to_string();
                                let key = req
                                    .headers()
                                    .get("sec-websocket-key")
                                    .and_then(|v| v.to_str().ok())
                                    .unwrap_or("")
                                    .to_owned();
                                let accept = derive_accept_key(key.as_bytes());
                                let use_zstd = uri.contains("zstd-stream");
                                tokio::spawn(async move {
                                    if let Ok(upgraded) = hyper::upgrade::on(&mut req).await {
                                        let mut ws = WebSocketStream::from_raw_socket(
                                            TokioIo::new(upgraded),
                                            Role::Server,
                                            None,
                                        )
                                        .await;
                                        let payload = json!({
                                            "op": 0,
                                            "t": "MESSAGE_CREATE",
                                            "s": 1,
                                            "d": {
                                                "id": "1300000000000010000",
                                                "channel_id": "9001",
                                                "author": { "id": "88", "username": "relay_bot", "discriminator": "0", "bot": false },
                                                "content": "https://example.org/watch?utm_source=ws&v=7"
                                            }
                                        })
                                        .to_string();
                                        let wire = if use_zstd {
                                            let mut enc = ZstdStreamCompressor::new(3).unwrap();
                                            enc.compress_frame(payload.as_bytes()).unwrap()
                                        } else {
                                            let mut enc = ZlibStreamCompressor::default();
                                            enc.compress_frame(payload.as_bytes()).unwrap()
                                        };
                                        let _ = ws.send(WsMessage::Binary(Bytes::from(wire))).await;
                                        let _ = ws.send(WsMessage::Close(None)).await;
                                    }
                                });
                                return Ok::<_, std::convert::Infallible>(
                                    Response::builder()
                                        .status(StatusCode::SWITCHING_PROTOCOLS)
                                        .header(http::header::UPGRADE, "websocket")
                                        .header(http::header::CONNECTION, "Upgrade")
                                        .header("sec-websocket-accept", accept)
                                        .body(Full::new(Bytes::new()))
                                        .unwrap(),
                                );
                            }
                            paths
                                .lock()
                                .push(format!("{} {}", req.method(), req.uri()));
                            Ok::<_, std::convert::Infallible>(
                                Response::builder()
                                    .status(StatusCode::OK)
                                    .body(Full::new(Bytes::from_static(br#"{"upstream":true}"#)))
                                    .unwrap(),
                            )
                        }
                    });
                    let _ = http1::Builder::new()
                        .serve_connection(TokioIo::new(stream), svc)
                        .with_upgrades()
                        .await;
                });
            }
        });
        (addr, task)
    });

    let session = build_full_session(
        tmp.path(),
        None,
        true,
        Some(UpstreamOverride {
            target_addr: upstream_addr,
            use_tls: false,
            sni_host: None,
        }),
    );

    let proxy_addr = session.loopback_proxy_addr().expect("proxy started");
    let ca = session.ephemeral_ca().expect("ephemeral ca");
    let thumbprint = session.ca_thumbprint_sha256().expect("ca thumbprint");

    assert!(should_allow_pinned_loopback_cert(
        &[ca.ca_cert_der()],
        Some("discord.com"),
        &thumbprint,
    ));
    assert!(!should_allow_pinned_loopback_cert(
        &[ca.ca_cert_der()],
        Some("o64374.ingest.us.sentry.io"),
        &thumbprint,
    ));
    assert!(!should_allow_pinned_loopback_cert(
        &[ca.ca_cert_der()],
        Some("discord.com"),
        &[0u8; 32],
    ));

    let mut roots = rustls::RootCertStore::empty();
    roots
        .add(CertificateDer::from(ca.ca_cert_der().to_vec()))
        .unwrap();
    #[allow(deprecated)]
    let client_tls = Arc::new(
        rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth(),
    );

    upstream_rt.block_on(async {
        let tcp = TcpStream::connect(proxy_addr).await.unwrap();
        let (mut sender, conn) =
            hyper::client::conn::http1::handshake(TokioIo::new(tcp)).await.unwrap();
        tokio::spawn(async move {
            let _ = conn.await;
        });
        let req = Request::builder()
            .method("CONNECT")
            .uri("o64374.ingest.us.sentry.io:443")
            .body(Full::new(Bytes::new()))
            .unwrap();
        let resp = sender.send_request(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);

        let mut tcp = TcpStream::connect(proxy_addr).await.unwrap();
        tcp.write_all(b"CONNECT discord.com:443 HTTP/1.1\r\nHost: discord.com:443\r\n\r\n")
            .await
            .unwrap();
        let mut head = [0u8; 64];
        let n = tcp.read(&mut head).await.unwrap();
        assert!(String::from_utf8_lossy(&head[..n]).contains("200"));
        let tls = TlsConnector::from(client_tls.clone())
            .connect(ServerName::try_from("discord.com").unwrap(), tcp)
            .await
            .unwrap();
        let (mut sender, conn) =
            hyper::client::conn::http1::handshake(TokioIo::new(tls)).await.unwrap();
        tokio::spawn(async move {
            let _ = conn.await;
        });

        sender.ready().await.unwrap();
        let sci_resp = sender
            .send_request(
                Request::builder()
                    .method("POST")
                    .uri("/api/v9/science")
                    .header("host", "discord.com")
                    .body(Full::new(Bytes::from_static(br#"{"events":[]}"#)))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(sci_resp.status(), StatusCode::NO_CONTENT);

        sender.ready().await.unwrap();
        let typing_resp = sender
            .send_request(
                Request::builder()
                    .method("POST")
                    .uri("/api/v9/channels/9001/typing")
                    .header("host", "discord.com")
                    .body(Full::new(Bytes::new()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(typing_resp.status(), StatusCode::NO_CONTENT);

        sender.ready().await.unwrap();
        let allowed_resp = sender
            .send_request(
                Request::builder()
                    .method("GET")
                    .uri("/api/v9/channels/9001/messages")
                    .header("host", "discord.com")
                    .body(Full::new(Bytes::new()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(allowed_resp.status(), StatusCode::OK);
        let body = allowed_resp.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(body.as_ref(), br#"{"upstream":true}"#);

        for (query, comp) in [
            ("?v=10&encoding=json&compress=zlib-stream", GatewayCompression::ZlibStream),
            ("?v=10&encoding=json&compress=zstd-stream", GatewayCompression::ZstdStream),
        ] {
            let mut tcp = TcpStream::connect(proxy_addr).await.unwrap();
            tcp.write_all(
                b"CONNECT gateway.discord.gg:443 HTTP/1.1\r\nHost: gateway.discord.gg:443\r\n\r\n",
            )
            .await
            .unwrap();
            let mut resp_buf = [0u8; 64];
            let n = tcp.read(&mut resp_buf).await.unwrap();
            assert!(String::from_utf8_lossy(&resp_buf[..n]).contains("200"));

            let tls = TlsConnector::from(client_tls.clone())
                .connect(ServerName::try_from("gateway.discord.gg").unwrap(), tcp)
                .await
                .unwrap();
            let ws_uri = format!("wss://gateway.discord.gg/{query}");
            let (mut ws, _) = tokio_tungstenite::client_async(ws_uri, tls).await.unwrap();
            let msg = ws.next().await.unwrap().unwrap();
            let bin = match msg {
                WsMessage::Binary(b) => b,
                other => panic!("expected binary compressed frame for {comp:?}, got {other:?}"),
            };
            let plain = match comp {
                GatewayCompression::ZlibStream => {
                    let mut dec = ZlibStreamDecompressor::new();
                    dec.push_chunk(&bin).unwrap().unwrap()
                }
                GatewayCompression::ZstdStream => {
                    let mut dec = ZstdStreamDecompressor::new().unwrap();
                    dec.decompress_chunk(&bin).unwrap()
                }
                GatewayCompression::None => bin.to_vec(),
            };
            let parsed: Value = serde_json::from_slice(&plain).unwrap();
            assert_eq!(parsed["s"], 1);
            let content = parsed["d"]["content"].as_str().unwrap();
            assert!(!content.contains("utm_source"), "clean-links must change the ws message: {content}");
            assert!(content.contains("v=7"));
        }
    });

    let seen = upstream_paths.lock().clone();
    assert_eq!(seen, vec!["GET /api/v9/channels/9001/messages"]);

    let mut relay = GatewayStreamRelay::new(GatewayCompression::ZlibStream).unwrap();
    let mut enc = ZlibStreamCompressor::default();
    let frame = enc
        .compress_frame(
            br#"{"op":0,"t":"MESSAGE_CREATE","s":42,"d":{"id":"1300000000000020000","channel_id":"9001","author":{"id":"88","username":"u","discriminator":"0","bot":false},"content":"hello"}}"#,
        )
        .unwrap();
    let res = relay
        .process_inbound_chunk(&frame, session.bridge().gateway_pipeline())
        .unwrap();
    assert!(res.wire_bytes.is_some());
    assert_eq!(relay.seq_tracker().last_upstream_seq(), Some(42));

    session.shutdown();
    upstream_handle.abort();
}

#[test]
fn e2e_boot_state_handle_telemetry_choke_cache_and_storage_vault() {
    let _guard = FULL_SESSION_LOCK.lock();
    let tmp = tempfile::tempdir().expect("tempdir");
    let boot_path = tmp.path().join("boot-state.mmap");
    let initial = sunrise_abi::BootState::new(4242, 1_700_000_000_000);
    std::fs::write(&boot_path, initial.to_bytes()).expect("write initial boot state");

    let handle = sunrise_core::BootStateHandle::open(&boot_path).expect("open boot state");
    assert_eq!(handle.stage(), sunrise_abi::BootStage::NormalBoot);
    handle.set_phase(sunrise_abi::BootPhase::EntryHook);
    handle.set_active_hook(12, "mana_palette_pool_64");
    let snap = handle.read().expect("read boot state");
    assert_eq!(snap.boot_phase(), sunrise_abi::BootPhase::EntryHook);
    assert_eq!(snap.active_hook_id, 12);
    assert_eq!(snap.active_hook_str(), "mana_palette_pool_64");

    handle.clear_active_hook();
    handle.mark_first_frame();
    handle.set_phase(sunrise_abi::BootPhase::Healthy);
    let snap2 = handle.read().expect("read updated boot state");
    assert_eq!(snap2.first_frame_seen, 1);
    assert_eq!(snap2.boot_phase(), sunrise_abi::BootPhase::Healthy);

    let choke_path = tmp.path().join("telemetry_chokes.cache.json");
    let chokes = sunrise_hooks::TelemetryChokePoints {
        sentry_hook_minidump: Some(0x11ce_9390),
        live_minidump_writer: Some(0x11ce_ab0e),
        science: Some(sunrise_hooks::AnalyticsSend {
            poll: 0x0d32_db40,
            state_off: 0x588,
        }),
        ..Default::default()
    };
    sunrise_core::save_cached_telemetry_chokes(&choke_path, "blake3-abc", &chokes);
    assert_eq!(
        sunrise_core::load_cached_telemetry_chokes(&choke_path, "blake3-abc"),
        Some(chokes)
    );
    assert_eq!(
        sunrise_core::load_cached_telemetry_chokes(&choke_path, "blake3-other"),
        None
    );
    let from_old_version = r#"{"sampled_blake3":"blake3-abc","chokes":{"sentry_hook_minidump":1,"live_minidump_writer":2,"metrics_v2_submit":3}}"#;
    std::fs::write(&choke_path, from_old_version).expect("write old choke cache");
    assert_eq!(
        sunrise_core::load_cached_telemetry_chokes(&choke_path, "blake3-abc"),
        None
    );

    assert!(sunrise_core::is_hook_quarantined(
        &["seam1_mana".to_owned()],
        "SEAM1_MANA"
    ));
    assert!(!sunrise_core::is_hook_quarantined(
        &["seam1_mana".to_owned()],
        "dcomp_iat"
    ));

    let cfg = SunriseSessionConfig::headless(tmp.path());
    let session = SunriseCoreSession::new(cfg).expect("headless session");
    session
        .bridge()
        .config_set("demo-plugin", r#"{"threshold":3}"#)
        .expect("config_set");
    assert_eq!(
        session.bridge().config_get("demo-plugin").expect("config_get").as_deref(),
        Some(r#"{"threshold":3}"#)
    );
    session
        .bridge()
        .secret_set("translate", "api-key", "secret-val-123")
        .expect("secret_set");
    assert_eq!(
        session
            .bridge()
            .secret_get("translate", "api-key")
            .expect("secret_get")
            .as_deref(),
        Some("secret-val-123")
    );
    session
        .bridge()
        .secret_delete("translate", "api-key")
        .expect("secret_delete");
    assert_eq!(
        session
            .bridge()
            .secret_get("translate", "api-key")
            .expect("secret_get"),
        None
    );
}

#[test]
fn e2e_dom_mutation_splices_plugin_badge_into_phoenix_div() {
    let _guard = FULL_SESSION_LOCK.lock();
    sunrise_hooks::clear_all_endpoint_rules();
    let tmp = tempfile::tempdir().expect("tempdir");
    let session = build_default_session(tmp.path(), None, false, None);

    load_test_plugins(&session);

    let base_ms = 1_730_000_000_000u64;
    let slow_nonce = snowflake_for_unix_ms(base_ms, 10);
    let slow_msg_id = snowflake_for_unix_ms(base_ms + 3400, 11);
    session.process_gateway_event(&GatewayEvent {
        name: "MESSAGE_CREATE".to_owned(),
        domain_id: 0,
        payload_json: json!({
            "id": slow_msg_id.to_string(),
            "nonce": slow_nonce.to_string(),
            "channel_id": "4001",
            "guild_id": "2001",
            "author": { "id": "1002", "username": "friend_one", "discriminator": "0", "bot": false },
            "content": "Latency live mutation test",
            "timestamp": "2026-12-20T12:00:00.000Z"
        })
        .to_string(),
        seq: Some(1),
        synthetic: false,
    });

    let gpui = session.bridge().gpui();
    let time_id = format!("message-time-{slow_msg_id}");
    assert!(
        !gpui.mutations.match_element_id(&time_id).is_empty(),
        "slow-badge must register live GUI mutation on {time_id}"
    );

    let host = gpui.splicer.host();
    let mut div_buf = [0u8; sunrise_gpui::splicer::PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut div_buf);
    let applied = gpui.mutations.apply_rules_to_div(
        &mut div_buf,
        &time_id,
        gpui.splicer.as_ref(),
        &gpui.seams.style_patcher.read(),
        &gpui.seams.theme_tokens.read(),
    );
    assert!(applied >= 1, "GUI mutation must splice child into target Div");
    assert_eq!(
        sunrise_gpui::dom_mutations::read_div_children(host.as_ref(), &div_buf).len(),
        1
    );
    let any_div = host.gpui_div_into_any(&mut div_buf);
    host.release_any_element(any_div);

    session.runtime().unload_plugin("slow-badge").expect("unload slow-badge");
    assert!(gpui.mutations.match_element_id(&time_id).is_empty());
}

#[test]
fn e2e_qa_pipe_commands_drive_session_marketplace_chatbar_and_modals() {
    let _guard = FULL_SESSION_LOCK.lock();
    sunrise_hooks::clear_all_endpoint_rules();
    let tmp = tempfile::tempdir().expect("tempdir");
    let session = build_default_session(tmp.path(), None, false, None);
    let gpui = session.bridge().gpui();

    let sunrise_icon = sunrise_gpui::assets::lookup_custom_asset("icons/sunrise.svg");
    assert!(sunrise_icon.is_some());
    assert_eq!(
        sunrise_gpui::assets::lookup_custom_asset("icons/PaymentTypeEpsUberweisung.svg"),
        sunrise_icon
    );

    let has_icon = || {
        sunrise_gpui::assets::lookup_custom_asset("sunrise/icons/silent-typing/keyboard.svg")
            .is_some()
    };
    let has_button = || {
        let buttons = gpui.chatbar.list_buttons();
        buttons.iter().any(|b| b.id == "silent-typing-toggle")
    };
    let blocks_typing =
        || sunrise_hooks::should_drop_endpoint("POST", "/channels/4001/typing");
    assert_eq!(
        session.runtime().js_host().loaded_plugin_ids(),
        vec!["silent-typing".to_owned()]
    );
    for is_on in [true, false, true] {
        session.handle_native_settings_action(
            &sunrise_gpui::native_settings::NativeSettingsAction::TogglePlugin {
                plugin_id: "silent-typing".to_owned(),
                next_enabled: is_on,
            },
        );
        assert_eq!((has_icon(), has_button(), blocks_typing()), (is_on, is_on, is_on));
    }

    let pipe_name = format!(r"\\.\pipe\sunrise-qa-test-{}", std::process::id());
    let mut qa_server =
        sunrise_core::QaPipeServer::start_named(pipe_name.clone(), session.clone(), None).unwrap();
    std::thread::sleep(Duration::from_millis(80));
    let roundtrip = |req: &str| -> Value {
        use std::io::{BufRead, BufReader, Write};
        let mut file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&pipe_name)
            .expect("open qa test pipe");
        writeln!(file, "{req}").expect("write qa req");
        file.flush().expect("flush qa req");
        let mut reader = BufReader::new(file);
        let mut line = String::new();
        reader.read_line(&mut line).expect("read qa resp");
        serde_json::from_str(&line).expect("parse qa resp json")
    };

    let pong = roundtrip(r#"{"cmd":"ping"}"#);
    assert_eq!(pong["ok"], true);
    assert_eq!(pong["data"]["pong"], true);

    let st = roundtrip(r#"{"cmd":"status"}"#);
    assert_eq!(st["ok"], true);
    assert_eq!(st["data"]["silent_typing"], true);
    assert_eq!(st["data"]["plugins_loaded"], 1);
    let catalog_len = session.marketplace().cached_index().unwrap().plugins.len();
    assert!(catalog_len >= 10);
    assert_eq!(st["data"]["marketplace_count"], catalog_len);

    let mp_list = roundtrip(r#"{"cmd":"marketplace-list"}"#);
    assert_eq!(mp_list["ok"], true);
    assert_eq!(mp_list["data"]["count"], catalog_len);

    let tab_mp = roundtrip(r#"{"cmd":"settings-tab","tab":"marketplace"}"#);
    assert_eq!(tab_mp["ok"], true);
    assert_eq!(tab_mp["data"]["active_settings_tab"], "marketplace");

    let mp_open = roundtrip(r#"{"cmd":"marketplace-open","id":"quick-reply"}"#);
    assert_eq!(mp_open["ok"], true);
    assert_eq!(mp_open["data"]["opened"], true);

    let mp_inst = roundtrip(r#"{"cmd":"marketplace-install","id":"quick-reply"}"#);
    assert_eq!(mp_inst["ok"], true);
    assert_eq!(mp_inst["data"]["plugins_loaded"], 2);

    let mp_uninst = roundtrip(r#"{"cmd":"marketplace-uninstall","id":"quick-reply"}"#);
    assert_eq!(mp_uninst["ok"], true);
    assert_eq!(mp_uninst["data"]["plugins_loaded"], 1);

    let toggled_off = roundtrip(r#"{"cmd":"toggle-silent-typing"}"#);
    assert_eq!(toggled_off["ok"], true);
    assert_eq!(toggled_off["data"]["silent_typing"], false);

    let toggled_on = roundtrip(r#"{"cmd":"toggle-silent-typing"}"#);
    assert_eq!(toggled_on["ok"], true);
    assert_eq!(toggled_on["data"]["silent_typing"], true);

    let drawer_on = roundtrip(r#"{"cmd":"toggle-drawer","open":true}"#);
    assert_eq!(drawer_on["ok"], true);
    assert_eq!(drawer_on["data"]["drawer_open"], true);

    let closed = roundtrip(r#"{"cmd":"close-overlay"}"#);
    assert_eq!(closed["ok"], true);
    assert_eq!(closed["data"]["drawer_open"], false);
    assert_eq!(closed["data"]["picker_active"], false);

    {
        let drawer = gpui.drawer.lock();
        let st_entry = drawer
            .plugins
            .iter()
            .find(|p| p.manifest.id == "silent-typing")
            .expect("silent-typing in drawer");
        let enabled_def = st_entry
            .settings_defs
            .iter()
            .find(|d| d.key == "enabled")
            .expect("enabled setting def");
        assert_eq!(enabled_def.option_type, SettingOptionType::Boolean);
        let anchor_def = st_entry
            .settings_defs
            .iter()
            .find(|d| d.key == "buttonAnchor")
            .expect("buttonAnchor setting def");
        assert_eq!(anchor_def.option_type, SettingOptionType::Select);
        assert_eq!(anchor_def.choices.len(), 2);
        assert_eq!(anchor_def.choices[0].value, "left-of-gift");
        assert_eq!(anchor_def.choices[1].value, "right-of-emoji");
    }

    let moved = roundtrip(
        r#"{"cmd":"native-action","action":"update-plugin-setting","id":"silent-typing","key":"buttonAnchor","value_json":"\"right-of-emoji\""}"#,
    );
    assert_eq!(moved["ok"], true);
    let moved_btn = gpui
        .chatbar
        .list_buttons()
        .into_iter()
        .find(|b| b.id == "silent-typing-toggle")
        .expect("silent-typing button after anchor change");
    assert_eq!(moved_btn.anchor, sunrise_abi::ChatbarAnchor::RightOfEmoji);

    session.handle_native_settings_action(
        &sunrise_gpui::native_settings::NativeSettingsAction::TogglePluginSetting {
            plugin_id: "silent-typing".to_owned(),
            key: "enabled".to_owned(),
            next_value: false,
        },
    );
    assert!(
        !sunrise_hooks::should_drop_endpoint("POST", "/channels/4001/typing"),
        "toggling enabled=false in plugin settings modal must disable typing drop rule"
    );

    let reset = roundtrip(
        r#"{"cmd":"native-action","action":"reset-plugin-settings","id":"silent-typing"}"#,
    );
    assert_eq!(reset["ok"], true);
    let reset_btn = gpui
        .chatbar
        .list_buttons()
        .into_iter()
        .find(|b| b.id == "silent-typing-toggle")
        .expect("silent-typing button after reset");
    assert_eq!(reset_btn.anchor, sunrise_abi::ChatbarAnchor::LeftOfGift);
    assert!(
        sunrise_hooks::should_drop_endpoint("POST", "/channels/4001/typing"),
        "resetting plugin settings must restore enabled=true typing drop rule"
    );

    let hovered = roundtrip(r#"{"cmd":"post-hover","id":"silent-typing-toggle"}"#);
    assert_eq!(hovered["ok"], true);
    assert_eq!(hovered["data"]["direct_hover"], true);
    assert_eq!(
        hovered["data"]["hovered_chatbar_button_id"],
        "silent-typing::silent-typing-toggle"
    );
    assert_eq!(hovered["data"]["chatbar_anim_active"], true);

    let left = roundtrip(r#"{"cmd":"post-leave"}"#);
    assert_eq!(left["ok"], true);
    assert_eq!(left["data"]["chatbar_cleared"], true);
    assert!(left["data"]["hovered_chatbar_button_id"].is_null());

    let pmodal = roundtrip(r#"{"cmd":"open-plugin-modal","id":"silent-typing"}"#);
    assert_eq!(pmodal["ok"], true);
    assert_eq!(pmodal["data"]["opened"], true);
    assert_eq!(
        pmodal["data"]["active_plugin_settings_modal_id"],
        "silent-typing"
    );

    let cmodal = roundtrip(r#"{"cmd":"close-modal"}"#);
    assert_eq!(cmodal["ok"], true);
    assert_eq!(cmodal["data"]["closed"], true);
    assert!(cmodal["data"]["active_modal_id"].is_null());

    let st_metrics = roundtrip(r#"{"cmd":"status"}"#);
    assert_eq!(st_metrics["ok"], true);
    assert!(st_metrics["data"]["last_spliced_chatbar_angle_deg"].is_i64());
    assert!(st_metrics["data"]["settings_grid_columns"].as_u64().unwrap_or(0) >= 1);

    qa_server.stop();
}

#[test]
fn e2e_published_marketplace_installs_silent_typing() {
    let _guard = FULL_SESSION_LOCK.lock();
    sunrise_hooks::clear_all_endpoint_rules();
    let tmp = tempfile::tempdir().expect("tempdir");
    let mut cfg = SunriseSessionConfig::headless(tmp.path());
    cfg.marketplace_dir = Some(repo_root().join("marketplace"));
    let session = SunriseCoreSession::new(cfg).expect("headless core session");
    session.bridge().gpui().install_global_singletons();
    session.install_global_ui_callbacks();
    assert!(session.runtime().js_host().loaded_plugin_ids().is_empty());

    session.install_marketplace_plugin("silent-typing").expect("install silent-typing");
    let has_button = || {
        let buttons = session.bridge().gpui().chatbar.list_buttons();
        buttons.iter().any(|b| b.id == "silent-typing-toggle")
    };
    let blocks_typing = || sunrise_hooks::should_drop_endpoint("POST", "/channels/1/typing");
    assert!(has_button());
    assert!(blocks_typing());

    session.uninstall_marketplace_plugin("silent-typing").expect("uninstall silent-typing");
    assert!(!has_button());
    assert!(!blocks_typing());
}

#[test]
fn e2e_owner_scoped_owned_ui_events_target_unmount_and_extended_settings() {
    let _guard = FULL_SESSION_LOCK.lock();
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = repo_root();
    let mp_dst = tmp.path().join("marketplace");
    copy_dir_all(&root.join("marketplace-all"), &mp_dst);
    let mut cfg = SunriseSessionConfig::headless(tmp.path());
    cfg.marketplace_dir = Some(mp_dst);
    let session = SunriseCoreSession::new(cfg).expect("headless core session");
    session.bridge().gpui().install_global_singletons();
    session.install_global_ui_callbacks();

    let perms = sunrise_abi::PluginPermission::UI_SLOTS | sunrise_abi::PluginPermission::STORAGE_KV;
    let owner_a_manifest = sunrise_abi::PluginManifest {
        id: "owner-a".to_owned(),
        name: "Owner A".to_owned(),
        version: "1.0.0".to_owned(),
        description: "Owner A".to_owned(),
        authors: vec!["Sunrise".to_owned()],
        entry: "owner-a.js".to_owned(),
        builtin: false,
        is_wasm: false,
        permissions: perms,
        subscribed_events: Vec::new(),
    };
    let owner_b_manifest = sunrise_abi::PluginManifest {
        id: "owner-b".to_owned(),
        name: "Owner B".to_owned(),
        version: "1.0.0".to_owned(),
        description: "Owner B".to_owned(),
        authors: vec!["Sunrise".to_owned()],
        entry: "owner-b.js".to_owned(),
        builtin: false,
        is_wasm: false,
        permissions: perms,
        subscribed_events: Vec::new(),
    };

    let owner_a_js = r#"
        globalThis.__sunrise_register({
            settings: {
                def: {
                    apiSecret: { type: 10, title: "Secret", default: "" },
                    hotkey: { type: 9, title: "Hotkey", default: "Ctrl+K" },
                    runAction: { type: 11, title: "Run", default: false },
                    customView: { type: 7, title: "Custom", default: null }
                },
                store: { apiSecret: "", hotkey: "Ctrl+K", runAction: false, customView: null }
            },
            start(ctx) {
                ctx.slots.mount("message.time", "9001", JSON.stringify([{
                    id: 1,
                    widget_type: { Checkbox: { checked: false, label: "Flag", disabled: false } },
                    style: { motion: "Checkbox" },
                    classes: [],
                    on_click: null,
                    on_change: 4101,
                    children: [],
                    bind: { Setting: { plugin_id: "owner-a", key: "apiSecret" } }
                }]));
                ctx.slots.mount("message.time", "9002", JSON.stringify([{
                    id: 1,
                    widget_type: { Badge: "9002" },
                    style: {},
                    classes: [],
                    on_click: null,
                    on_change: null,
                    children: []
                }]));
                ctx.slots.onEvent(4101, function(ev) {
                    ctx.storage.set("a-ev", ev);
                });
                ctx.slots.onEvent(4102, function(ev) {
                    ctx.storage.set("a-close", ev);
                });
                ctx.slots.onEvent(4103, function() {
                    ctx.gui.openModal(JSON.stringify({
                        modal_id: "a-modal",
                        plugin_id: "owner-a",
                        title: "Owner A Modal",
                        body_root: null,
                        body_nodes: [],
                        footer_root: null,
                        footer_nodes: [],
                        on_close: 4102
                    }));
                });
            },
            onSettingChange(key, value) {
                __sunrise_host.storage.set("a-set-" + key, JSON.stringify(value));
            }
        });
    "#;
    let owner_b_js = r#"
        globalThis.__sunrise_register({
            start(ctx) {
                ctx.slots.onEvent(4101, function(ev) {
                    ctx.storage.set("b-leaked", ev);
                });
                ctx.slots.onEvent(4102, function(ev) {
                    ctx.storage.set("b-leaked-close", ev);
                });
            }
        });
    "#;

    session
        .runtime()
        .load_js_plugin_with_broker(
            owner_a_manifest,
            sunrise_runtime::PermissionBroker::from_scopes("owner-a", &["ui:slots", "storage:kv"]).unwrap(),
            owner_a_js,
            "owner-a.js",
        )
        .expect("load owner-a");
    session
        .runtime()
        .dispatch_ui_event("owner-a", 4103, UiEvent::Click)
        .expect("open owner-a modal via click");
    session
        .runtime()
        .load_js_plugin_with_broker(
            owner_b_manifest,
            sunrise_runtime::PermissionBroker::from_scopes("owner-b", &["ui:slots", "storage:kv"]).unwrap(),
            owner_b_js,
            "owner-b.js",
        )
        .expect("load owner-b");

    let (synced_defs, _) = session.sync_plugin_settings_from_js("owner-a");
    assert_eq!(synced_defs.len(), 4);
    assert!(synced_defs.iter().any(|d| d.key == "apiSecret" && d.option_type == SettingOptionType::Secret));
    assert!(synced_defs.iter().any(|d| d.key == "hotkey" && d.option_type == SettingOptionType::Keybind));
    assert!(synced_defs.iter().any(|d| d.key == "runAction" && d.option_type == SettingOptionType::Button));
    assert!(synced_defs.iter().any(|d| d.key == "customView" && d.option_type == SettingOptionType::Custom));
    assert!(session.bridge().plugin_settings_schemas("owner-a").is_some());

    let desc_json = br#"{"id":"core-ui","name":"C","version":"1","description":"u"}"#;
    let push_sec = |out: &mut Vec<u8>, id: u8, payload: &[u8]| {
        out.push(id);
        out.push(payload.len() as u8);
        out.extend_from_slice(payload);
    };
    let mut core_wasm = vec![0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00];
    push_sec(
        &mut core_wasm,
        1,
        &[
            4,
            0x60, 0, 1, 0x7e,
            0x60, 0, 1, 0x7f,
            0x60, 1, 0x7f, 1, 0x7f,
            0x60, 3, 0x7f, 0x7f, 0x7f, 1, 0x7f,
        ],
    );
    push_sec(&mut core_wasm, 3, &[4, 0, 1, 2, 3]);
    push_sec(&mut core_wasm, 5, &[1, 0, 1]);
    let mut exports = vec![5];
    for (name, export_tag, idx) in [
        ("memory", 0x02u8, 0u8),
        ("sunrise_describe", 0x00, 0),
        ("sunrise_on_start", 0x00, 1),
        ("sunrise_alloc", 0x00, 2),
        ("sunrise_on_ui_event", 0x00, 3),
    ] {
        exports.push(name.len() as u8);
        exports.extend_from_slice(name.as_bytes());
        exports.push(export_tag);
        exports.push(idx);
    }
    push_sec(&mut core_wasm, 7, &exports);
    let b0: &[u8] = &[0x42, desc_json.len() as u8, 0x0b];
    let b1: &[u8] = &[0x41, 0x00, 0x0b];
    let b2: &[u8] = &[0x41, 0x80, 0x02, 0x0b];
    let b3: &[u8] = &[0x20, 0x00, 0x41, 0xcd, 0x00, 0x47, 0x0b];
    let mut code = vec![4];
    for body in [b0, b1, b2, b3] {
        code.push((body.len() + 1) as u8);
        code.push(0);
        code.extend_from_slice(body);
    }
    push_sec(&mut core_wasm, 10, &code);
    let mut data = vec![1, 0, 0x41, 0x00, 0x0b, desc_json.len() as u8];
    data.extend_from_slice(desc_json);
    push_sec(&mut core_wasm, 11, &data);

    let wasm_path = tmp.path().join("core_ui.wasm");
    std::fs::write(&wasm_path, &core_wasm).expect("write core wasm");
    session
        .load_wasm_plugin(&["ui:slots"], &wasm_path)
        .expect("load core wasm in session");

    let ev = UiEvent::Submit("s3cr3t".to_owned());
    sunrise_gpui::interaction::emit_owned_ui_event(None, 4101, None, None, ev.clone());
    sunrise_gpui::interaction::apply_bind_target_event(
        &BindTarget::Setting {
            plugin_id: "owner-a".to_owned(),
            key: "apiSecret".to_owned(),
        },
        &ev,
    );
    session
        .runtime()
        .dispatch_owned_ui_event(&OwnedUiEvent {
            plugin_id: "core-ui".to_owned(),
            handler_id: 77,
            surface_id: None,
            node_key: None,
            event: UiEvent::Radio("cozy".to_owned()),
        })
        .expect("core-ui radio event via OwnedUiEvent");

    let _ = session.tick_ui_frame(800.0, 600.0, 1.0, 100, 16, &BoundsTreeSnapshot::new());
    assert!(session.wait_for_ui_jobs(std::time::Duration::from_secs(10)));

    assert_eq!(
        session.bridge().kv_get("owner-a", "a-ev").unwrap().as_deref(),
        Some("{\"Submit\":\"s3cr3t\"}")
    );
    assert!(session.bridge().kv_get("owner-b", "b-leaked").unwrap().is_none());
    assert_eq!(
        session
            .bridge()
            .get_plugin_settings("owner-a")
            .get("apiSecret"),
        Some(&serde_json::json!("s3cr3t"))
    );
    assert_eq!(
        session.bridge().kv_get("owner-a", "a-set-apiSecret").unwrap().as_deref(),
        Some("\"s3cr3t\"")
    );

    session.handle_native_settings_action(
        &sunrise_gpui::native_settings::NativeSettingsAction::CloseCustomModal {
            plugin_id: "owner-a".to_owned(),
            modal_id: "a-modal".to_owned(),
            on_close: Some(4102),
        },
    );
    assert_eq!(
        session.bridge().kv_get("owner-a", "a-close").unwrap().as_deref(),
        Some("\"Dismiss\"")
    );
    assert!(session.bridge().kv_get("owner-b", "b-leaked-close").unwrap().is_none());

    let has_target = |target_id: u64| {
        session
            .bridge()
            .gpui()
            .slots
            .mounted_trees_for_target("message.time", target_id)
            .iter()
            .any(|t| t.plugin_id == "owner-a" && t.target_id == target_id)
    };
    assert!(has_target(9001));
    assert!(has_target(9002));
    session
        .bridge()
        .unmount_slot_target("owner-a", "message.time", Some(9001))
        .expect("unmount target 9001 only");
    assert!(!has_target(9001));
    assert!(has_target(9002));

    session.runtime().unload_plugin("owner-a").expect("unload owner-a");
    assert!(session.bridge().plugin_settings_schemas("owner-a").is_none());
}

#[test]
fn e2e_silent_typing_says_when_it_hid_your_typing_if_asked_to() {
    let _guard = FULL_SESSION_LOCK.lock();
    use std::time::Duration;
    use sunrise_gpui::native_settings::NativeSettingsAction;

    sunrise_hooks::clear_all_endpoint_rules();
    let tmp = tempfile::tempdir().expect("tempdir");
    let session = build_default_session(tmp.path(), None, false, None);
    session.install_global_ui_callbacks();
    let type_something = || {
        sunrise_hooks::report_dropped_request(HttpMethod::Post, "/channels/4001/typing");
        assert!(session.wait_for_ui_jobs(Duration::from_secs(10)));
        session.bridge().notices()
    };

    assert!(type_something().is_empty());
    session.handle_native_settings_action(&NativeSettingsAction::UpdatePluginSetting {
        plugin_id: "silent-typing".to_owned(),
        key: "showNoticeOnBlock".to_owned(),
        value_json: "true".to_owned(),
    });
    let notices = type_something();
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].plugin_id, "silent-typing");
    assert_eq!(notices[0].message, "SilentTyping hid that you are typing");
}

#[test]
fn e2e_closing_a_plugin_dialog_from_javascript_or_by_disabling_the_plugin_does_not_hang() {
    let _guard = FULL_SESSION_LOCK.lock();
    use std::time::Duration;
    use sunrise_gpui::native_settings::{
        active_custom_modal_id, close_active_modal, reset_settings_ui_state_for_tests,
    };

    let tmp = tempfile::tempdir().expect("tempdir");
    let session = SunriseCoreSession::new(SunriseSessionConfig::headless(tmp.path()))
        .expect("headless core session");
    session.bridge().gpui().install_global_singletons();
    session.install_global_ui_callbacks();
    reset_settings_ui_state_for_tests();

    let manifest = sunrise_abi::PluginManifest {
        id: "dialogs".to_owned(),
        name: "Dialogs".to_owned(),
        version: "1.0.0".to_owned(),
        description: "Opens dialogs".to_owned(),
        authors: vec!["Sunrise".to_owned()],
        entry: "dialogs.js".to_owned(),
        builtin: false,
        is_wasm: false,
        permissions: sunrise_abi::PluginPermission::UI_SLOTS
            | sunrise_abi::PluginPermission::STORAGE_KV,
        subscribed_events: Vec::new(),
    };
    let source = r#"
        globalThis.__sunrise_register({
            start(ctx) {
                const open = () => ctx.gui.openModal(JSON.stringify({
                    modal_id: "ask", plugin_id: "dialogs", title: "Ask",
                    body_root: null, body_nodes: [], footer_root: null, footer_nodes: [],
                    on_close: 9201
                }));
                let closed = 0;
                ctx.slots.onEvent(9201, () => ctx.storage.set("closed", String(++closed)));
                ctx.slots.onEvent(9202, () => ctx.gui.closeModal("ask"));
                ctx.slots.onEvent(9203, open);
            }
        });
    "#;
    session
        .runtime()
        .load_js_plugin_with_broker(
            manifest,
            sunrise_runtime::PermissionBroker::from_scopes("dialogs", &["ui:slots", "storage:kv"])
                .unwrap(),
            source,
            "dialogs.js",
        )
        .expect("load dialogs");
    let click = |handler_id| {
        sunrise_gpui::interaction::emit_owned_ui_event(
            Some("dialogs"),
            handler_id,
            None,
            None,
            UiEvent::Click,
        );
        assert!(session.wait_for_ui_jobs(Duration::from_secs(10)), "handler {handler_id} hangs");
    };
    let times_closed = || session.bridge().kv_get("dialogs", "closed").unwrap();

    click(9203);
    assert_eq!(active_custom_modal_id().as_deref(), Some("ask"));
    click(9202);
    assert_eq!(active_custom_modal_id(), None);
    assert_eq!(times_closed().as_deref(), Some("1"));

    click(9203);
    assert!(close_active_modal());
    assert!(session.wait_for_ui_jobs(Duration::from_secs(10)));
    assert_eq!(times_closed().as_deref(), Some("2"));

    click(9203);
    assert_eq!(active_custom_modal_id().as_deref(), Some("ask"));
    session.queue_drawer_command(sunrise_gpui::drawer::DrawerCommand::TogglePlugin {
        plugin_id: "dialogs".to_owned(),
        enabled: false,
    });
    assert!(session.wait_for_ui_jobs(Duration::from_secs(10)), "disabling hangs");
    assert_eq!(active_custom_modal_id(), None);
    assert!(session.runtime().js_host().loaded_plugin_ids().is_empty());
    reset_settings_ui_state_for_tests();
}

#[test]
fn e2e_plugin_buttons_run_once_per_click_and_events_come_after_their_setting() {
    let _guard = FULL_SESSION_LOCK.lock();
    use std::time::Duration;
    use sunrise_abi::BindTarget;
    use sunrise_gpui::interaction::{apply_bind_target_event, emit_owned_ui_event};
    use sunrise_gpui::native_settings::{NativeSettingsAction, reset_settings_ui_state_for_tests};

    let tmp = tempfile::tempdir().expect("tempdir");
    let session = SunriseCoreSession::new(SunriseSessionConfig::headless(tmp.path()))
        .expect("headless core session");
    session.bridge().gpui().install_global_singletons();
    session.install_global_ui_callbacks();
    reset_settings_ui_state_for_tests();

    let manifest = sunrise_abi::PluginManifest {
        id: "buttons".to_owned(),
        name: "Buttons".to_owned(),
        version: "1.0.0".to_owned(),
        description: "Has a button".to_owned(),
        authors: vec!["Sunrise".to_owned()],
        entry: "buttons.js".to_owned(),
        builtin: false,
        is_wasm: false,
        permissions: sunrise_abi::PluginPermission::UI_SLOTS
            | sunrise_abi::PluginPermission::STORAGE_KV,
        subscribed_events: Vec::new(),
    };
    let source = r#"
        const store = { name: "start", run: null };
        let runs = 0;
        let seen = [];
        let kv;
        globalThis.__sunrise_register({
            settings: {
                def: {
                    name: { type: 1, default: "start" },
                    empty: { type: 1 },
                    run: { type: 11 }
                },
                store
            },
            onSettingChange(key, value) {
                store[key] = value;
                if (key === "run") kv.set("runs", String(++runs));
            },
            start(ctx) {
                kv = ctx.storage;
                ctx.slots.onEvent(9301, () => {
                    seen.push(store.name);
                    kv.set("seen", seen.join(","));
                });
            }
        });
    "#;
    session
        .runtime()
        .load_js_plugin_with_broker(
            manifest,
            sunrise_runtime::PermissionBroker::from_scopes("buttons", &["ui:slots", "storage:kv"])
                .unwrap(),
            source,
            "buttons.js",
        )
        .expect("load buttons");
    let done = || assert!(session.wait_for_ui_jobs(Duration::from_secs(10)));
    let read = |key: &str| session.bridge().kv_get("buttons", key).unwrap();

    let bind = BindTarget::Setting {
        plugin_id: "buttons".to_owned(),
        key: "name".to_owned(),
    };
    for text in ["a", "b", "c"] {
        let event = UiEvent::Select(text.to_owned());
        apply_bind_target_event(&bind, &event);
        emit_owned_ui_event(Some("buttons"), 9301, None, None, event);
    }
    done();
    assert_eq!(read("seen").as_deref(), Some("a,b,c"));

    for _ in 0..3 {
        session.handle_native_settings_action(&NativeSettingsAction::RunPluginAction {
            plugin_id: "buttons".to_owned(),
            key: "run".to_owned(),
        });
    }
    done();
    assert_eq!(read("runs").as_deref(), Some("3"));
    session.handle_native_settings_action(&NativeSettingsAction::UpdatePluginSetting {
        plugin_id: "buttons".to_owned(),
        key: "name".to_owned(),
        value_json: "\"d\"".to_owned(),
    });
    let saved = session
        .bridge()
        .storage()
        .configs
        .get("buttons")
        .unwrap()
        .expect("settings are saved");
    assert!(saved.contains("\"name\":\"d\""), "{saved}");
    assert!(!saved.contains("\"run\""), "{saved}");
    assert!(!saved.contains("null"), "{saved}");
}

#[test]
fn e2e_typed_commands_run_in_the_background_and_answer_with_a_notice() {
    let _guard = FULL_SESSION_LOCK.lock();
    use std::time::Duration;
    use sunrise_abi::NoticeLevel;
    use sunrise_core::ui_worker::UiJob;
    use sunrise_gpui::slash_commands::TypedCommand;

    let tmp = tempfile::tempdir().expect("tempdir");
    let session = SunriseCoreSession::new(SunriseSessionConfig::headless(tmp.path()))
        .expect("headless core session");
    session.bridge().gpui().install_global_singletons();
    session.install_global_ui_callbacks();
    session.process_gateway_event(&GatewayEvent {
        name: "CHANNEL_CREATE".to_owned(),
        domain_id: 0,
        payload_json: json!({
            "id": "1300000000000000001",
            "guild_id": "1300000000000000003",
            "type": 0,
            "name": "general"
        })
        .to_string(),
        seq: Some(1),
        synthetic: false,
    });

    let manifest = sunrise_abi::PluginManifest {
        id: "echo".to_owned(),
        name: "Echo".to_owned(),
        version: "1.0.0".to_owned(),
        description: "Has commands".to_owned(),
        authors: vec!["Sunrise".to_owned()],
        entry: "echo.js".to_owned(),
        builtin: false,
        is_wasm: false,
        permissions: sunrise_abi::PluginPermission::COMMANDS,
        subscribed_events: Vec::new(),
    };
    let source = r#"
        const store = { times: 0 };
        globalThis.__sunrise_register({
            settings: { def: { times: { type: 3, default: 0 } }, store },
            start(ctx) {
                const register = (name, options, run) => ctx.commands.register(
                    JSON.stringify({ plugin_id: "echo", name, description: name, options }),
                    (raw) => JSON.stringify(run(JSON.parse(raw)))
                );
                const text = {
                    name: "text", description: "Text", option_type: "String", required: true
                };
                register("where", [], (inv) => {
                    store.times += 1;
                    return { ok: true, reply_text: `in ${inv.guild_id}`, send_content: null };
                });
                register("say", [text], (inv) => ({
                    ok: true, reply_text: null, send_content: JSON.parse(inv.args_json).text
                }));
                register("no", [], () => ({ ok: false, reply_text: "No.", send_content: null }));
                register("crash", [], () => { throw new Error("oh no"); });
            }
        });
    "#;
    session
        .runtime()
        .load_js_plugin_with_broker(
            manifest,
            sunrise_runtime::PermissionBroker::from_scopes("echo", &["commands"]).unwrap(),
            source,
            "echo.js",
        )
        .expect("load echo");

    // Nobody typed these, so what they send has nowhere to go.
    let run = |text: &str| {
        let before = session.bridge().notices().len();
        let command = TypedCommand::new(text, 1_300_000_000_000_000_001);
        session.queue_ui_job(UiJob::RunCommand(command));
        assert!(session.wait_for_ui_jobs(Duration::from_secs(10)));
        let notices = session.bridge().notices();
        notices[before..]
            .iter()
            .map(|notice| {
                assert_eq!(notice.plugin_id, "echo");
                (notice.level, notice.message.clone())
            })
            .collect::<Vec<_>>()
    };
    let failed = |message: &str| vec![(NoticeLevel::Error, message.to_owned())];
    assert_eq!(
        run("/where"),
        [(NoticeLevel::Info, "in 1300000000000000003".to_owned())]
    );
    assert_eq!(
        session.bridge().get_plugin_settings("echo").get("times"),
        Some(&json!(1)),
        "a setting that a command changed is saved"
    );
    assert_eq!(run("/no"), failed("No."));
    assert_eq!(run("/say"), failed("command '/say' missing required option 'text'"));
    assert_eq!(run("/say hi"), failed("Discord did not send the message of /say"));
    let crash = run("/crash");
    assert_eq!(crash.len(), 1);
    assert_eq!(crash[0].0, NoticeLevel::Error);
    assert!(crash[0].1.contains("/crash failed") && crash[0].1.contains("oh no"), "{crash:?}");
    assert_eq!(run("/unknown"), []);
}

#[test]
fn e2e_a_shortcut_runs_its_plugin_and_the_first_plugin_keeps_it() {
    let _guard = FULL_SESSION_LOCK.lock();
    use std::time::Duration;
    use sunrise_gpui::wndproc::intercept_queued_message_with_mods;
    use windows::Win32::Foundation::WPARAM;
    use windows::Win32::UI::WindowsAndMessaging::{MSG, WM_KEYDOWN};

    sunrise_gpui::keybinds::set_keybinds(Vec::new());
    let tmp = tempfile::tempdir().expect("tempdir");
    let session = SunriseCoreSession::new(SunriseSessionConfig::headless(tmp.path()))
        .expect("headless core session");
    session.bridge().gpui().install_global_singletons();
    session.install_global_ui_callbacks();
    let load = |id: &str, shortcut: &str| {
        let manifest = sunrise_abi::PluginManifest {
            id: id.to_owned(),
            name: id.to_owned(),
            version: "1.0.0".to_owned(),
            description: "Has a shortcut".to_owned(),
            authors: vec!["Sunrise".to_owned()],
            entry: format!("{id}.js"),
            builtin: false,
            is_wasm: false,
            permissions: sunrise_abi::PluginPermission::KEYBINDS,
            subscribed_events: Vec::new(),
        };
        // Both use the same handler number, as plugins do.
        let source = format!(
            r#"globalThis.__sunrise_register({{
                start(ctx) {{
                    ctx.slots.onEvent(7, () => ctx.log("info", "pressed"));
                    ctx.keybinds.register(JSON.stringify({{
                        action_id: "go", plugin_id: "", label: "Go", shortcut: "{shortcut}",
                        handler_id: 7
                    }}));
                }}
            }});"#
        );
        let broker = sunrise_runtime::PermissionBroker::from_scopes(id, &["keybinds"]).unwrap();
        session
            .runtime()
            .load_js_plugin_with_broker(manifest, broker, &source, &format!("{id}.js"))
    };
    let pressed_by = || {
        let mut msg = MSG {
            message: WM_KEYDOWN,
            wParam: WPARAM(b'Q'.into()),
            ..Default::default()
        };
        let before = session.bridge().plugin_logs().len();
        let is_taken = intercept_queued_message_with_mods(&mut msg, true, true, false);
        assert!(session.wait_for_ui_jobs(Duration::from_secs(10)));
        let logs = session.bridge().plugin_logs();
        let ran: Vec<String> = logs[before..]
            .iter()
            .filter(|entry| entry.message == "pressed")
            .map(|entry| entry.plugin_id.clone())
            .collect();
        assert_eq!(is_taken, !ran.is_empty());
        ran
    };

    assert!(pressed_by().is_empty());
    load("first", "ctrl-shift-q").expect("load first");
    load("second", "Shift+Ctrl+Q").expect("load second");
    assert_eq!(pressed_by(), ["first"]);
    let warned = session.bridge().plugin_logs();
    assert!(
        warned
            .iter()
            .any(|entry| entry.plugin_id == "second" && entry.message.contains("belongs to first")),
        "{warned:?}"
    );

    let _ = session.runtime().unload_plugin("first");
    assert_eq!(pressed_by(), ["second"]);
    let _ = session.runtime().unload_plugin("second");
    assert!(pressed_by().is_empty());

    let error = load("third", "q").expect_err("typing would trigger it").to_string();
    assert!(error.contains("without ctrl or alt"), "{error}");
}

#[test]
fn e2e_what_a_plugin_changes_itself_is_kept_and_disabled_wasm_plugins_stay_off() {
    let _guard = FULL_SESSION_LOCK.lock();
    use sunrise_gpui::native_settings::NativeSettingsAction;
    sunrise_hooks::clear_all_endpoint_rules();
    let tmp = tempfile::tempdir().expect("tempdir");
    let is_hiding = || sunrise_hooks::should_drop_endpoint("POST", "/channels/4001/typing");
    let click = |session: &SunriseCoreSession| {
        let buttons = session.bridge().gpui().chatbar.list_buttons();
        let button = buttons.iter().find(|b| b.id == "silent-typing-toggle").expect("button");
        session.handle_chatbar_button_click(&button.id, button.handler_id);
    };
    {
        let session = build_default_session(tmp.path(), None, false, None);
        assert!(is_hiding());
        session.handle_native_settings_action(&NativeSettingsAction::UpdatePluginSetting {
            plugin_id: "silent-typing".to_owned(),
            key: "showNoticeOnBlock".to_owned(),
            value_json: "true".to_owned(),
        });
        click(&session);
        assert!(!is_hiding(), "the click was undone by the saved settings");
        click(&session);
        assert!(is_hiding());
        click(&session);
        assert!(!is_hiding());
    }
    sunrise_hooks::clear_all_endpoint_rules();

    let wasm_dir = tmp.path().join("wasm");
    std::fs::create_dir_all(&wasm_dir).unwrap();
    std::fs::copy(
        repo_root().join(
            "plugins/wasm-code-highlight/target/wasm32-unknown-unknown/release/sunrise_wasm_code_highlight.wasm",
        ),
        wasm_dir.join("my_copy.wasm"),
    )
    .expect("built wasm plugin");
    let session = build_default_session(tmp.path(), None, false, None);
    assert!(!is_hiding(), "the choice is gone after a restart");
    let settings = session.bridge().get_plugin_settings("silent-typing");
    assert_eq!(settings.get("enabled"), Some(&json!(false)));
    assert_eq!(settings.get("showNoticeOnBlock"), Some(&json!(true)));

    let is_running = || {
        let ids = session.runtime().wasm_host().loaded_plugin_ids();
        ids.contains(&"code-highlight".to_owned())
    };
    let configs = &session.bridge().storage().configs;
    configs.set("code-highlight", r#"{"palette":"gruvbox"}"#).expect("save");
    session.load_wasm_plugins_from_dir(&wasm_dir).expect("load");
    assert!(is_running());
    let host = session.runtime().wasm_host();
    let paint = || host.transform_code_block("code-highlight", "rust", "let x = 1;").expect("paint");
    let saved = paint();
    host.on_setting_change("code-highlight", "palette", "\"midnight\"").expect("setting");
    assert_ne!(saved, paint(), "it did not get its saved settings");
    host.on_setting_change("code-highlight", "palette", "\"gruvbox\"").expect("setting");
    assert_eq!(saved, paint());
    let run = || session.execute_command("/highlight code:x language:CSS", Some(4001), None).expect("run");
    assert!(run().expect("a result").ok);
    session.handle_native_settings_action(&NativeSettingsAction::TogglePlugin {
        plugin_id: "code-highlight".to_owned(),
        next_enabled: false,
    });
    assert!(!is_running());
    assert!(run().is_none(), "a disabled plugin kept its command");
    session.load_wasm_plugins_from_dir(&wasm_dir).expect("load again");
    assert!(!is_running(), "a disabled plugin came back");
    assert!(run().is_none());
    let drawer = session.bridge().gpui().drawer.lock();
    let entry = drawer.plugins.iter().find(|p| p.manifest.id == "code-highlight");
    assert!(!entry.expect("still listed").enabled);
}

fn build_echo_plugin(edit: impl Fn(&str) -> String) -> Vec<u8> {
    let mut resolve = wit_parser::Resolve::default();
    let package = resolve.push_file(repo_root().join("wit/sunrise-plugin.wit")).expect("wit");
    let world = resolve.select_world(&[package], Some("sunrise-plugin")).expect("world");
    let source = edit(include_str!("../../sunrise-runtime/tests/command_plugin.wat"));
    let mut module = wat::parse_str(source).expect("wat");
    let encoding = wit_component::StringEncoding::UTF8;
    wit_component::embed_component_metadata(&mut module, &resolve, world, encoding).expect("metadata");
    let encoder = wit_component::ComponentEncoder::default().module(&module).expect("module");
    encoder.validate(true).encode().expect("component")
}

fn has_text(node: &sunrise_gpui::ui_kit::RetainedNode, text: &str) -> bool {
    matches!(&node.content, sunrise_gpui::ui_kit::UiContent::Text(shown) if shown.contains(text))
        || node.children.iter().any(|child| has_text(child, text))
}

#[test]
fn e2e_wasm_plugins_get_the_permissions_that_someone_allowed() {
    let _guard = FULL_SESSION_LOCK.lock();
    use std::time::Duration;
    use sunrise_gpui::native_settings::{
        SunriseSettingsTab, build_settings_page, dispatch_native_settings_hit,
        reset_settings_ui_state_for_tests, set_active_settings_tab,
    };

    let asks_for_nothing = build_echo_plugin(|source| {
        source.replace(r#""\58\01\00\00\01\00\00\00""#, r#""\58\01\00\00\00\00\00\00""#)
    });
    let sends = build_echo_plugin(str::to_owned);
    let asks_for = |scope: &str| {
        build_echo_plugin(|source| {
            let len = format!(r"\48\01\00\00\{:02x}\00\00\00", scope.len());
            source.replace("rest:send", scope).replace(r"\48\01\00\00\09\00\00\00", &len)
        })
    };
    let writes = asks_for("rest:write");
    let has_typo = asks_for("rest:sent");

    let tmp = tempfile::tempdir().expect("tempdir");
    let wasm_dir = tmp.path().join("wasm");
    std::fs::create_dir_all(&wasm_dir).unwrap();
    let transport = Arc::new(RecordingRestTransport::default());
    let start = || {
        let session = build_default_session(tmp.path(), Some(transport.clone()), false, None);
        session.install_global_ui_callbacks();
        reset_settings_ui_state_for_tests();
        set_active_settings_tab(SunriseSettingsTab::Plugins);
        session
    };
    let load = |session: &SunriseCoreSession, plugin: &[u8]| {
        std::fs::write(wasm_dir.join("echo.wasm"), plugin).unwrap();
        session.load_wasm_plugins_from_dir(&wasm_dir).expect("load")
    };
    let click = |session: &SunriseCoreSession| {
        assert!(dispatch_native_settings_hit("sunrise-plugin-toggle-echo"));
        assert!(session.wait_for_ui_jobs(Duration::from_secs(10)));
    };
    let shows = |text: &str| has_text(&build_settings_page(), text);
    let has_sent = |session: &SunriseCoreSession| {
        transport.requests.lock().clear();
        let result = session.execute_command("/echo times:Twice", Some(15), Some(1)).expect("run");
        let requests = transport.requests.lock();
        assert!(requests.iter().all(|request| request.path == "/users/@me"));
        result.map(|_| requests.len())
    };
    let notices = |session: &SunriseCoreSession| {
        let notices = session.bridge().notices();
        notices.iter().filter(|notice| notice.plugin_id == "echo").count()
    };
    let public = "Load public things from Discord";
    let write = "Send requests to Discord without your login";

    let session = start();
    load(&session, &asks_for_nothing);
    assert_eq!(has_sent(&session), Some(0), "it did not ask");
    assert!(!shows(public));

    assert_eq!(load(&session, &sends), ["echo"]);
    assert_eq!(has_sent(&session), None, "nobody allowed it");
    assert!(shows(public) && !shows(write));
    assert!(shows("echo"), "it has no name, so its id has to do");
    assert_eq!(notices(&session), 1);
    load(&session, &sends);
    assert_eq!(notices(&session), 1, "once is enough");
    session.queue_drawer_command(sunrise_gpui::drawer::DrawerCommand::TogglePlugin {
        plugin_id: "echo".to_owned(),
        enabled: true,
    });
    assert!(session.wait_for_ui_jobs(Duration::from_secs(10)));
    assert_eq!(has_sent(&session), None, "the drawer does not say what it asks for");

    click(&session);
    assert_eq!(has_sent(&session), Some(1));
    assert!(!shows(public));
    click(&session);
    assert_eq!(has_sent(&session), None);
    click(&session);
    assert_eq!(has_sent(&session), Some(1), "it was allowed before");
    drop(session);

    let session = start();
    load(&session, &sends);
    assert_eq!(has_sent(&session), Some(1), "it was allowed before the restart");
    load(&session, &writes);
    assert_eq!(has_sent(&session), None, "it asks for more now");
    assert!(shows(write) && !shows(public));
    click(&session);
    assert_eq!(has_sent(&session), Some(1));

    assert!(load(&session, &has_typo).is_empty());
    load(&session, &sends);
    assert_eq!(has_sent(&session), None, "whoever puts it back has to allow it again");
}

#[test]
fn e2e_plugins_are_updated_when_discord_starts() {
    let _guard = FULL_SESSION_LOCK.lock();
    use std::time::Duration;
    use sunrise_gpui::native_settings::NativeSettingsAction;

    let tmp = tempfile::tempdir().expect("tempdir");
    let session = build_default_session(tmp.path(), None, false, None);
    let index_path = tmp.path().join("marketplace/index.json");
    let edit = |change: &dyn Fn(&mut Value)| {
        let mut index: Value =
            serde_json::from_slice(&std::fs::read(&index_path).unwrap()).unwrap();
        let plugins = index["plugins"].as_array_mut().unwrap();
        change(plugins.iter_mut().find(|p| p["id"] == "quick-reply").unwrap());
        std::fs::write(&index_path, index.to_string()).unwrap();
        session.refresh_marketplace().unwrap();
    };
    let version_after_start = || {
        session.update_plugins();
        assert!(session.wait_for_ui_jobs(Duration::from_secs(10)));
        let installed = session.marketplace().list_installed().unwrap();
        installed.iter().find(|p| p.id == "quick-reply").unwrap().version.clone()
    };
    let set_auto_update = |is_on| {
        let action = NativeSettingsAction::SetPluginAutoUpdate { is_on };
        session.handle_native_settings_action(&action);
    };

    session.refresh_marketplace().unwrap();
    session.install_marketplace_plugin("quick-reply").unwrap();
    edit(&|plugin| plugin["version"] = "97.0.0".into());
    assert_eq!(version_after_start(), "97.0.0");
    edit(&|plugin| plugin["version"] = "98.0.0".into());
    set_auto_update(false);
    assert_eq!(version_after_start(), "97.0.0");
    set_auto_update(true);
    assert_eq!(version_after_start(), "98.0.0");

    edit(&|plugin| {
        plugin["version"] = "99.0.0".into();
        plugin["permissions"].as_array_mut().unwrap().push("EXTERNAL_FETCH".into());
    });
    assert_eq!(version_after_start(), "98.0.0", "the user has to allow more");

    edit(&|plugin| {
        plugin["version"] = "100.0.0".into();
        plugin["permissions"]
            .as_array_mut()
            .unwrap()
            .retain(|p| p != "EXTERNAL_FETCH");
        plugin["bundle_path_or_url"] = "packages/missing-quick-reply.js".into();
    });
    assert_eq!(
        version_after_start(),
        "98.0.0",
        "a failed download keeps the previous version"
    );
    assert!(
        !session.has_pending_marketplace_install("quick-reply"),
        "a failed startup update must not leave the plugin in wanted_installs"
    );
}

#[test]
fn e2e_installed_plugins_can_be_updated_and_removed_after_they_left_the_catalog() {
    let _guard = FULL_SESSION_LOCK.lock();
    use std::time::Duration;
    use sunrise_gpui::native_settings::{
        SunriseSettingsTab, build_settings_page, dispatch_native_settings_hit,
        reset_settings_ui_state_for_tests, set_active_settings_tab,
    };

    let tmp = tempfile::tempdir().expect("tempdir");
    let session = build_default_session(tmp.path(), None, false, None);
    session.install_global_ui_callbacks();
    let index_path = tmp.path().join("marketplace/index.json");
    let edit_catalog = |edit: &dyn Fn(&mut Vec<Value>)| {
        let mut index: Value =
            serde_json::from_slice(&std::fs::read(&index_path).unwrap()).unwrap();
        edit(index["plugins"].as_array_mut().unwrap());
        std::fs::write(&index_path, index.to_string()).unwrap();
        session.refresh_marketplace().unwrap();
    };
    let click = |id: &str| {
        assert!(dispatch_native_settings_hit(id), "{id}");
        assert!(session.wait_for_ui_jobs(Duration::from_secs(10)));
    };
    let install = || {
        click("sunrise-market-install-quick-reply");
        // The progress bar would stay for a moment.
        sunrise_gpui::animations::global_motion_engine().lock().cancel_install("quick-reply");
    };
    let toggle = || click("sunrise-plugin-toggle-quick-reply");
    let is_running = || {
        session
            .runtime()
            .js_host()
            .loaded_plugin_ids()
            .contains(&"quick-reply".to_owned())
    };
    let version = || {
        let installed = session.marketplace().list_installed().unwrap();
        installed.iter().find(|p| p.id == "quick-reply").map(|p| p.version.clone())
    };
    reset_settings_ui_state_for_tests();
    set_active_settings_tab(SunriseSettingsTab::Marketplace);
    let has_install_button =
        || build_settings_page().contains_id("sunrise-market-install-quick-reply");
    let has_card = || build_settings_page().contains_id("sunrise-market-open-quick-reply");

    assert!(has_install_button());
    install();
    assert!(is_running());
    assert!(!has_install_button());

    let set_version = |new: &'static str| {
        edit_catalog(&move |plugins| {
            let plugin = plugins.iter_mut().find(|p| p["id"] == "quick-reply").unwrap();
            plugin["version"] = new.into();
        });
    };
    set_version("0.0.1");
    assert!(!has_install_button(), "an older version is not an update");
    set_version("99.0.0");
    assert!(has_install_button());

    toggle();
    assert!(!is_running());
    install();
    assert_eq!(version().as_deref(), Some("99.0.0"));
    assert!(!is_running(), "an update must not turn a plugin on");
    assert!(!has_install_button());
    toggle();
    assert!(is_running());

    // Without GitHub every change counts, for people who write a plugin.
    let set_code = |code: &str| {
        let name = "packages/quick-reply/test.js";
        std::fs::write(tmp.path().join("marketplace").join(name), code).unwrap();
        let sha256 = sunrise_data::compute_sha256_hex(code.as_bytes());
        edit_catalog(&move |plugins| {
            let plugin = plugins.iter_mut().find(|p| p["id"] == "quick-reply").unwrap();
            plugin["bundle_path_or_url"] = name.into();
            plugin["sha256"] = sha256.as_str().into();
        });
    };
    set_code("export default { id: 'quick-reply', start() {} };");
    assert!(has_install_button());
    install();
    assert!(is_running());
    assert!(!has_install_button());

    // This one cannot start. The page shows that, and lets go of it.
    set_code("throw new Error('broken');");
    install();
    assert!(!is_running());
    assert!(!has_install_button());
    {
        let drawer = session.bridge().gpui().drawer.lock();
        assert!(!drawer.plugins.iter().any(|p| p.manifest.id == "quick-reply" && p.enabled));
    }

    edit_catalog(&|plugins| plugins.retain(|p| p["id"] != "quick-reply"));
    assert!(has_card());
    click("sunrise-overflow-item-uninstall-quick-reply");
    assert_eq!(version(), None);
    assert!(!is_running());
    assert!(!has_card());
    reset_settings_ui_state_for_tests();
}

#[test]
fn e2e_a_message_that_discord_reads_reaches_the_store_and_the_plugins() {
    let _guard = FULL_SESSION_LOCK.lock();
    let tmp = tempfile::tempdir().expect("tempdir");
    let session =
        SunriseCoreSession::new(SunriseSessionConfig::headless(tmp.path())).expect("create session");
    let permissions = sunrise_core::session::parse_permission_names(&[
        "STORE_READ".to_owned(),
        "STORAGE_KV".to_owned(),
    ]);
    session
        .runtime()
        .load_js_plugin(
            sunrise_abi::PluginManifest {
                id: "history".to_owned(),
                name: "history".to_owned(),
                version: "1.0.0".to_owned(),
                description: String::new(),
                authors: Vec::new(),
                entry: "index.js".to_owned(),
                builtin: true,
                is_wasm: false,
                permissions,
                subscribed_events: Vec::new(),
            },
            "({ id: 'history', start(ctx) { ctx.host.messages.onLoaded((json) => ctx.storage.set('loaded', json)); } })",
            "history.js",
        )
        .expect("load plugin");

    let message = json!({
        "id": "70",
        "channel_id": "4001",
        "author": { "id": "1002", "username": "friend_one" },
        "content": "from before the start",
        "timestamp": "2026-12-20T12:00:00.000Z"
    });
    session.take_loaded_message(&message.to_string());
    session.take_loaded_message("not a message");
    assert_eq!(session.bridge().get_message(70).expect("stored").content, "from before the start");
    let loaded = session.bridge().kv_get("history", "loaded").expect("kv_get").expect("plugin was called");
    assert_eq!(serde_json::from_str::<Value>(&loaded).expect("json"), json!([message]));
}

#[test]
fn e2e_keys_that_people_type_in_never_reach_the_settings_file() {
    let _guard = FULL_SESSION_LOCK.lock();
    use sunrise_gpui::native_settings::NativeSettingsAction;
    let tmp = tempfile::tempdir().expect("tempdir");
    let source = r#"
        const store = { apiKey: "", language: "en" };
        globalThis.__sunrise_register({
            settings: {
                def: { apiKey: { type: 10, default: "" }, language: { type: 1, default: "en" } },
                store,
            },
            start() {},
            onSettingChange(key, value) { store[key] = value; }
        });
    "#;
    let start = || {
        let session = SunriseCoreSession::new(SunriseSessionConfig::headless(tmp.path()))
            .expect("headless core session");
        let manifest = sunrise_abi::PluginManifest {
            id: "keyed".to_owned(),
            name: "Keyed".to_owned(),
            version: "1.0.0".to_owned(),
            description: "Has a key".to_owned(),
            authors: vec!["Sunrise".to_owned()],
            entry: "keyed.js".to_owned(),
            builtin: false,
            is_wasm: false,
            permissions: sunrise_abi::PluginPermission::empty(),
            subscribed_events: Vec::new(),
        };
        let broker = sunrise_runtime::PermissionBroker::from_scopes("keyed", &[]).unwrap();
        session
            .runtime()
            .load_js_plugin_with_broker(manifest, broker, source, "keyed.js")
            .expect("load keyed");
        session
    };
    let in_plugin = |session: &SunriseCoreSession| {
        session
            .runtime()
            .js_host()
            .eval_plugin_script("keyed", "__sunrise_plugin.settings.store.apiKey")
            .unwrap()
    };
    let file = || std::fs::read_to_string(tmp.path().join("config/keyed.json")).unwrap();

    let session = start();
    for (key, value) in [("apiKey", "made-up-key-1234"), ("language", "de")] {
        session.handle_native_settings_action(&NativeSettingsAction::UpdatePluginSetting {
            plugin_id: "keyed".to_owned(),
            key: key.to_owned(),
            value_json: json!(value).to_string(),
        });
    }
    assert_eq!(in_plugin(&session), "made-up-key-1234");
    assert_eq!(file(), r#"{"language":"de"}"#);
    drop(session);

    let session = start();
    assert_eq!(in_plugin(&session), "", "nothing was read yet");
    session.sync_plugin_settings_from_js("keyed");
    assert_eq!(in_plugin(&session), "made-up-key-1234");
}

#[test]
fn e2e_a_plugin_with_bigint_settings_starts_and_shows_them() {
    let _guard = FULL_SESSION_LOCK.lock();
    let tmp = tempfile::tempdir().expect("tempdir");
    let session = SunriseCoreSession::new(SunriseSessionConfig::headless(tmp.path()))
        .expect("headless core session");
    let manifest = sunrise_abi::PluginManifest {
        id: "big".to_owned(),
        name: "Big".to_owned(),
        version: "1.0.0".to_owned(),
        description: "Has large numbers".to_owned(),
        authors: vec!["Sunrise".to_owned()],
        entry: "big.js".to_owned(),
        builtin: false,
        is_wasm: false,
        permissions: sunrise_abi::PluginPermission::empty(),
        subscribed_events: Vec::new(),
    };
    let source = r#"
        import { OptionType, definePlugin, definePluginSettings } from "@sunrise/sdk";
        const settings = definePluginSettings({
            server: { type: OptionType.BIGINT, default: 1300000000000000001n },
            list: { type: OptionType.CUSTOM, default: { ids: [1300000000000000003n] } },
            name: { type: OptionType.STRING, default: "a" },
        });
        export default definePlugin({ id: "big", name: "Big", description: "", settings });
    "#;
    let broker = sunrise_runtime::PermissionBroker::from_scopes("big", &[]).unwrap();
    session
        .runtime()
        .load_js_plugin_with_broker(manifest, broker, source, "big.js")
        .expect("load big");

    let schema = session.bridge().plugin_settings_schemas("big").expect("a schema");
    assert_eq!(schema[0].default_json, "1300000000000000001");
    let (defs, values) = session.sync_plugin_settings_from_js("big");
    assert_eq!(defs[0].default_json, "1300000000000000001");
    assert_eq!(values["server"], json!(1_300_000_000_000_000_001_i64));
    assert_eq!(values["list"], json!({ "ids": ["1300000000000000003"] }));
    assert_eq!(values["name"], json!("a"));
}

#[test]
fn e2e_boot_loops_batch_snapshot_syncs_and_unchanged_clicks_skip_rebuilds() {
    let _guard = FULL_SESSION_LOCK.lock();
    use std::time::Instant;
    use sunrise_gpui::chatbar::ChatbarButtonSpec;

    let tmp = tempfile::tempdir().expect("tempdir");

    // 1. Multi-WASM and multi-theme directory loads each trigger a single snapshot sync.
    let wasm_dir = tmp.path().join("wasm_batch");
    std::fs::create_dir_all(&wasm_dir).unwrap();
    for id in ["echo-a", "echo-b", "echo-c"] {
        let bytes = build_echo_plugin(|wat| {
            wat.replace("\"echo\"", &format!("\"{id}\""))
                .replace(r"\00\01\00\00\04\00\00\00", r"\00\01\00\00\06\00\00\00")
        });
        std::fs::write(wasm_dir.join(format!("{id}.wasm")), bytes).unwrap();
    }

    let themes_dir = tmp.path().join("themes_batch");
    std::fs::create_dir_all(&themes_dir).unwrap();
    for idx in 0..4 {
        std::fs::write(
            themes_dir.join(format!("theme-{idx}.sunrise.css")),
            format!(":root {{ --sunrise-test-{idx}: #112233; }}\n"),
        )
        .unwrap();
    }

    let session =
        SunriseCoreSession::new(SunriseSessionConfig::headless(tmp.path())).expect("session");
    let before_wasm = session.snapshot_sync_count();
    let t0 = Instant::now();
    let mut loaded_wasm = session.load_wasm_plugins_from_dir(&wasm_dir).expect("load wasm dir");
    let wasm_elapsed = t0.elapsed();
    loaded_wasm.sort();
    assert_eq!(loaded_wasm, ["echo-a", "echo-b", "echo-c"]);
    assert_eq!(
        session.snapshot_sync_count() - before_wasm,
        1,
        "load_wasm_plugins_from_dir must batch snapshot sync to 1 rebuild"
    );

    let before_themes = session.snapshot_sync_count();
    let t1 = Instant::now();
    let loaded_themes = session
        .load_themes_from_dir(&themes_dir, false)
        .expect("load themes dir");
    let themes_elapsed = t1.elapsed();
    assert_eq!(loaded_themes.len(), 4);
    assert_eq!(
        session.snapshot_sync_count() - before_themes,
        1,
        "load_themes_from_dir must batch snapshot sync to 1 rebuild"
    );

    // Single-file loaders still sync immediately.
    let before_single_theme = session.snapshot_sync_count();
    session
        .load_theme_file(&themes_dir.join("theme-0.sunrise.css"), true)
        .expect("load single theme");
    assert_eq!(session.snapshot_sync_count() - before_single_theme, 1);

    let before_single_wasm = session.snapshot_sync_count();
    session
        .load_wasm_plugin(&["ui:slots", "commands"], &wasm_dir.join("echo-a.wasm"))
        .expect("load single wasm");
    assert_eq!(session.snapshot_sync_count() - before_single_wasm, 1);

    // 2. Repeated handle_plugin_click skips snapshot rebuilds when settings do not change,
    //    and rebuilds once when a click mutates plugin settings.
    let click_plugin_source = r#"
        const store = { toggled: false };
        globalThis.__sunrise_register({
            settings: {
                def: { toggled: { type: 0, default: false } },
                store,
            },
            start() {},
            onUiEvent(handlerId) {
                if (handlerId === 9002) {
                    store.toggled = !store.toggled;
                }
            },
        });
    "#;
    let manifest = sunrise_abi::PluginManifest {
        id: "click-bench".to_owned(),
        name: "ClickBench".to_owned(),
        version: "1.0.0".to_owned(),
        description: "Click benchmark plugin".to_owned(),
        authors: vec!["Sunrise".to_owned()],
        entry: "click-bench.js".to_owned(),
        builtin: false,
        is_wasm: false,
        permissions: sunrise_abi::PluginPermission::empty(),
        subscribed_events: Vec::new(),
    };
    let broker = sunrise_runtime::PermissionBroker::from_scopes("click-bench", &[]).unwrap();
    session
        .runtime()
        .load_js_plugin_with_broker(manifest.clone(), broker, click_plugin_source, "click-bench.js")
        .expect("load click-bench");
    {
        let (defs, vals) = session.sync_plugin_settings_from_js("click-bench");
        let mut drawer = session.bridge().gpui().drawer.lock();
        drawer.plugins.push(sunrise_gpui::drawer::DrawerPluginEntry {
            manifest,
            enabled: true,
            settings_defs: defs,
            settings_values: vals,
        });
    }
    session
        .bridge()
        .gpui()
        .chatbar
        .upsert_button(ChatbarButtonSpec::custom_svg(
            "click-bench-noop",
            "click-bench",
            "Noop",
            "",
            None,
            false,
            Some(9001),
        ));
    session
        .bridge()
        .gpui()
        .chatbar
        .upsert_button(ChatbarButtonSpec::custom_svg(
            "click-bench-toggle",
            "click-bench",
            "Toggle",
            "",
            None,
            false,
            Some(9002),
        ));
    session.sync_native_settings_snapshot();

    let before_noop_clicks = session.snapshot_sync_count();
    let t2 = Instant::now();
    for _ in 0..50 {
        session.handle_plugin_click(9001);
    }
    let noop_clicks_elapsed = t2.elapsed();
    assert_eq!(
        session.snapshot_sync_count() - before_noop_clicks,
        0,
        "unchanged handle_plugin_click must skip snapshot rebuilds"
    );

    let before_mutating_click = session.snapshot_sync_count();
    session.handle_plugin_click(9002);
    assert_eq!(
        session.snapshot_sync_count() - before_mutating_click,
        1,
        "mutating handle_plugin_click must rebuild snapshot once"
    );
    assert_eq!(
        session.bridge().get_plugin_settings("click-bench").get("toggled"),
        Some(&json!(true))
    );
    {
        let drawer = session.bridge().gpui().drawer.lock();
        let entry = drawer
            .plugins
            .iter()
            .find(|p| p.manifest.id == "click-bench")
            .expect("click-bench in drawer");
        assert_eq!(entry.settings_values.get("toggled"), Some(&json!(true)));
    }

    eprintln!(
        "batch_boot_and_clicks metrics: wasm_dir(3)={wasm_elapsed:?}, themes_dir(4)={themes_elapsed:?}, 50_noop_clicks={noop_clicks_elapsed:?}"
    );
}

#[test]
fn e2e_multi_source_watcher_reload_batch_upsert_and_metrics() {
    let _guard = FULL_SESSION_LOCK.lock();
    use std::time::Instant;
    use sunrise_css::compile_stylesheet_call_count;

    let tmp = tempfile::tempdir().expect("tempdir");
    let css_dir = tmp.path().join("watched_themes");
    std::fs::create_dir_all(&css_dir).expect("create watched_themes");

    let build_css = |file_idx: usize, color: &str| {
        let mut out = format!("@layer user {{ :root {{ --bg-primary: {color}; }}\n");
        for rule_idx in 0..200 {
            out.push_str(&format!(
                "#node-{file_idx}-{rule_idx} {{ padding: {}px; }}\n",
                (rule_idx % 16) + 1
            ));
        }
        out.push_str("}\n");
        out
    };

    let mut sources = Vec::with_capacity(10);
    for i in 0..10 {
        let path = css_dir.join(format!("sheet-{i:02}.sunrise.css"));
        std::fs::write(&path, build_css(i, &format!("#1010{:02x}", i + 1))).expect("write css");
        sources.push(WatchSource {
            id: format!("watched-{i:02}"),
            path,
            layer: LayerOrder::User,
            is_legacy_theme: false,
            alias_map: None,
        });
    }

    let session =
        SunriseCoreSession::new(SunriseSessionConfig::headless(tmp.path())).expect("session");
    let gpui = session.bridge().gpui().clone();

    // 1. Initial start_stylesheet_watcher: 10 compilations, 1 rebuild_selector_index, 1 side-effects pass.
    let compiles_before_start = compile_stylesheet_call_count();
    let rebuilds_before_start = gpui.scope_tree.read().selector_index_rebuild_count();
    let effects_before_start = gpui.stylesheet_side_effects_count();
    let t_start = Instant::now();
    session
        .start_stylesheet_watcher(sources.clone(), Duration::from_secs(60))
        .expect("start_stylesheet_watcher");
    let start_elapsed = t_start.elapsed();
    let start_compiles = compile_stylesheet_call_count() - compiles_before_start;
    let start_rebuilds = gpui.scope_tree.read().selector_index_rebuild_count() - rebuilds_before_start;
    let start_effects = gpui.stylesheet_side_effects_count() - effects_before_start;

    // 2. Manual reload_watched_stylesheets_now after editing the last watched file.
    std::fs::write(&sources[9].path, build_css(9, "#334455")).expect("update sheet-09");
    let compiles_before_reload = compile_stylesheet_call_count();
    let rebuilds_before_reload = gpui.scope_tree.read().selector_index_rebuild_count();
    let effects_before_reload = gpui.stylesheet_side_effects_count();
    let t_reload = Instant::now();
    let compile_us = session
        .reload_watched_stylesheets_now()
        .expect("reload_watched_stylesheets_now")
        .expect("compile_us");
    let reload_elapsed = t_reload.elapsed();
    let reload_compiles = compile_stylesheet_call_count() - compiles_before_reload;
    let reload_rebuilds =
        gpui.scope_tree.read().selector_index_rebuild_count() - rebuilds_before_reload;
    let reload_effects = gpui.stylesheet_side_effects_count() - effects_before_reload;

    eprintln!(
        "watcher_10x200 metrics: start_elapsed={start_elapsed:?} (compiles={start_compiles}, rebuilds={start_rebuilds}, side_effects={start_effects}); reload_elapsed={reload_elapsed:?} (compile_us={compile_us}, compiles={reload_compiles}, rebuilds={reload_rebuilds}, side_effects={reload_effects})"
    );

    assert_eq!(start_compiles, 10, "initial start should compile each watched file once");
    assert_eq!(start_rebuilds, 1, "initial start should rebuild SelectorIndex once");
    assert_eq!(start_effects, 1, "initial start should apply side effects once");

    assert_eq!(reload_compiles, 10, "reload should compile each watched file once (not 2N)");
    assert_eq!(reload_rebuilds, 1, "reload should rebuild SelectorIndex once in GPUI");
    assert_eq!(reload_effects, 1, "reload should apply side effects once in GPUI");

    // Verify all 10 individual stylesheet IDs are preserved (no stale watched-bundle entry).
    let ids = gpui.list_stylesheet_ids();
    assert_eq!(ids.len(), 10, "expected 10 individual stylesheet IDs, got {ids:?}");
    for i in 0..10 {
        assert!(ids.contains(&format!("watched-{i:02}")), "missing watched-{i:02}");
    }
    assert_eq!(
        gpui.seams.theme_tokens.read().background_primary,
        [0x33, 0x44, 0x55, 255]
    );
    assert_eq!(gpui.scope_tree.read().merged_stylesheet().rules.len(), 2000);

    // 3. Transient error (missing file) retains previous GPUI state and skips GPUI upsert.
    std::fs::remove_file(&sources[9].path).expect("remove sheet-09");
    let rebuilds_before_err = gpui.scope_tree.read().selector_index_rebuild_count();
    let effects_before_err = gpui.stylesheet_side_effects_count();
    assert!(session.reload_watched_stylesheets_now().is_err());
    assert_eq!(
        gpui.scope_tree.read().selector_index_rebuild_count() - rebuilds_before_err,
        0,
        "failed reload must not rebuild SelectorIndex"
    );
    assert_eq!(
        gpui.stylesheet_side_effects_count() - effects_before_err,
        0,
        "failed reload must not apply side effects"
    );
    assert_eq!(
        gpui.seams.theme_tokens.read().background_primary,
        [0x33, 0x44, 0x55, 255],
        "failed reload must retain previous active GPUI tokens"
    );
}

#[test]
fn e2e_fonts_of_a_watched_file_stay_after_it_is_saved() {
    let _guard = FULL_SESSION_LOCK.lock();
    let tmp = tempfile::tempdir().expect("tempdir");
    let mut head = vec![0u8; 54];
    head[18..20].copy_from_slice(&1000u16.to_be_bytes());
    let tables = [(b"head", head), (b"hhea", vec![0; 36]), (b"maxp", vec![0, 0, 0x50, 0, 0, 1])];
    let mut font = vec![0u8, 1, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0];
    let mut offset = 12 + 16 * tables.len() as u32;
    for (tag, bytes) in &tables {
        font.extend_from_slice(*tag);
        font.extend_from_slice(&[0; 4]);
        font.extend_from_slice(&offset.to_be_bytes());
        font.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
        offset += bytes.len() as u32;
    }
    tables.iter().for_each(|(_, bytes)| font.extend_from_slice(bytes));
    std::fs::write(tmp.path().join("own.ttf"), font).expect("write font");
    let path = tmp.path().join("quick.sunrise.css");
    let css = |px: u32| {
        format!("@font-face {{ font-family: \"Own\"; src: url(\"own.ttf\"); }}\n#a {{ padding: {px}px; }}")
    };
    std::fs::write(&path, css(4)).expect("write css");
    let session =
        SunriseCoreSession::new(SunriseSessionConfig::headless(tmp.path())).expect("session");
    let source = WatchSource {
        id: "quick-css.file".to_owned(),
        path: path.clone(),
        layer: LayerOrder::User,
        is_legacy_theme: false,
        alias_map: None,
    };
    session
        .start_stylesheet_watcher(vec![source], Duration::from_millis(15))
        .expect("start_stylesheet_watcher");
    let gpui = session.bridge().gpui().clone();
    assert_eq!(gpui.fonts.registered_families(), ["Own"]);

    std::fs::write(&path, css(9)).expect("save css");
    let is_new = || {
        gpui.scope_tree.read().merged_stylesheet().rules[0].taffy.padding
            == Some([Some(sunrise_abi::LengthValue::Px(9.0)); 4])
    };
    for _ in 0..200 {
        if is_new() {
            break;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    assert!(is_new(), "the watcher saw the change");
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(gpui.fonts.registered_families(), ["Own"]);
}

#[test]
fn e2e_modal_ownership_blocks_cross_plugin_hijack_and_clears_on_disable() {
    let _guard = FULL_SESSION_LOCK.lock();
    use std::time::Duration;
    use sunrise_gpui::native_settings::{
        NativePluginRow, NativeSettingsPageSnapshot, active_custom_modal_id,
        active_plugin_settings_modal_id, open_plugin_settings_modal,
        reset_settings_ui_state_for_tests, update_native_settings_snapshot,
    };

    let tmp = tempfile::tempdir().expect("tempdir");
    let session = SunriseCoreSession::new(SunriseSessionConfig::headless(tmp.path()))
        .expect("headless core session");
    session.bridge().gpui().install_global_singletons();
    session.install_global_ui_callbacks();
    reset_settings_ui_state_for_tests();

    let make_manifest = |id: &str, name: &str| sunrise_abi::PluginManifest {
        id: id.to_owned(),
        name: name.to_owned(),
        version: "1.0.0".to_owned(),
        description: "Modal ownership test".to_owned(),
        authors: vec!["Sunrise".to_owned()],
        entry: format!("{id}.js"),
        builtin: false,
        is_wasm: false,
        permissions: sunrise_abi::PluginPermission::UI_SLOTS
            | sunrise_abi::PluginPermission::STORAGE_KV,
        subscribed_events: Vec::new(),
    };

    let plugin_a = r#"
        globalThis.__sunrise_register({
            start(ctx) {
                let closed = 0;
                ctx.slots.onEvent(101, () => ctx.storage.set("closed", String(++closed)));
                ctx.slots.onEvent(102, () => ctx.gui.openModal(JSON.stringify({
                    modal_id: "modal-a", plugin_id: "plugin-a", title: "Modal A",
                    body_root: null, body_nodes: [], footer_root: null, footer_nodes: [],
                    on_close: 101
                })));
            }
        });
    "#;
    let plugin_b = r#"
        globalThis.__sunrise_register({
            start(ctx) {
                ctx.slots.onEvent(202, () => {
                    try {
                        ctx.gui.openModal(JSON.stringify({
                            modal_id: "modal-b", plugin_id: "plugin-b", title: "Modal B",
                            body_root: null, body_nodes: [], footer_root: null, footer_nodes: []
                        }));
                        ctx.storage.set("open_b", "ok");
                    } catch (err) {
                        ctx.storage.set("open_b", String(err));
                    }
                });
            }
        });
    "#;

    session
        .runtime()
        .load_js_plugin_with_broker(
            make_manifest("plugin-a", "Plugin A"),
            sunrise_runtime::PermissionBroker::from_scopes("plugin-a", &["ui:slots", "storage:kv"])
                .unwrap(),
            plugin_a,
            "plugin-a.js",
        )
        .expect("load plugin-a");
    session
        .runtime()
        .load_js_plugin_with_broker(
            make_manifest("plugin-b", "Plugin B"),
            sunrise_runtime::PermissionBroker::from_scopes("plugin-b", &["ui:slots", "storage:kv"])
                .unwrap(),
            plugin_b,
            "plugin-b.js",
        )
        .expect("load plugin-b");

    let click = |plugin_id: &str, handler_id: u32| {
        sunrise_gpui::interaction::emit_owned_ui_event(
            Some(plugin_id),
            handler_id,
            None,
            None,
            UiEvent::Click,
        );
        assert!(session.wait_for_ui_jobs(Duration::from_secs(10)));
    };

    // Plugin A opens its modal.
    click("plugin-a", 102);
    assert_eq!(active_custom_modal_id().as_deref(), Some("modal-a"));

    // Plugin B tries to replace Plugin A's modal and must fail without notifying Plugin A.
    click("plugin-b", 202);
    let b_err = session.bridge().kv_get("plugin-b", "open_b").unwrap().unwrap();
    assert!(
        b_err.contains("permission denied") || b_err.contains("plugin-a"),
        "expected ownership denial for plugin-b, got: {b_err}"
    );
    assert_eq!(active_custom_modal_id().as_deref(), Some("modal-a"));
    assert_eq!(session.bridge().kv_get("plugin-a", "closed").unwrap(), None);

    // Disabling Plugin A clears its modal slot so Plugin B can now open its own modal.
    session.queue_drawer_command(sunrise_gpui::drawer::DrawerCommand::TogglePlugin {
        plugin_id: "plugin-a".to_owned(),
        enabled: false,
    });
    assert!(session.wait_for_ui_jobs(Duration::from_secs(10)));
    assert_eq!(active_custom_modal_id(), None);

    click("plugin-b", 202);
    assert_eq!(
        session.bridge().kv_get("plugin-b", "open_b").unwrap().as_deref(),
        Some("ok")
    );
    assert_eq!(active_custom_modal_id().as_deref(), Some("modal-b"));

    // While Plugin A's settings dialog is open, Plugin B cannot hijack it.
    update_native_settings_snapshot(NativeSettingsPageSnapshot {
        plugins: vec![NativePluginRow {
            id: "plugin-a".to_owned(),
            name: "Plugin A".to_owned(),
            enabled: true,
            ..Default::default()
        }],
        ..Default::default()
    });
    assert!(open_plugin_settings_modal("plugin-a"));
    assert_eq!(active_plugin_settings_modal_id().as_deref(), Some("plugin-a"));

    click("plugin-b", 202);
    let b_settings_err = session.bridge().kv_get("plugin-b", "open_b").unwrap().unwrap();
    assert!(
        b_settings_err.contains("Sunrise settings dialog"),
        "expected Sunrise settings dialog denial, got: {b_settings_err}"
    );
    assert_eq!(active_plugin_settings_modal_id().as_deref(), Some("plugin-a"));
    assert_eq!(active_custom_modal_id(), None);

    reset_settings_ui_state_for_tests();
}
