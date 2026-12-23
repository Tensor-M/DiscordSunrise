//! A plugin that draws on rows, from its JavaScript to Discord's element.

use std::ffi::c_void;
use std::time::Duration;
use sunrise_abi::{PluginManifest, PluginPermission};
use sunrise_core::{SunriseCoreSession, SunriseSessionConfig};
use sunrise_gpui::decorate::global_decorations;
use sunrise_gpui::dom_mutations::{
    DRAWABLE_DIV_INNER_OFFSET, INTERACTIVITY_ELEMENT_ID_OFFSET,
    install_div_request_layout_orig_ptr, read_div_children, sunrise_div_request_layout_detour,
};
use sunrise_gpui::splicer::{PHOENIX_DIV_SIZE, PhoenixHostOps};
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

unsafe extern "C" fn discords_layout(_: *mut u8, _: *mut c_void, _: *mut c_void) {}

/// Lays out an element with this name, and returns how many children it has then.
fn lay_out(host: &dyn PhoenixHostOps, name: &str) -> usize {
    let mut div = [0; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut div);
    let mut drawable = [0u64; 0x22];
    let start = drawable.as_mut_ptr() as *mut u8;
    unsafe {
        let interactivity = *(div.as_ptr().add(8) as *const *mut u8);
        let id = interactivity.add(INTERACTIVITY_ELEMENT_ID_OFFSET);
        id.write(2);
        id.add(8).write(name.len() as u8);
        std::ptr::copy_nonoverlapping(name.as_ptr(), id.add(9), name.len());
        let inner = start.add(DRAWABLE_DIV_INNER_OFFSET);
        std::ptr::copy_nonoverlapping(div.as_ptr(), inner, PHOENIX_DIV_SIZE);
        sunrise_div_request_layout_detour(start, std::ptr::null_mut(), std::ptr::null_mut());
        std::ptr::copy_nonoverlapping(inner, div.as_mut_ptr(), PHOENIX_DIV_SIZE);
    }
    let children = read_div_children(host, &div).len();
    let element = host.gpui_div_into_any(&mut div);
    host.release_any_element(element);
    global_decorations().on_frame_end();
    children
}

#[test]
fn a_plugin_draws_on_rows_until_it_is_turned_off() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let session = SunriseCoreSession::new(SunriseSessionConfig::headless(tmp.path()))
        .expect("headless core session");
    session.bridge().gpui().install_global_singletons();
    session.install_global_ui_callbacks();
    install_div_request_layout_orig_ptr(discords_layout as *mut c_void);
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
    let settle = || {
        // Discord's UI thread does this between frames. The answer comes with the second one.
        for _ in 0..2 {
            global_decorations().flush();
            assert!(session.wait_for_ui_jobs(Duration::from_secs(10)));
        }
        global_decorations().flush();
    };

    assert_eq!(lay_out(host, "row-7"), 0);
    assert_eq!(lay_out(host, "row-8"), 0);
    settle();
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
    settle();
    assert_eq!(lay_out(host, "row-7"), 1);

    session.runtime().unload_plugin(PLUGIN).expect("turn the plugin off");
    global_decorations().flush();
    assert_eq!(lay_out(host, "row-7"), 0);
    assert!(!global_decorations().is_active());
}
