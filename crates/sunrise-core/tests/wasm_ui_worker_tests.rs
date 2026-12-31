use parking_lot::Mutex;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};
use sunrise_abi::{
    OwnedUiEvent, PluginManifest, PluginPermission, RestRequest, RestResponse, StorageProvider,
    UiEvent,
};
use sunrise_core::ui_worker::UiJob;
use sunrise_core::{SunriseCoreSession, SunriseSessionConfig};
use sunrise_data::{DataError, RestTransport};
use sunrise_gpui::native_settings::NativeSettingsAction;
use sunrise_gpui::slash_commands::TypedCommand;
use sunrise_runtime::permissions::PermissionBroker;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("repo root")
}

fn compile_wat_component(source: &str) -> Vec<u8> {
    let mut resolve = wit_parser::Resolve::default();
    let package = resolve
        .push_file(repo_root().join("wit/sunrise-plugin.wit"))
        .expect("wit");
    let world = resolve
        .select_world(&[package], Some("sunrise-plugin"))
        .expect("world");
    let mut module = wat::parse_str(source).expect("wat");
    let encoding = wit_component::StringEncoding::UTF8;
    wit_component::embed_component_metadata(&mut module, &resolve, world, encoding)
        .expect("metadata");
    let encoder = wit_component::ComponentEncoder::default()
        .module(&module)
        .expect("module");
    encoder.validate(true).encode().expect("component")
}

fn build_command_component() -> Vec<u8> {
    compile_wat_component(include_str!("../../sunrise-runtime/tests/command_plugin.wat"))
}

/// A WASM component plugin whose `on-setting-change` and `on-ui-event` both call `send-rest`
/// with distinct paths (`/setting` vs `/ui-event`), allowing tests to observe exact execution
/// ordering and block `on-setting-change` deterministically.
fn build_fifo_ordering_component() -> Vec<u8> {
    let wat = r#"
(module
  (@custom "sunrise-plugin" "{\"id\":\"fifo-wasm\",\"name\":\"FIFO Wasm\",\"version\":\"1.0.0\",\"permissions\":[\"rest:send\"],\"events\":[]}")
  (import "sunrise:plugin/host@0.4.0" "send-rest"
    (func $send_rest (param i32 i32 i32 i32 i32 i32 i32 i32 i32 i32)))
  (memory (export "memory") 1)
  (global $free (mut i32) (i32.const 4096))

  (data (i32.const 304) "GET")
  (data (i32.const 312) "/users/@me?step=setting")
  (data (i32.const 344) "/users/@me?step=ui")

  (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    (local $ptr i32)
    (local.set $ptr (i32.and (i32.add (global.get $free) (i32.const 7)) (i32.const -8)))
    (global.set $free (i32.add (local.get $ptr) (local.get 3)))
    (local.get $ptr))

  (func (export "sunrise:plugin/lifecycle@0.4.0#on-start") (result i32)
    (i32.store8 (i32.const 640) (i32.const 0))
    (i32.const 640))

  (func (export "sunrise:plugin/lifecycle@0.4.0#on-stop"))

  (func (export "sunrise:plugin/lifecycle@0.4.0#on-setting-change")
    (param i32 i32 i32 i32) (result i32)
    (call $send_rest
      (i32.const 304) (i32.const 3)
      (i32.const 312) (i32.const 23)
      (i32.const 0) (i32.const 0)
      (i32.const 0) (i32.const 0) (i32.const 0)
      (i32.const 832))
    (i32.store8 (i32.const 640) (i32.const 0))
    (i32.const 640))

  (func (export "sunrise:plugin/events@0.4.0#on-command")
    (param i32 i32 i32 i64 i32 i64 i32 i32) (result i32)
    (i32.store8 (i32.const 768) (i32.const 1))
    (i32.store8 (i32.const 772) (i32.const 0))
    (i32.store8 (i32.const 784) (i32.const 0))
    (i32.const 768))

  (func (export "sunrise:plugin/events@0.4.0#on-gateway-event")
    (param i32 i32 i32 i32 i32 i32 i64 i32) (result i32)
    (i32.store8 (i32.const 1024) (i32.const 0))
    (i32.const 1024))

  (func (export "sunrise:plugin/events@0.4.0#on-rest-request")
    (param i32 i32 i32 i32 i32 i32 i32 i32 i32) (result i32)
    (i32.store8 (i32.const 1040) (i32.const 0))
    (i32.const 1040))

  (func (export "sunrise:plugin/events@0.4.0#on-rest-response")
    (param i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32) (result i32)
    (i32.store8 (i32.const 1088) (i32.const 0))
    (i32.const 1088))

  (func (export "sunrise:plugin/events@0.4.0#on-ui-event")
    (param i32 i32 i32 i32 i64 i32 i64 i32 i64 i32 i64) (result i32)
    (call $send_rest
      (i32.const 304) (i32.const 3)
      (i32.const 344) (i32.const 18)
      (i32.const 0) (i32.const 0)
      (i32.const 0) (i32.const 0) (i32.const 0)
      (i32.const 896))
    (i32.store8 (i32.const 1120) (i32.const 0))
    (i32.const 1120))

  (func (export "sunrise:plugin/events@0.4.0#fit-menu-item")
    (param i32 i32 i32 i32 i64 i32 i64 i32 i64 i32 i64) (result i32)
    (i32.store8 (i32.const 1136) (i32.const 0))
    (i32.const 1136))
)
"#;
    compile_wat_component(wat)
}

struct DelayMockTransport {
    delay: Duration,
    entered: Option<mpsc::Sender<()>>,
}

impl RestTransport for DelayMockTransport {
    fn send(
        &self,
        request: &RestRequest,
        _host_headers: &BTreeMap<String, String>,
    ) -> Result<RestResponse, DataError> {
        if let Some(tx) = &self.entered {
            let _ = tx.send(());
        }
        std::thread::sleep(self.delay);
        Ok(RestResponse {
            status: 200,
            headers: BTreeMap::new(),
            body: format!(r#"{{"ok":true,"path":"{}"}}"#, request.path),
        })
    }
}

struct HookMockTransport {
    hook: Arc<dyn Fn(&RestRequest) + Send + Sync>,
}

impl RestTransport for HookMockTransport {
    fn send(
        &self,
        request: &RestRequest,
        _host_headers: &BTreeMap<String, String>,
    ) -> Result<RestResponse, DataError> {
        (self.hook)(request);
        Ok(RestResponse {
            status: 200,
            headers: BTreeMap::new(),
            body: format!(r#"{{"ok":true,"path":"{}"}}"#, request.path),
        })
    }
}

fn js_manifest(id: &str, permissions: PluginPermission) -> PluginManifest {
    PluginManifest {
        id: id.to_owned(),
        name: id.to_owned(),
        version: "1.0.0".to_owned(),
        description: "wasm ui worker test".to_owned(),
        authors: vec!["Sunrise".to_owned()],
        entry: format!("{id}.js"),
        builtin: true,
        is_wasm: false,
        permissions,
        subscribed_events: Vec::new(),
    }
}

#[test]
fn benchmark_unrelated_ui_job_latency_during_slow_wasm_send_rest() {
    let dir = tempfile::tempdir().unwrap();
    let (entered_tx, entered_rx) = mpsc::channel();
    let mut cfg = SunriseSessionConfig::headless(dir.path());
    cfg.rest_transport = Some(Arc::new(DelayMockTransport {
        delay: Duration::from_millis(500),
        entered: Some(entered_tx),
    }));
    let session = SunriseCoreSession::new(cfg).unwrap();
    session.install_global_ui_callbacks();

    let wasm_bytes = build_command_component();
    let broker = PermissionBroker::from_scopes("echo", &["commands", "rest:send"]).unwrap();
    session
        .runtime()
        .wasm_host()
        .load_wasm_plugin_bytes(broker, &wasm_bytes)
        .unwrap();

    let fast_js = r#"
        globalThis.__sunrise_register({
            start(ctx) {
                ctx.slots.onEvent(901, () => {
                    ctx.storage.set("clicked", "yes");
                });
            }
        });
    "#;
    session
        .runtime()
        .load_js_plugin(
            js_manifest(
                "fast-bench-js",
                PluginPermission::UI_SLOTS | PluginPermission::STORAGE_KV,
            ),
            fast_js,
            "fast_bench.js",
        )
        .unwrap();

    // Channel 15 triggers `send-rest` in command_plugin.wat.
    session.queue_ui_job(UiJob::RunCommand(TypedCommand::new("/echo times:Twice", 15)));
    entered_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("WASM plugin should enter send-rest");

    let started = Instant::now();
    session.queue_ui_job(UiJob::PluginEvent(OwnedUiEvent {
        plugin_id: "fast-bench-js".to_owned(),
        handler_id: 901,
        surface_id: None,
        node_key: None,
        event: UiEvent::Click,
    }));

    loop {
        if session
            .bridge()
            .kv_get("fast-bench-js", "clicked")
            .unwrap()
            .as_deref()
            == Some("yes")
        {
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "unrelated JS UI job did not complete"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    let latency = started.elapsed();
    eprintln!("UNRELATED_UI_JOB_LATENCY_MS={}", latency.as_millis());
    assert!(
        latency < Duration::from_millis(50),
        "unrelated UI job waited {} ms behind slow WASM send-rest",
        latency.as_millis()
    );
    assert!(
        session.wait_for_ui_jobs(Duration::from_secs(5)),
        "UiWorker should become idle after WASM command finishes"
    );
}

#[test]
fn slow_wasm_send_rest_does_not_block_unrelated_ui_jobs_before_barrier_release() {
    let dir = tempfile::tempdir().unwrap();
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let release_rx = Mutex::new(release_rx);

    let mut cfg = SunriseSessionConfig::headless(dir.path());
    cfg.rest_transport = Some(Arc::new(HookMockTransport {
        hook: Arc::new(move |_| {
            let _ = entered_tx.send(());
            let _ = release_rx.lock().recv();
        }),
    }));
    let session = SunriseCoreSession::new(cfg).unwrap();
    session.install_global_ui_callbacks();

    let wasm_bytes = build_command_component();
    let broker = PermissionBroker::from_scopes("echo", &["commands", "rest:send"]).unwrap();
    session
        .runtime()
        .wasm_host()
        .load_wasm_plugin_bytes(broker, &wasm_bytes)
        .unwrap();

    let fast_js = r#"
        globalThis.__sunrise_register({
            start(ctx) {
                ctx.slots.onEvent(902, () => {
                    ctx.storage.set("clicked", "yes");
                });
            }
        });
    "#;
    session
        .runtime()
        .load_js_plugin(
            js_manifest(
                "fast-barrier-js",
                PluginPermission::UI_SLOTS | PluginPermission::STORAGE_KV,
            ),
            fast_js,
            "fast_barrier.js",
        )
        .unwrap();

    session.queue_ui_job(UiJob::RunCommand(TypedCommand::new("/echo times:Twice", 15)));
    entered_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("WASM command should block inside send-rest");

    // Push an unrelated JS plugin event while the WASM send-rest barrier is still held.
    session.queue_ui_job(UiJob::PluginEvent(OwnedUiEvent {
        plugin_id: "fast-barrier-js".to_owned(),
        handler_id: 902,
        surface_id: None,
        node_key: None,
        event: UiEvent::Click,
    }));

    let deadline = Instant::now() + Duration::from_secs(2);
    while session
        .bridge()
        .kv_get("fast-barrier-js", "clicked")
        .unwrap()
        .as_deref()
        != Some("yes")
    {
        if Instant::now() >= deadline {
            let _ = release_tx.send(());
            panic!("unrelated UI job did not complete while WASM send-rest barrier was held");
        }
        std::thread::sleep(Duration::from_millis(2));
    }

    // Wait_until_idle must still see the in-flight WASM job before the barrier is released.
    assert!(
        !session.wait_for_ui_jobs(Duration::from_millis(20)),
        "wait_for_ui_jobs must wait for active offloaded WASM jobs"
    );

    release_tx.send(()).expect("release barrier");
    assert!(
        session.wait_for_ui_jobs(Duration::from_secs(5)),
        "wait_for_ui_jobs should succeed once the WASM job completes"
    );
}

#[test]
fn per_plugin_fifo_runs_setting_change_before_ui_event() {
    let dir = tempfile::tempdir().unwrap();
    let (setting_entered_tx, setting_entered_rx) = mpsc::channel();
    let (release_setting_tx, release_setting_rx) = mpsc::channel::<()>();
    let release_setting_rx = Mutex::new(release_setting_rx);
    let (ui_done_tx, ui_done_rx) = mpsc::channel();
    let order = Arc::new(Mutex::new(Vec::<String>::new()));
    let order_hook = Arc::clone(&order);

    let mut cfg = SunriseSessionConfig::headless(dir.path());
    cfg.rest_transport = Some(Arc::new(HookMockTransport {
        hook: Arc::new(move |req| {
            order_hook.lock().push(format!("start:{}", req.path));
            if req.path == "/users/@me?step=setting" {
                let _ = setting_entered_tx.send(());
                let _ = release_setting_rx.lock().recv();
            }
            order_hook.lock().push(format!("end:{}", req.path));
            if req.path == "/users/@me?step=ui" {
                let _ = ui_done_tx.send(());
            }
        }),
    }));
    let session = SunriseCoreSession::new(cfg).unwrap();
    session.install_global_ui_callbacks();

    let wasm_bytes = build_fifo_ordering_component();
    let broker = PermissionBroker::from_scopes("fifo-wasm", &["rest:send"]).unwrap();
    session
        .runtime()
        .wasm_host()
        .load_wasm_plugin_bytes(broker, &wasm_bytes)
        .unwrap();

    // Queue setting change followed immediately by a UI event for the same WASM plugin.
    session.queue_ui_job(UiJob::SettingsAction(
        NativeSettingsAction::UpdatePluginSetting {
            plugin_id: "fifo-wasm".to_owned(),
            key: "mode".to_owned(),
            value_json: "\"strict\"".to_owned(),
        },
    ));
    session.queue_ui_job(UiJob::PluginEvent(OwnedUiEvent {
        plugin_id: "fifo-wasm".to_owned(),
        handler_id: 77,
        surface_id: None,
        node_key: None,
        event: UiEvent::Click,
    }));

    setting_entered_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("on_setting_change should start");
    // Give the UI event a chance to run if FIFO ordering were broken.
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(
        *order.lock(),
        vec!["start:/users/@me?step=setting".to_owned()],
        "on_ui_event must not start before on_setting_change completes"
    );

    release_setting_tx.send(()).unwrap();
    ui_done_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("on_ui_event should run after on_setting_change finishes");
    assert!(session.wait_for_ui_jobs(Duration::from_secs(5)));

    assert_eq!(
        *order.lock(),
        vec![
            "start:/users/@me?step=setting".to_owned(),
            "end:/users/@me?step=setting".to_owned(),
            "start:/users/@me?step=ui".to_owned(),
            "end:/users/@me?step=ui".to_owned(),
        ]
    );
}

#[test]
fn trapped_wasm_command_clears_inflight_counter_so_wait_until_idle_does_not_hang() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = SunriseSessionConfig::headless(dir.path());
    let session = SunriseCoreSession::new(cfg).unwrap();
    session.install_global_ui_callbacks();

    let wasm_bytes = build_command_component();
    let broker = PermissionBroker::from_scopes("echo", &["commands", "rest:send"]).unwrap();
    session
        .runtime()
        .wasm_host()
        .load_wasm_plugin_bytes(broker, &wasm_bytes)
        .unwrap();

    // Channel 13 hits `unreachable` (WASM trap) in command_plugin.wat.
    session.queue_ui_job(UiJob::RunCommand(TypedCommand::new("/echo times:Twice", 13)));
    assert!(
        session.wait_for_ui_jobs(Duration::from_secs(5)),
        "wait_for_ui_jobs must not hang after a WASM trap"
    );
}
