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

#[test]
fn steady_state_menu_opens_spawn_zero_extra_threads_and_skip_unfiltered_dispatch() {
    use sunrise_abi::ContextMenuItemSpec;

    let dir = tempfile::tempdir().expect("tempdir");
    let session =
        SunriseCoreSession::new(SunriseSessionConfig::headless(dir.path())).expect("session");
    assert_eq!(session.menu_filter_threads_spawned(), 0);

    // Unfiltered items and non-matching menus must return immediately without starting workers.
    let plain_user = ContextMenuItemSpec {
        item_id: "plain".to_owned(),
        plugin_id: "unfiltered".to_owned(),
        menus: vec![MenuType::User],
        label: "Plain".to_owned(),
        icon: None,
        danger: false,
        disabled: false,
        has_filter: false,
        handler_id: 1,
    };
    let filtered_guild = ContextMenuItemSpec {
        item_id: "guild-only".to_owned(),
        plugin_id: "unfiltered".to_owned(),
        menus: vec![MenuType::Guild],
        label: "Guild".to_owned(),
        icon: None,
        danger: false,
        disabled: false,
        has_filter: true,
        handler_id: 2,
    };
    let (_, shown) = session.fit_menu_items(
        MenuTarget::new(MenuType::User),
        vec![plain_user.clone(), filtered_guild],
    );
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0].item_id, "plain");
    assert_eq!(session.menu_filter_threads_spawned(), 0);

    // Load filtered JS plugins and verify persistent worker pool initializes once.
    let mut items = Vec::new();
    for idx in 0..4 {
        let plugin_id = format!("steady-js-{idx}");
        let source = format!(
            r#"globalThis.__sunrise_register({{ start(ctx) {{
                ctx.gui.addContextMenuItem(JSON.stringify({{ item_id: "a", plugin_id: "",
                    menus: ["user"], label: "A", danger: false, handler_id: 1 }}),
                    (json) => JSON.parse(json).userId !== "0");
                ctx.gui.addContextMenuItem(JSON.stringify({{ item_id: "b", plugin_id: "",
                    menus: ["user"], label: "B", danger: false, handler_id: 2 }}),
                    (json) => JSON.parse(json).userId !== "0");
            }} }});"#
        );
        let manifest = PluginManifest {
            id: plugin_id.clone(),
            name: plugin_id.clone(),
            version: "1.0.0".to_owned(),
            description: String::new(),
            authors: Vec::new(),
            entry: "index.js".to_owned(),
            builtin: false,
            is_wasm: false,
            permissions: PluginPermission::UI_SLOTS,
            subscribed_events: Vec::new(),
        };
        session.runtime().load_js_plugin(manifest, &source, "index.js").expect("load");
        for item_id in ["a", "b"] {
            items.push(ContextMenuItemSpec {
                item_id: item_id.to_owned(),
                plugin_id: plugin_id.clone(),
                menus: vec![MenuType::User],
                label: item_id.to_owned(),
                icon: None,
                danger: false,
                disabled: false,
                has_filter: true,
                handler_id: 1,
            });
        }
    }

    let (_, first) = session.fit_menu_items(
        MenuTarget { user_id: Some(1), ..MenuTarget::new(MenuType::User) },
        items.clone(),
    );
    assert_eq!(first.len(), 8);
    let after_init = session.menu_filter_threads_spawned();
    assert!((4..=8).contains(&after_init), "expected bounded worker pool, got {after_init}");

    for open_idx in 0..100 {
        let target =
            MenuTarget { user_id: Some((open_idx + 2) as u64), ..MenuTarget::new(MenuType::User) };
        let (_, shown) = session.fit_menu_items(target, items.clone());
        assert_eq!(shown.len(), 8);
    }
    assert_eq!(
        session.menu_filter_threads_spawned(),
        after_init,
        "steady-state menu opens must not spawn new OS threads"
    );
    drop(session);
}

#[test]
fn looping_filter_does_not_block_fast_plugins_or_spawn_extra_threads_and_mutes_after_three_misses() {
    use sunrise_abi::ContextMenuItemSpec;

    let dir = tempfile::tempdir().expect("tempdir");
    let session =
        SunriseCoreSession::new(SunriseSessionConfig::headless(dir.path())).expect("session");
    let load = |id: &str, item_id: &str, filter: &str| {
        let source = format!(
            r#"globalThis.__sunrise_register({{ start(ctx) {{
                ctx.gui.addContextMenuItem(JSON.stringify({{ item_id: "{item_id}", plugin_id: "",
                    menus: ["user"], label: "{item_id}", danger: false, handler_id: 1 }}), {filter});
            }} }});"#
        );
        let manifest = PluginManifest {
            id: id.to_owned(),
            name: id.to_owned(),
            version: "1.0.0".to_owned(),
            description: String::new(),
            authors: Vec::new(),
            entry: "index.js".to_owned(),
            builtin: false,
            is_wasm: false,
            permissions: PluginPermission::UI_SLOTS,
            subscribed_events: Vec::new(),
        };
        session.runtime().load_js_plugin(manifest, &source, "index.js").expect("load");
        ContextMenuItemSpec {
            item_id: item_id.to_owned(),
            plugin_id: id.to_owned(),
            menus: vec![MenuType::User],
            label: item_id.to_owned(),
            icon: None,
            danger: false,
            disabled: false,
            has_filter: true,
            handler_id: 1,
        }
    };

    let fast_item = load("fast-plugin", "fast", r#"(json) => JSON.parse(json).userId === "7""#);
    let loop_item = load("loop-plugin", "loops", "() => { for (;;) {} }");

    // Initialize pool once with the fast plugin.
    let target = MenuTarget { user_id: Some(7), ..MenuTarget::new(MenuType::User) };
    let (_, shown) = session.fit_menu_items(target, vec![fast_item.clone()]);
    assert_eq!(shown.len(), 1);
    let threads_after_init = session.menu_filter_threads_spawned();

    let both = vec![fast_item, loop_item];
    // First 3 opens accumulate 3 misses for loop-plugin while fast-plugin always succeeds.
    for _ in 0..3 {
        let (_, shown) = session.fit_menu_items(target, both.clone());
        let ids: Vec<_> = shown.into_iter().map(|it| it.item_id).collect();
        assert_eq!(ids, ["fast"]);
        assert_eq!(session.menu_filter_threads_spawned(), threads_after_init);
    }

    // After 3 misses, loop-plugin is muted so subsequent opens do not wait for TIME_LIMIT (50ms)
    // and never spawn additional threads.
    for _ in 0..5 {
        let started = Instant::now();
        let (_, shown) = session.fit_menu_items(target, both.clone());
        let took = started.elapsed();
        let ids: Vec<_> = shown.into_iter().map(|it| it.item_id).collect();
        assert_eq!(ids, ["fast"]);
        assert!(took < Duration::from_millis(40), "muted plugin should not block: {took:?}");
        assert_eq!(session.menu_filter_threads_spawned(), threads_after_init);
    }
}
