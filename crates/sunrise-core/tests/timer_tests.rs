use parking_lot::{Mutex, MutexGuard};
use std::sync::Arc;
use std::time::{Duration, Instant};
use sunrise_abi::{GatewayEvent, PluginManifest, PluginPermission, StorageProvider};
use sunrise_core::{SunriseCoreSession, SunriseSessionConfig};

static SESSION_LOCK: Mutex<()> = Mutex::new(());
const FAR: Duration = Duration::from_secs(3600);

struct Setup {
    session: Arc<SunriseCoreSession>,
    _data_dir: tempfile::TempDir,
    _guard: MutexGuard<'static, ()>,
}

fn setup() -> Setup {
    let guard = SESSION_LOCK.lock();
    let data_dir = tempfile::tempdir().expect("tempdir");
    let session = SunriseCoreSession::new(SunriseSessionConfig::headless(data_dir.path()))
        .expect("headless core session");
    Setup {
        session,
        _data_dir: data_dir,
        _guard: guard,
    }
}

impl Setup {
    fn load(&self, start: &str) {
        let manifest = PluginManifest {
            id: "timed".to_owned(),
            name: "Timed".to_owned(),
            version: "1.0.0".to_owned(),
            description: "Uses timers".to_owned(),
            authors: vec!["Sunrise".to_owned()],
            entry: "timed.js".to_owned(),
            builtin: true,
            is_wasm: false,
            permissions: PluginPermission::STORAGE_KV
                | PluginPermission::STORE_READ
                | PluginPermission::GATEWAY_LISTEN,
            subscribed_events: Vec::new(),
        };
        self.session
            .runtime()
            .load_js_plugin(manifest, &source(start), "timed.js")
            .expect("load");
    }

    fn stored(&self, key: &str) -> Option<String> {
        self.session.bridge().kv_get("timed", key).unwrap()
    }

    fn all_timers(&self) -> Vec<(String, u32)> {
        self.session.runtime().js_host().due_timers(Instant::now() + FAR)
    }

    fn run(&self, timers: &[(String, u32)]) {
        for (plugin_id, timer_id) in timers {
            self.session.runtime().js_host().run_timer(plugin_id, *timer_id);
        }
    }
}

fn source(start: &str) -> String {
    format!(
        r#"globalThis.__sunrise_register({{
            start(ctx) {{
                const count = (key) => ctx.storage.set(key, String(Number(ctx.storage.get(key) || 0) + 1));
                {start}
            }}
        }});"#
    )
}

#[test]
fn timers_run_by_themselves_until_the_plugin_stops() {
    let t = setup();
    t.session.install_global_ui_callbacks();
    t.load(
        r#"
        ctx.timers.every(250, () => count("every"));
        ctx.timers.after(50, () => count("after"));
        ctx.timers.clear(ctx.timers.after(50, () => count("cleared")));
        "#,
    );
    let started = Instant::now();
    while t.stored("every").is_none_or(|ticks| ticks.parse::<u32>().unwrap() < 3) {
        assert!(started.elapsed() < Duration::from_secs(20), "the timer does not run");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(started.elapsed() >= Duration::from_millis(700), "three turns came too early");
    assert_eq!(t.stored("after").as_deref(), Some("1"));
    assert_eq!(t.stored("cleared"), None);

    t.session.runtime().unload_plugin("timed").expect("unload");
    let ticks = t.stored("every");
    std::thread::sleep(Duration::from_millis(700));
    assert_eq!(t.stored("every"), ticks, "it still runs after the plugin stopped");
}

#[test]
fn turns_that_were_missed_do_not_pile_up() {
    let t = setup();
    t.load(r#"ctx.timers.every(250, () => count("every"));"#);
    std::thread::sleep(Duration::from_millis(900));
    let host = t.session.runtime().js_host();
    let due = host.due_timers(Instant::now());
    assert_eq!(due.len(), 1);
    t.run(&due);
    let now = Instant::now();
    assert_eq!(t.stored("every").as_deref(), Some("1"));
    let next = host.next_timer_at().expect("it goes on");
    assert!(next <= now + Duration::from_millis(250));
    assert!(next + Duration::from_millis(50) > now, "a missed turn is still planned");
}

#[test]
fn a_timer_that_is_too_slow_every_time_is_stopped() {
    let t = setup();
    t.load(r#"ctx.timers.every(250, () => { while (true) {} });"#);
    let timer = t.all_timers();
    for _ in 0..9 {
        t.run(&timer);
    }
    assert_eq!(t.all_timers(), timer);
    t.run(&timer);
    assert_eq!(t.all_timers(), []);
}

#[test]
fn an_error_in_a_timer_is_logged_once_and_the_timer_goes_on() {
    let t = setup();
    t.load(r#"ctx.timers.every(250, () => { count("every"); throw new Error("no"); });"#);
    let timer = t.all_timers();
    for _ in 0..4 {
        t.run(&timer);
    }
    assert_eq!(t.stored("every").as_deref(), Some("4"));
    assert_eq!(t.all_timers(), timer);
    let logs = t.session.bridge().plugin_logs();
    assert_eq!(logs.iter().filter(|log| log.plugin_id == "timed").count(), 1);
}

#[test]
fn a_reload_replaces_the_timers_and_a_failed_one_keeps_them() {
    let t = setup();
    t.load(r#"ctx.timers.every(250, () => count("old"));"#);
    let runtime = t.session.runtime();
    let reload = |start: &str| runtime.reload_js_plugin("timed", &source(start), "timed.js");

    reload(r#"ctx.timers.every(250, () => count("broken")); throw new Error("no");"#)
        .expect_err("start fails");
    t.run(&t.all_timers());
    assert_eq!((t.stored("old").as_deref(), t.stored("broken")), (Some("1"), None));

    reload(r#"ctx.timers.every(250, () => count("new"));"#).expect("reload");
    t.run(&t.all_timers());
    assert_eq!((t.stored("old").as_deref(), t.stored("new").as_deref()), (Some("1"), Some("1")));
}

#[test]
fn a_timer_started_by_a_voice_event_sees_the_new_call() {
    let t = setup();
    t.load(
        r#"
        const store = (key) => ctx.storage.set(key, ctx.store.currentCall() || "none");
        ctx.gateway.on("VOICE_STATE_UPDATE", () => {
            store("in the event");
            ctx.timers.after(50, () => store("in the timer"));
        });
        "#,
    );
    let event = |name: &str, data: serde_json::Value| {
        t.session.process_gateway_event(&GatewayEvent {
            name: name.to_owned(),
            domain_id: 0,
            payload_json: data.to_string(),
            seq: None,
            synthetic: false,
        });
    };
    let user = serde_json::json!({ "id": "1300000000000000001", "username": "someone" });
    event("READY", serde_json::json!({ "user": user, "session_id": "here" }));
    event(
        "VOICE_STATE_UPDATE",
        serde_json::json!({
            "user_id": "1300000000000000001",
            "channel_id": "1300000000000000003",
            "session_id": "here",
        }),
    );
    assert_eq!(t.stored("in the event").as_deref(), Some("none"));
    t.run(&t.all_timers());
    let call: serde_json::Value = serde_json::from_str(&t.stored("in the timer").unwrap()).unwrap();
    assert_eq!(call["channel_id"], "1300000000000000003", "a number would be rounded");
    assert!(call["guild_id"].is_null());
    let since = Duration::from_millis(call["since_ms"].as_u64().unwrap());
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap();
    assert!(now >= since && now - since < Duration::from_secs(60));
}

#[test]
fn intervals_and_the_number_of_timers_have_limits() {
    let t = setup();
    let before = Instant::now();
    t.load(
        r#"
        for (const ms of [1, 0, -5, NaN]) ctx.timers.every(ms, () => {});
        ctx.timers.after(Infinity, () => {});
        for (let i = 5; i < 32; i++) ctx.timers.after(1e9, () => {});
        try { ctx.timers.after(1e9, () => {}); } catch (err) { ctx.storage.set("refused", String(err)); }
        "#,
    );
    let next = t.session.runtime().js_host().next_timer_at().unwrap();
    assert!(next >= before + Duration::from_millis(250));
    assert_eq!(t.all_timers().len(), 4);
    assert!(t.stored("refused").unwrap().contains("32 timers"));
}
