use std::sync::Arc;
use std::time::Duration;
use sunrise_abi::{SlotCommitSink, StorageProvider};
use sunrise_core::{SunriseCoreSession, SunriseSessionConfig};
use sunrise_gpui::chatbar::trigger_chatbar_button_click_for_plugin;
use sunrise_gpui::title_bar_buttons::{click_title_bar_button, title_bar_buttons};

fn plugin_source(tag: &str, target: &str) -> String {
    format!(
        r#"globalThis.__sunrise_register({{
    start(ctx) {{
        ctx.gui.addChatbarButton(JSON.stringify({{
            button_id: "shared-btn",
            tooltip: "{tag} Button",
            handler_id: 1
        }}));
        ctx.gui.hide("shared-rule", "{target}");
        ctx.gui.addContextMenuItem(JSON.stringify({{
            item_id: "shared-item",
            plugin_id: "spoofed-owner",
            label: "{tag} Item",
            danger: false,
            handler_id: 1
        }}));
        ctx.gui.addTitleBarButton(JSON.stringify({{
            button_id: "shared-tb",
            handler_id: 1
        }}));
        ctx.slots.mount("message.accessory", "100", JSON.stringify([{{
            id: 1,
            widget_type: {{ Button: {{ label: "{tag}", variant: "primary", disabled: false }} }},
            style: {{}},
            classes: [],
            on_click: 1,
            on_change: null,
            children: []
        }}]));
        let count = 0;
        ctx.slots.onEvent(1, () => {{
            count += 1;
            ctx.storage.set("clicks", String(count));
        }});
    }}
}});"#
    )
}

fn load_colliding_plugins(dir: &tempfile::TempDir) -> Arc<SunriseCoreSession> {
    let entries = [
        ("plugin-a", plugin_source("A", "#target-a")),
        ("plugin-b", plugin_source("B", "#target-b")),
    ];
    let mut manifest = Vec::new();
    for (id, source) in &entries {
        std::fs::write(dir.path().join(format!("{id}.js")), source).expect("write plugin");
        manifest.push(serde_json::json!({
            "id": id,
            "name": id,
            "version": "1.0.0",
            "description": "Colliding UI IDs test plugin",
            "permissions": ["STORAGE_KV", "UI_SLOTS"],
            "entry": format!("{id}.js"),
        }));
    }
    std::fs::write(
        dir.path().join("manifest.json"),
        serde_json::json!(manifest).to_string(),
    )
    .expect("write manifest");

    let config = SunriseSessionConfig::headless(dir.path().join("data"));
    let session = SunriseCoreSession::new(config).expect("core session");
    session.bridge().gpui().install_global_singletons();
    session.install_global_ui_callbacks();
    session
        .load_plugins_from_dist(dir.path())
        .expect("load colliding plugins");
    session
}

#[test]
fn colliding_ui_ids_and_handlers_stay_isolated_and_survive_peer_unload() {
    let dir = tempfile::tempdir().expect("tempdir");
    let session = load_colliding_plugins(&dir);
    let bridge = session.bridge();
    let gpui = bridge.gpui();

    // All registries retain both plugins' items despite identical raw IDs.
    let chatbar_buttons = gpui.chatbar.list_buttons();
    let btn_a = chatbar_buttons
        .iter()
        .find(|b| b.plugin_id == "plugin-a" && b.id == "shared-btn")
        .expect("plugin-a chatbar button present");
    let btn_b = chatbar_buttons
        .iter()
        .find(|b| b.plugin_id == "plugin-b" && b.id == "shared-btn")
        .expect("plugin-b chatbar button present");
    assert_ne!(
        btn_a.handler_id, btn_b.handler_id,
        "bridge must allocate distinct host handler tokens for colliding local handler_id=1"
    );

    let rules = gpui.mutations.list_rules();
    assert!(rules.iter().any(|r| r.plugin_id == "plugin-a" && r.rule_id == "shared-rule"));
    assert!(rules.iter().any(|r| r.plugin_id == "plugin-b" && r.rule_id == "shared-rule"));

    let menu_items = gpui.splicer.context_menu_items();
    let item_a = menu_items
        .iter()
        .find(|i| i.plugin_id == "plugin-a" && i.id == "shared-item")
        .expect("plugin-a context menu item present");
    let item_b = menu_items
        .iter()
        .find(|i| i.plugin_id == "plugin-b" && i.id == "shared-item")
        .expect("plugin-b context menu item present");
    assert_ne!(item_a.handler_id, item_b.handler_id);

    let tb_buttons = title_bar_buttons();
    assert!(tb_buttons.iter().any(|b| b.plugin_id == "plugin-a" && b.button_id == "shared-tb"));
    assert!(tb_buttons.iter().any(|b| b.plugin_id == "plugin-b" && b.button_id == "shared-tb"));

    let clicks_of = |plugin_id: &str| bridge.kv_get(plugin_id, "clicks").unwrap();
    assert_eq!(clicks_of("plugin-a"), None);
    assert_eq!(clicks_of("plugin-b"), None);

    // Clicking plugin-a's chatbar button dispatches only to plugin-a.
    assert!(trigger_chatbar_button_click_for_plugin("plugin-a", "shared-btn"));
    assert!(session.wait_for_ui_jobs(Duration::from_secs(15)));
    assert_eq!(clicks_of("plugin-a").as_deref(), Some("1"));
    assert_eq!(clicks_of("plugin-b"), None);

    // Clicking plugin-b's chatbar button dispatches only to plugin-b.
    assert!(trigger_chatbar_button_click_for_plugin("plugin-b", "shared-btn"));
    assert!(session.wait_for_ui_jobs(Duration::from_secs(15)));
    assert_eq!(clicks_of("plugin-a").as_deref(), Some("1"));
    assert_eq!(clicks_of("plugin-b").as_deref(), Some("1"));

    // Dispatching host handler tokens via handle_plugin_click routes strictly to each owner.
    session.handle_plugin_click(item_a.handler_id);
    assert_eq!(clicks_of("plugin-a").as_deref(), Some("2"));
    assert_eq!(clicks_of("plugin-b").as_deref(), Some("1"));

    session.handle_plugin_click(item_b.handler_id);
    assert_eq!(clicks_of("plugin-a").as_deref(), Some("2"));
    assert_eq!(clicks_of("plugin-b").as_deref(), Some("2"));

    // Title bar button clicks also route strictly to each owner.
    assert!(click_title_bar_button("plugin-a", "shared-tb"));
    assert!(session.wait_for_ui_jobs(Duration::from_secs(15)));
    assert_eq!(clicks_of("plugin-a").as_deref(), Some("3"));
    assert_eq!(clicks_of("plugin-b").as_deref(), Some("2"));

    // Removing plugin-b's button or rule via SlotCommitSink must not affect plugin-a.
    bridge
        .remove_chatbar_button("plugin-b", "shared-btn")
        .expect("remove plugin-b button");
    bridge
        .remove_gui_mutation("plugin-b", "shared-rule")
        .expect("remove plugin-b rule");
    assert!(gpui
        .chatbar
        .list_buttons()
        .iter()
        .any(|b| b.plugin_id == "plugin-a" && b.id == "shared-btn"));
    assert!(gpui
        .mutations
        .list_rules()
        .iter()
        .any(|r| r.plugin_id == "plugin-a" && r.rule_id == "shared-rule"));

    // Unloading plugin-b leaves plugin-a's handlers, buttons, rules, and menu items intact.
    session
        .runtime()
        .unload_plugin("plugin-b")
        .expect("unload plugin-b");

    assert!(gpui
        .chatbar
        .list_buttons()
        .iter()
        .any(|b| b.plugin_id == "plugin-a" && b.id == "shared-btn"));
    assert!(!gpui
        .chatbar
        .list_buttons()
        .iter()
        .any(|b| b.plugin_id == "plugin-b"));
    assert!(gpui
        .mutations
        .list_rules()
        .iter()
        .any(|r| r.plugin_id == "plugin-a" && r.rule_id == "shared-rule"));
    assert!(!gpui
        .mutations
        .list_rules()
        .iter()
        .any(|r| r.plugin_id == "plugin-b"));
    assert!(gpui
        .splicer
        .context_menu_items()
        .iter()
        .any(|i| i.plugin_id == "plugin-a" && i.id == "shared-item"));
    assert!(!gpui
        .splicer
        .context_menu_items()
        .iter()
        .any(|i| i.plugin_id == "plugin-b"));

    // plugin-a's handler still works after plugin-b is unloaded; plugin-b's token is gone.
    session.handle_plugin_click(item_b.handler_id);
    assert_eq!(clicks_of("plugin-a").as_deref(), Some("3"));
    assert_eq!(clicks_of("plugin-b").as_deref(), Some("2"));

    assert!(trigger_chatbar_button_click_for_plugin("plugin-a", "shared-btn"));
    assert!(session.wait_for_ui_jobs(Duration::from_secs(15)));
    assert_eq!(clicks_of("plugin-a").as_deref(), Some("4"));

    let broken = r#"globalThis.__sunrise_register({
        start(ctx) {
            ctx.slots.onEvent(1, () => {});
            ctx.slots.offEvent(1);
            throw new Error("broken");
        }
    });"#;
    assert!(session.runtime().reload_js_plugin("plugin-a", broken, "plugin-a.js").is_err());
    assert!(trigger_chatbar_button_click_for_plugin("plugin-a", "shared-btn"));
    assert!(session.wait_for_ui_jobs(Duration::from_secs(15)));
    assert_eq!(clicks_of("plugin-a").as_deref(), Some("5"));
}
