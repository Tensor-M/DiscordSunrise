//! The built Translate plugin in the real core, with a server that only knows how to shout.

use parking_lot::Mutex;
use serde_json::{Value, json};
use std::ffi::c_void;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};
use sunrise_abi::{GatewayEvent, StorageProvider};
use sunrise_core::ui_worker::UiJob;
use sunrise_core::{SunriseCoreSession, SunriseSessionConfig};
use sunrise_gpui::decorate::global_decorations;
use sunrise_gpui::dom_mutations::{
    DRAWABLE_DIV_INNER_OFFSET, INTERACTIVITY_ELEMENT_ID_OFFSET,
    install_div_request_layout_orig_ptr, read_div_children, sunrise_div_request_layout_detour,
};
use sunrise_gpui::native_settings::NativeSettingsAction;
use sunrise_gpui::slash_commands::TypedCommand;
use sunrise_gpui::splicer::PHOENIX_DIV_SIZE;

const PLUGIN: &str = "translate";
const ME: &str = "1300000000000000001";
const MESSAGE: &str = "1300000000000000300";

type Asked = Arc<Mutex<Vec<(String, String)>>>;

fn answer(mut socket: TcpStream, asked: &Asked) {
    let mut request = Vec::new();
    let mut buffer = [0; 4096];
    loop {
        let len = socket.read(&mut buffer).unwrap_or(0);
        request.extend_from_slice(&buffer[..len]);
        let text = String::from_utf8_lossy(&request);
        let Some((head, body)) = text.split_once("\r\n\r\n") else {
            assert!(len > 0, "{text}");
            continue;
        };
        assert!(head.starts_with("POST /translate HTTP/1.1"), "{head}");
        let Ok(body) = serde_json::from_str::<Value>(body) else {
            assert!(len > 0, "{text}");
            continue;
        };
        let field = |key: &str| body[key].as_str().unwrap().to_owned();
        asked.lock().push((field("q"), field("target")));
        let reply = json!({
            "translatedText": field("q").to_uppercase(),
            "detectedLanguage": { "language": "de", "confidence": 90 },
        })
        .to_string();
        let head = format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n", reply.len());
        socket.write_all((head + &reply).as_bytes()).unwrap();
        return;
    }
}

fn start_server() -> (String, Asked) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let asked = Asked::default();
    let seen = asked.clone();
    std::thread::spawn(move || {
        for socket in listener.incoming() {
            answer(socket.unwrap(), &seen);
        }
    });
    (url, asked)
}

fn change_setting(session: &SunriseCoreSession, key: &str, value: Value) {
    session.queue_ui_job(UiJob::SettingsAction(NativeSettingsAction::UpdatePluginSetting {
        plugin_id: PLUGIN.to_owned(),
        key: key.to_owned(),
        value_json: value.to_string(),
    }));
    assert!(session.wait_for_ui_jobs(Duration::from_secs(10)));
}

fn event(session: &SunriseCoreSession, name: &str, data: Value) {
    session.process_gateway_event(&GatewayEvent {
        name: name.to_owned(),
        domain_id: 0,
        payload_json: data.to_string(),
        seq: None,
        synthetic: false,
    });
}

fn wait_for(what: &str, is_done: impl Fn() -> bool) {
    let started = Instant::now();
    while !is_done() {
        assert!(started.elapsed() < Duration::from_secs(20), "{what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

unsafe extern "C" fn discords_layout(_: *mut u8, _: *mut c_void, _: *mut c_void) {}

/// Lays out an element with this name, and returns whether something was drawn on it.
fn is_drawn_on(session: &SunriseCoreSession, name: &'static str) -> bool {
    global_decorations().flush();
    let host = session.bridge().gpui().splicer.host().clone();
    let host = host.as_ref();
    let mut div = [0; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut div);
    let mut drawable = [0u64; 0x22];
    let start = drawable.as_mut_ptr() as *mut u8;
    unsafe {
        let interactivity = *(div.as_ptr().add(8) as *const *mut u8);
        let id = interactivity.add(INTERACTIVITY_ELEMENT_ID_OFFSET);
        id.write(2);
        id.add(8).write(sunrise_gpui::scope_tree::PHOENIX_SHARED_STRING_STATIC_FLAG);
        (id.add(16) as *mut *const u8).write(name.as_ptr());
        (id.add(24) as *mut usize).write(name.len());
        let inner = start.add(DRAWABLE_DIV_INNER_OFFSET);
        std::ptr::copy_nonoverlapping(div.as_ptr(), inner, PHOENIX_DIV_SIZE);
        sunrise_div_request_layout_detour(start, std::ptr::null_mut(), std::ptr::null_mut());
        std::ptr::copy_nonoverlapping(inner, div.as_mut_ptr(), PHOENIX_DIV_SIZE);
    }
    let children = read_div_children(host, &div).len();
    let element = host.gpui_div_into_any(&mut div);
    host.release_any_element(element);
    global_decorations().on_frame_end();
    children > 0
}

#[test]
fn messages_are_translated_where_they_are_and_before_they_are_sent() {
    let (url, asked) = start_server();
    let data_dir = tempfile::tempdir().expect("tempdir");
    let mut config = SunriseSessionConfig::headless(data_dir.path());
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    config.marketplace_dir = Some(root.join("marketplace-all"));
    config.web_requests = true;
    let session = SunriseCoreSession::new(config).expect("core session");
    session.bridge().gpui().install_global_singletons();
    session.install_global_ui_callbacks();
    install_div_request_layout_orig_ptr(discords_layout as *mut c_void);

    // What someone chose the last time.
    for (key, value) in [
        ("server", json!(url)),
        ("service", json!("libretranslate")),
        ("auto", json!(true)),
        ("writeLanguage", json!("fr")),
    ] {
        change_setting(&session, key, value);
    }
    let storage = session.bridge().storage();
    storage.kv_set(PLUGIN, "allowed", r#"["libretranslate"]"#, None).unwrap();
    storage.kv_set(PLUGIN, "writing", "true", None).unwrap();
    event(&session, "READY", json!({ "user": { "id": ME, "username": "someone" } }));
    event(
        &session,
        "MESSAGE_CREATE",
        json!({
            "id": MESSAGE, "channel_id": "200",
            "author": { "id": "1300000000000000002", "username": "friend" },
            "content": "grüner Hund 🐕 <@1300000000000000001>, https://example.com/a",
        }),
    );
    session
        .install_marketplace_plugin(PLUGIN)
        .expect("run `bun run --cwd plugins build` first");
    let host = session.runtime().js_host();
    wait_for("translating what is written goes on", || host.wants_messages());

    wait_for("a translation under the message", || {
        is_drawn_on(&session, "message-content-1300000000000000300")
    });
    wait_for("the button in the hover bar", || {
        is_drawn_on(&session, "msg-bar-1300000000000000300")
    });
    assert_eq!(asked.lock().remove(0), ("grüner Hund 🐕 ⟦0⟧, ⟦1⟧".to_owned(), "en".to_owned()));

    // That it takes a moment is only said if it does.
    let notices = || -> Vec<String> {
        let messages = session.bridge().notices().into_iter().map(|notice| notice.message);
        messages.filter(|message| message != "Translating your message…").collect()
    };
    let send = |text: &str| {
        let before = notices().len();
        session.queue_ui_job(UiJob::CheckMessage(TypedCommand::new(text, 200)));
        wait_for("the message is released or kept", || notices().len() > before);
        notices().pop().unwrap()
    };
    // Nobody typed it, so there is no message box that it could be sent from.
    let released = send("guten Morgen");
    assert!(released.starts_with("The text or the chat changed"), "{released}");
    assert_eq!(asked.lock().pop(), Some(("guten Morgen".to_owned(), "fr".to_owned())));

    change_setting(&session, "server", json!("http://127.0.0.1:1"));
    let kept = send("gute Nacht");
    assert!(kept.starts_with("Translate: 127.0.0.1 cannot be reached. Your message was not"), "{kept}");

    session.runtime().unload_plugin(PLUGIN).expect("turn the plugin off");
    assert!(!host.wants_messages());
    assert!(!is_drawn_on(&session, "message-content-1300000000000000300"));
    assert!(asked.lock().is_empty(), "{:?}", asked.lock());
}
