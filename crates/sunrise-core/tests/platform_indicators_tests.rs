//! The built PlatformIndicators plugin in the real core, from Discord's events to what is drawn.

use serde_json::{Value, json};
use std::ffi::c_void;
use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use sunrise_abi::{GPUI_AVATAR, GatewayEvent};
use sunrise_core::{SunriseCoreSession, SunriseSessionConfig};
use sunrise_gpui::avatar_dots::{
    install_gpui_avatar_orig_ptr, install_native_avatar_orig_ptr, sunrise_gpui_avatar_detour,
};
use sunrise_gpui::decorate::global_decorations;
use sunrise_gpui::dom_mutations::{
    DRAWABLE_DIV_INNER_OFFSET, INTERACTIVITY_ELEMENT_ID_OFFSET,
    install_div_request_layout_orig_ptr, sunrise_div_request_layout_detour,
};
use sunrise_gpui::splicer::{
    PHOENIX_DIV_SIZE, PhoenixAnyElement, PhoenixHostOps, SimulatedPhoenixHostOps,
};

// JavaScript cannot hold any of these as a number.
const ME: u64 = 1_300_000_000_000_000_001;
const MAYA: u64 = 1_300_000_000_000_000_003;
const CHANNEL: u64 = 1_300_000_000_000_000_005;
const MESSAGE: u64 = 1_300_000_000_000_000_007;

enum Name {
    Text(String),
    Numbered(&'static str, u64),
}

unsafe extern "C" fn discords_layout(_: *mut u8, _: *mut c_void, _: *mut c_void) {}

/// Lays out an element with this name, and returns the tooltips of what is added to it.
fn lay_out(host: &SimulatedPhoenixHostOps, name: &Name) -> Vec<String> {
    /// GPUI's way to keep text that lives longer than the element.
    unsafe fn write_text(at: *mut u8, text: &str) {
        unsafe {
            at.write(24);
            (at.add(8) as *mut *const u8).write(text.as_ptr());
            (at.add(16) as *mut usize).write(text.len());
        }
    }
    let before = host.recorded_tooltips().len();
    let mut div = [0; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut div);
    let mut drawable = [0u64; 0x22];
    let start = drawable.as_mut_ptr() as *mut u8;
    unsafe {
        let interactivity = *(div.as_ptr().add(8) as *const *mut u8);
        let id = interactivity.add(INTERACTIVITY_ELEMENT_ID_OFFSET);
        match name {
            Name::Text(text) => {
                id.write(2);
                write_text(id.add(8), text);
            }
            Name::Numbered(text, number) => {
                id.write(5);
                (id.add(8) as *mut u64).write(*number);
                write_text(id.add(16), text);
            }
        }
        let inner = start.add(DRAWABLE_DIV_INNER_OFFSET);
        std::ptr::copy_nonoverlapping(div.as_ptr(), inner, PHOENIX_DIV_SIZE);
        sunrise_div_request_layout_detour(start, std::ptr::null_mut(), std::ptr::null_mut());
        std::ptr::copy_nonoverlapping(inner, div.as_mut_ptr(), PHOENIX_DIV_SIZE);
    }
    let element = host.gpui_div_into_any(&mut div);
    host.release_any_element(element);
    global_decorations().on_frame_end();
    global_decorations().flush();
    host.recorded_tooltips().split_off(before)
}

#[test]
fn the_icons_follow_the_devices_everywhere() {
    let data_dir = tempfile::tempdir().expect("tempdir");
    let host = Arc::new(SimulatedPhoenixHostOps::default());
    let mut config = SunriseSessionConfig::headless(data_dir.path());
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    config.marketplace_dir = Some(root.join("marketplace-all"));
    config.host_ops = Some(host.clone());
    let session = SunriseCoreSession::new(config).expect("core session");
    session.bridge().gpui().install_global_singletons();
    session.install_global_ui_callbacks();
    install_div_request_layout_orig_ptr(discords_layout as *mut c_void);
    session
        .install_marketplace_plugin("platform-indicators")
        .expect("run `bun run --cwd plugins build` first");

    let event = |name: &str, data: Value| {
        session.process_gateway_event(&GatewayEvent {
            name: name.to_owned(),
            domain_id: 0,
            payload_json: data.to_string(),
            seq: None,
            synthetic: false,
        });
    };
    let presence = |status: &str, devices: Value| {
        let user = json!({ "id": MAYA.to_string() });
        event("PRESENCE_UPDATE", json!({ "user": user, "status": status, "client_status": devices }));
    };
    let maya = json!({ "id": MAYA.to_string(), "username": "maya" });
    session.read_login_event(
        "READY",
        &json!({
            "user": { "id": ME.to_string(), "username": "someone" },
            "users": [maya],
            "private_channels": [
                { "id": CHANNEL.to_string(), "type": 1, "recipient_ids": [MAYA.to_string()] },
            ],
        })
        .to_string(),
    );
    event(
        "MESSAGE_CREATE",
        json!({
            "id": MESSAGE.to_string(),
            "channel_id": CHANNEL.to_string(),
            "author": maya,
            "content": "hello",
            "timestamp": "2026-01-01T12:00:00.000Z",
        }),
    );

    let places = [
        Name::Text(format!("member-row-{MAYA}")),
        Name::Text(format!("message-header-{MESSAGE}")),
        Name::Numbered("dm-name-box", CHANNEL),
        Name::Text(format!("profile-card-{MAYA}")),
    ];
    let wait_for = |expected: &[&str]| {
        let started = Instant::now();
        loop {
            let shown: Vec<_> = places.iter().map(|place| lay_out(&host, place)).collect();
            if shown.iter().all(|tooltips| tooltips == expected) {
                return;
            }
            assert!(started.elapsed() < Duration::from_secs(20), "{shown:?} and not {expected:?}");
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    wait_for(&[]);
    // Everything is on screen and answered. From here on, only news can change it.
    assert!(session.wait_for_ui_jobs(Duration::from_secs(10)));
    let friend = json!({
        "user_id": MAYA.to_string(), "status": "idle", "client_status": { "desktop": "idle" }
    });
    let friends = json!({ "guilds": [], "merged_presences": { "friends": [friend], "guilds": [] } });
    session.read_login_event("READY_SUPPLEMENTAL", &friends.to_string());
    wait_for(&["Desktop: Idle"]);
    presence("online", json!({ "desktop": "online", "mobile": "idle" }));
    wait_for(&["Desktop: Online", "Phone: Idle"]);
    presence("dnd", json!({ "embedded": "dnd" }));
    wait_for(&["Console: Do Not Disturb"]);
    presence("offline", json!({}));
    wait_for(&[]);
    presence("online", json!({ "vr": "online" }));
    wait_for(&["VR headset: Online"]);
    session.uninstall_marketplace_plugin("platform-indicators").expect("uninstall");
    wait_for(&[]);
    assert!(!global_decorations().is_active());

    // A Discord where the dots on avatars can be replaced.
    AVATAR_HOST.set(host.clone()).ok().unwrap();
    install_gpui_avatar_orig_ptr(discords_avatar as *mut c_void);
    install_native_avatar_orig_ptr(discords_avatar as *mut c_void);
    session.install_marketplace_plugin("platform-indicators").expect("install");
    presence("idle", json!({ "web": "dnd", "mobile": "idle" }));
    let started = Instant::now();
    let expected = ["Browser: Do Not Disturb, Phone: Idle"];
    while draw_direct_message_avatar(&host) != expected {
        assert!(started.elapsed() < Duration::from_secs(20), "the avatar has no device");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(lay_out(&host, &places[0]).is_empty(), "not a second time beside the name");
    session.uninstall_marketplace_plugin("platform-indicators").expect("uninstall");
}

static AVATAR_HOST: OnceLock<Arc<SimulatedPhoenixHostOps>> = OnceLock::new();

unsafe extern "C" fn discords_avatar(
    out: *mut PhoenixAnyElement,
    _: *mut u8,
    _: *mut c_void,
    _: *mut c_void,
) -> *mut c_void {
    let host = AVATAR_HOST.get().unwrap();
    let mut div = [0; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut div);
    unsafe { out.write(host.gpui_div_into_any(&mut div)) };
    out as *mut c_void
}

/// Draws the avatar of a direct message with someone who has no picture. Returns the tooltips.
fn draw_direct_message_avatar(host: &SimulatedPhoenixHostOps) -> Vec<String> {
    const IDLE: u8 = 1;
    let before = host.recorded_tooltips().len();
    let mut avatar = [0_u64; 48];
    let at = avatar.as_mut_ptr() as *mut u8;
    let name = "dm-avatar";
    let mut out = PhoenixAnyElement::empty();
    unsafe {
        at.add(GPUI_AVATAR.size).write(3);
        at.add(GPUI_AVATAR.status).write(IDLE);
        let id = at.add(GPUI_AVATAR.name);
        id.write(5);
        (id.add(8) as *mut u64).write(CHANNEL);
        id.add(16).write(name.len() as u8);
        std::ptr::copy_nonoverlapping(name.as_ptr(), id.add(17), name.len());
        let null = std::ptr::null_mut();
        sunrise_gpui_avatar_detour(&mut out, at, null, null);
    }
    host.release_any_element(out);
    global_decorations().on_frame_end();
    global_decorations().flush();
    host.recorded_tooltips().split_off(before)
}
