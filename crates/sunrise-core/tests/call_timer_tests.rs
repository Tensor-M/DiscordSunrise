//! The built CallTimer plugin in the real core, from Discord's events to what it draws.

use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use sunrise_abi::{ClockSpec, GatewayEvent, WidgetType};
use sunrise_core::{SunriseCoreSession, SunriseSessionConfig};
use sunrise_gpui::dom_mutations::GuiMutationOp;

const ME: &str = "1300000000000000001";

fn event(session: &SunriseCoreSession, name: &str, data: Value) {
    session.process_gateway_event(&GatewayEvent {
        name: name.to_owned(),
        domain_id: 0,
        payload_json: data.to_string(),
        seq: None,
        synthetic: false,
    });
}

fn log_in(session: &SunriseCoreSession, session_id: &str) {
    let user = json!({ "id": ME, "username": "someone" });
    event(session, "READY", json!({ "user": user, "session_id": session_id }));
}

fn voice_state(session: &SunriseCoreSession, session_id: &str, channel_id: Option<&str>) {
    let state = json!({ "user_id": ME, "session_id": session_id, "channel_id": channel_id });
    event(session, "VOICE_STATE_UPDATE", state);
}

/// The clock that the plugin draws across from "Voice Connected".
fn clock(session: &SunriseCoreSession) -> Option<ClockSpec> {
    let rules = session.bridge().gpui().mutations.list_rules();
    let rule = rules.iter().find(|rule| rule.plugin_id == "call-timer")?;
    assert!(rule.selector.matches("rtc-voice-buttons"));
    let GuiMutationOp::Prepend { nodes, .. } = &rule.op else {
        panic!("{:?}", rule.op);
    };
    match &nodes[0].widget_type {
        WidgetType::Clock(clock) => Some(*clock),
        other => panic!("{other:?}"),
    }
}

fn wait_for(session: &SunriseCoreSession, what: &str, done: impl Fn(Option<ClockSpec>) -> bool) {
    let started = Instant::now();
    while !done(clock(session)) {
        assert!(started.elapsed() < Duration::from_secs(20), "{what}: {:?}", clock(session));
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn the_clock_follows_the_call() {
    let data_dir = tempfile::tempdir().expect("tempdir");
    let mut config = SunriseSessionConfig::headless(data_dir.path());
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    config.marketplace_dir = Some(root.join("marketplace-all"));
    let session: Arc<SunriseCoreSession> = SunriseCoreSession::new(config).expect("core session");
    session.install_global_ui_callbacks();
    session
        .install_marketplace_plugin("call-timer")
        .expect("run `bun run --cwd plugins build` first");

    log_in(&session, "first");
    assert_eq!(clock(&session), None);
    let before = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as f64;
    voice_state(&session, "first", Some("7"));
    wait_for(&session, "joining", |clock| clock.is_some());
    let joined = clock(&session).unwrap();
    assert!(joined.running && joined.from_ms == 0.0 && joined.to_ms.is_none());
    assert!(joined.at_ms >= before && joined.at_ms < before + 60_000.0);

    std::thread::sleep(Duration::from_millis(5));
    voice_state(&session, "first", Some("8"));
    wait_for(&session, "moving", |clock| clock.is_some_and(|c| c.at_ms > joined.at_ms));
    let moved = clock(&session).unwrap();

    log_in(&session, "second");
    voice_state(&session, "second", Some("8"));
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(clock(&session), Some(moved), "Discord was only away for a moment");

    let answer = session.execute_command("/calltimer", None, None).unwrap().unwrap();
    let answer = answer.reply_text.unwrap();
    assert!(answer.starts_with("You have been in the call for 0:"), "{answer}");

    voice_state(&session, "phone", Some("8"));
    wait_for(&session, "the call moved to the phone", |clock| clock.is_none());

    voice_state(&session, "second", Some("8"));
    wait_for(&session, "joining again", |clock| clock.is_some());
    // It looks at the call once more, a second after the event.
    session.uninstall_marketplace_plugin("call-timer").expect("uninstall");
    assert_eq!(clock(&session), None);
    std::thread::sleep(Duration::from_millis(1200));
    assert_eq!(clock(&session), None);
}
