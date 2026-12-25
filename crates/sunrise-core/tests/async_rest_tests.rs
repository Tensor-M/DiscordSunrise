use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use sunrise_abi::{
    GatewayEvent, PluginManifest, PluginPermission, RestRequest, RestResponse, StorageProvider,
};
use sunrise_core::ui_worker::UiJob;
use sunrise_core::{SunriseCoreSession, SunriseSessionConfig};
use sunrise_data::{DataError, RestTransport};
use sunrise_gpui::slash_commands::TypedCommand;
use sunrise_runtime::PermissionBroker;

struct SlowMockTransport {
    delay: Duration,
}

impl RestTransport for SlowMockTransport {
    fn send(
        &self,
        request: &RestRequest,
        _host_headers: &BTreeMap<String, String>,
    ) -> Result<RestResponse, DataError> {
        std::thread::sleep(self.delay);
        Ok(RestResponse {
            status: 200,
            headers: BTreeMap::from([
                ("content-type".to_owned(), "application/json".to_owned()),
                ("set-cookie".to_owned(), "secret=leak".to_owned()),
            ]),
            body: format!(r#"{{"ok":true,"path":"{}"}}"#, request.path),
        })
    }
}

fn manifest(id: &str, permissions: PluginPermission) -> PluginManifest {
    PluginManifest {
        id: id.to_owned(),
        name: id.to_owned(),
        version: "1.0.0".to_owned(),
        description: "async rest test".to_owned(),
        authors: vec!["Sunrise".to_owned()],
        entry: format!("{id}.js"),
        builtin: true,
        is_wasm: false,
        permissions,
        subscribed_events: Vec::new(),
    }
}

fn build_wasm_rest_component() -> Vec<u8> {
    let manifest_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let wat_path = manifest_dir.join("../sunrise-runtime/tests/command_plugin.wat");
    let wit_path = manifest_dir.join("../../wit/sunrise-plugin.wit");
    let mut core = wat::parse_file(&wat_path).expect("parse command_plugin.wat");
    let mut resolve = wit_parser::Resolve::default();
    let package = resolve.push_file(&wit_path).expect("parse wit");
    let world = resolve
        .select_world(&[package], Some("sunrise-plugin"))
        .expect("select world");
    let encoded = wit_component::metadata::encode(
        &resolve,
        world,
        wit_component::StringEncoding::UTF8,
        None,
    )
    .expect("encode metadata");
    fn push_leb128(out: &mut Vec<u8>, mut value: usize) {
        loop {
            let mut byte = (value & 0x7f) as u8;
            value >>= 7;
            if value != 0 {
                byte |= 0x80;
            }
            out.push(byte);
            if value == 0 {
                break;
            }
        }
    }
    let name = b"component-type";
    let mut section_body = Vec::new();
    push_leb128(&mut section_body, name.len());
    section_body.extend_from_slice(name);
    section_body.extend_from_slice(&encoded);
    core.push(0x00); // custom section id
    push_leb128(&mut core, section_body.len());
    core.extend_from_slice(&section_body);
    wit_component::ComponentEncoder::default()
        .module(&core)
        .expect("module")
        .encode()
        .expect("encode component")
}

#[test]
fn dedicated_http_runtime_is_distinct_from_proxy_runtime() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = SunriseSessionConfig::headless(dir.path());
    let session = SunriseCoreSession::new(cfg).unwrap();
    assert_ne!(
        session.tokio_handle().id(),
        session.http_tokio_handle().id(),
        "HttpRestTransport/WebRequests runtime must be separate from LoopbackProxy runtime"
    );
}

#[test]
fn slow_js_rest_does_not_block_unrelated_ui_click() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = SunriseSessionConfig::headless(dir.path());
    cfg.rest_transport = Some(Arc::new(SlowMockTransport {
        delay: Duration::from_millis(500),
    }));
    let session = SunriseCoreSession::new(cfg).unwrap();
    session.install_global_ui_callbacks();

    let slow_src = r#"
        globalThis.__sunrise_register({
            start(ctx) {
                ctx.slots.onEvent(101, () => {
                    ctx.rest.send("GET", "/users/@me", "{}", null).then(
                        (raw) => ctx.storage.set("rest", raw),
                        (err) => ctx.storage.set("rest", "ERR:" + err.message)
                    );
                });
            }
        });
    "#;
    let fast_src = r#"
        globalThis.__sunrise_register({
            start(ctx) {
                ctx.slots.onEvent(202, () => {
                    ctx.storage.set("clicked", "yes");
                });
            }
        });
    "#;
    let perms = PluginPermission::REST_SEND
        | PluginPermission::UI_SLOTS
        | PluginPermission::STORAGE_KV;
    session
        .runtime()
        .load_js_plugin(manifest("slow-rest", perms), slow_src, "slow.js")
        .unwrap();
    session
        .runtime()
        .load_js_plugin(manifest("fast-click", perms), fast_src, "fast.js")
        .unwrap();

    sunrise_gpui::interaction::register_handler_owner(101, "slow-rest");
    sunrise_gpui::interaction::register_handler_owner(202, "fast-click");

    session.queue_ui_job(UiJob::PluginClick(101));
    std::thread::sleep(Duration::from_millis(20));
    let click_queued_at = Instant::now();
    session.queue_ui_job(UiJob::PluginClick(202));

    loop {
        if session
            .bridge()
            .kv_get("fast-click", "clicked")
            .unwrap()
            .as_deref()
            == Some("yes")
        {
            break;
        }
        assert!(click_queued_at.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(1));
    }
    let click_latency = click_queued_at.elapsed();
    eprintln!("POST_FIX_CLICK_LATENCY_MS={}", click_latency.as_millis());
    assert!(
        click_latency < Duration::from_millis(50),
        "unrelated PluginClick stalled behind slow REST: {:?}",
        click_latency
    );

    // Wait for the 500ms REST promise to resolve with scrubbed JSON.
    let wait_start = Instant::now();
    let rest_raw = loop {
        if let Some(raw) = session.bridge().kv_get("slow-rest", "rest").unwrap() {
            break raw;
        }
        assert!(
            wait_start.elapsed() < Duration::from_secs(5),
            "slow REST promise did not settle"
        );
        std::thread::sleep(Duration::from_millis(10));
    };
    assert!(rest_raw.contains("/users/@me"), "unexpected response: {rest_raw}");
    assert!(
        !rest_raw.contains("set-cookie"),
        "sensitive headers must be scrubbed: {rest_raw}"
    );
}

#[test]
fn proxy_worker_thread_rest_call_does_not_panic_or_stall() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = SunriseSessionConfig::headless(dir.path());
    cfg.enable_loopback_proxy = true;
    cfg.rest_transport = Some(Arc::new(SlowMockTransport {
        delay: Duration::from_millis(400),
    }));
    let session = SunriseCoreSession::new(cfg).unwrap();
    session.install_global_ui_callbacks();

    let src = r#"
        globalThis.__sunrise_register({
            start(ctx) {
                ctx.gateway.on("MESSAGE_CREATE", () => {
                    ctx.rest.send("GET", "/users/@me", "{}", null).then(
                        (raw) => ctx.storage.set("proxyRest", raw),
                        (err) => ctx.storage.set("proxyRest", "ERR:" + err.message)
                    );
                    return JSON.stringify("Pass");
                });
            }
        });
    "#;
    let perms = PluginPermission::REST_SEND
        | PluginPermission::GATEWAY_LISTEN
        | PluginPermission::GATEWAY_MUTATE
        | PluginPermission::STORAGE_KV;
    session
        .runtime()
        .load_js_plugin(manifest("proxy-hook-rest", perms), src, "proxy.js")
        .unwrap();

    // Invoke the gateway pipeline from inside the LoopbackProxy Tokio runtime worker thread.
    let bridge = session.bridge().clone();
    let proxy_handle = session.tokio_handle();
    let hook_elapsed = proxy_handle
        .block_on(proxy_handle.spawn(async move {
            let started = Instant::now();
            let event = GatewayEvent {
                name: "MESSAGE_CREATE".to_owned(),
                domain_id: 0,
                payload_json: r#"{"id":"1"}"#.to_owned(),
                seq: Some(1),
                synthetic: false,
            };
            let _ = bridge.gateway_pipeline().process_inbound(&event);
            started.elapsed()
        }))
        .expect("gateway hook on LoopbackProxy Tokio worker must not panic");

    eprintln!("PROXY_HOOK_ELAPSED_MS={}", hook_elapsed.as_millis());
    assert!(
        hook_elapsed < Duration::from_millis(100),
        "LoopbackProxy worker thread stalled during slow REST: {:?}",
        hook_elapsed
    );

    let wait_start = Instant::now();
    let raw = loop {
        if let Some(raw) = session
            .bridge()
            .kv_get("proxy-hook-rest", "proxyRest")
            .unwrap()
        {
            break raw;
        }
        assert!(
            wait_start.elapsed() < Duration::from_secs(5),
            "proxy-triggered REST promise did not settle"
        );
        std::thread::sleep(Duration::from_millis(10));
    };
    assert!(raw.contains("/users/@me"), "unexpected response: {raw}");
    assert!(!raw.contains("set-cookie"), "sensitive header leaked: {raw}");
}

#[test]
fn js_rest_send_enforces_concurrency_limit_and_permissions() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = SunriseSessionConfig::headless(dir.path());
    cfg.rest_transport = Some(Arc::new(SlowMockTransport {
        delay: Duration::from_millis(250),
    }));
    let session = SunriseCoreSession::new(cfg).unwrap();
    session.install_global_ui_callbacks();

    let src = r#"
        globalThis.__sunrise_register({
            start(ctx) {
                let ok = 0;
                let rejected = "";
                for (let i = 0; i < 9; i++) {
                    ctx.rest.send("GET", "/users/@me", "{}", null).then(
                        () => {
                            ok += 1;
                            ctx.storage.set("okCount", String(ok));
                        },
                        (err) => {
                            rejected = err.message;
                            ctx.storage.set("rejected", rejected);
                        }
                    );
                }
            }
        });
    "#;
    let perms = PluginPermission::REST_SEND | PluginPermission::STORAGE_KV;
    session
        .runtime()
        .load_js_plugin(manifest("burst-rest", perms), src, "burst.js")
        .unwrap();

    // Load a plugin without REST_SEND permission to ensure permission denial rejects the promise.
    let denied_src = r#"
        globalThis.__sunrise_register({
            start(ctx) {
                ctx.rest.send("GET", "/users/@me", "{}", null).then(
                    () => ctx.storage.set("denied", "unexpected-ok"),
                    (err) => ctx.storage.set("denied", err.message)
                );
            }
        });
    "#;
    session
        .runtime()
        .load_js_plugin(
            manifest("no-rest-perm", PluginPermission::STORAGE_KV),
            denied_src,
            "denied.js",
        )
        .unwrap();

    let start = Instant::now();
    loop {
        let rejected = session.bridge().kv_get("burst-rest", "rejected").unwrap();
        let ok_count = session.bridge().kv_get("burst-rest", "okCount").unwrap();
        let denied = session.bridge().kv_get("no-rest-perm", "denied").unwrap();
        if rejected.is_some() && ok_count.as_deref() == Some("8") && denied.is_some() {
            assert!(
                rejected.unwrap().contains("8 rest requests"),
                "expected concurrency limit error"
            );
            assert!(
                denied.unwrap().to_lowercase().contains("permission"),
                "expected permission error"
            );
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(5), "timed out waiting for promises");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn wasm_ui_job_with_slow_rest_does_not_stall_unrelated_click() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = SunriseSessionConfig::headless(dir.path());
    cfg.rest_transport = Some(Arc::new(SlowMockTransport {
        delay: Duration::from_millis(500),
    }));
    let session = SunriseCoreSession::new(cfg).unwrap();
    session.install_global_ui_callbacks();

    let wasm_bytes = build_wasm_rest_component();
    let broker = PermissionBroker::from_scopes("echo", &["commands", "rest:send"]).unwrap();
    session
        .runtime()
        .wasm_host()
        .load_wasm_plugin_bytes(broker, &wasm_bytes)
        .unwrap();

    let fast_src = r#"
        globalThis.__sunrise_register({
            start(ctx) {
                ctx.slots.onEvent(303, () => {
                    ctx.storage.set("clicked", "yes");
                });
            }
        });
    "#;
    session
        .runtime()
        .load_js_plugin(
            manifest(
                "fast-js",
                PluginPermission::UI_SLOTS | PluginPermission::STORAGE_KV,
            ),
            fast_src,
            "fast.js",
        )
        .unwrap();
    sunrise_gpui::interaction::register_handler_owner(303, "fast-js");

    // Channel 15 in command_plugin.wat triggers a synchronous WASM send_rest call.
    session.queue_ui_job(UiJob::RunCommand(TypedCommand::new(
        "/echo times:Twice".to_owned(),
        15,
    )));
    std::thread::sleep(Duration::from_millis(20));

    let click_queued_at = Instant::now();
    session.queue_ui_job(UiJob::PluginClick(303));
    loop {
        if session
            .bridge()
            .kv_get("fast-js", "clicked")
            .unwrap()
            .as_deref()
            == Some("yes")
        {
            break;
        }
        assert!(click_queued_at.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(1));
    }
    let click_latency = click_queued_at.elapsed();
    eprintln!("WASM_CONCURRENT_CLICK_LATENCY_MS={}", click_latency.as_millis());
    assert!(
        click_latency < Duration::from_millis(50),
        "unrelated JS click stalled behind slow WASM command: {:?}",
        click_latency
    );
    assert!(session.wait_for_ui_jobs(Duration::from_secs(5)));
}
