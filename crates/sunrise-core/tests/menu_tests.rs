use std::time::{Duration, Instant};

use sunrise_abi::{MenuTarget, MenuType, PluginManifest, PluginPermission};
use sunrise_core::{SunriseCoreSession, SunriseSessionConfig};
use sunrise_gpui::context_menu::context_menu_items;

#[test]
fn a_bad_menu_filter_only_costs_its_own_item() {
    let adds = |items: &[(&str, &str, &str)]| {
        let items: String = items
            .iter()
            .map(|(id, menu, show)| {
                format!(
                    r#"ctx.gui.addContextMenuItem(JSON.stringify({{ item_id: "{id}", plugin_id: "",
                        menus: ["{menu}"], label: "{id}", danger: false, handler_id: 1 }}), {show});"#
                )
            })
            .collect();
        format!("globalThis.__sunrise_register({{ start(ctx) {{ {items} }} }});")
    };
    let is_mine = r#"(json) => JSON.parse(json).userId === "7""#;
    let dir = tempfile::tempdir().expect("tempdir");
    let session = SunriseCoreSession::new(SunriseSessionConfig::headless(dir.path())).expect("session");
    let plugins = [
        ("a-good", adds(&[("mine", "user", is_mine), ("server", "guild", "null"), ("last", "user", "null")])),
        ("b-loops", adds(&[("loops", "user", "() => { for (;;) {} }"), ("plain", "user", "null")])),
        ("c-throws", adds(&[("throws", "user", r#"() => { throw new Error("no") }"#), ("fine", "user", is_mine)])),
    ];
    for (id, source) in &plugins {
        let manifest = PluginManifest {
            id: (*id).to_owned(),
            name: (*id).to_owned(),
            version: "1.0.0".to_owned(),
            description: String::new(),
            authors: Vec::new(),
            entry: "index.js".to_owned(),
            builtin: false,
            is_wasm: false,
            permissions: PluginPermission::UI_SLOTS,
            subscribed_events: Vec::new(),
        };
        session.runtime().load_js_plugin(manifest, source, "index.js").expect("load");
    }
    let items = context_menu_items();
    let open = |user_id| {
        let target = MenuTarget { user_id: Some(user_id), ..MenuTarget::new(MenuType::User) };
        let started = Instant::now();
        let (_, shown) = session.fit_menu_items(target, items.clone());
        let took = started.elapsed();
        (shown.into_iter().map(|item| item.item_id).collect::<Vec<_>>(), took)
    };
    for _ in 0..3 {
        let (shown, took) = open(7);
        assert_eq!(shown, ["mine", "last", "plain", "fine"]);
        assert!(took < Duration::from_millis(500), "{took:?}");
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(open(8).0, ["last", "plain"]);
}
