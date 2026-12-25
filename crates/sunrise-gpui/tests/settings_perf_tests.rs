use parking_lot::Mutex;
use std::ffi::c_void;
use std::sync::Arc;
use std::time::Instant;
use sunrise_abi::{
    BindTarget, ClockSpec, ColorValue, ModalSpec, SunriseCaps, UiNode, WidgetType,
};
use sunrise_gpui::animations::global_motion_engine;
use sunrise_gpui::dcomp::ClipRectF;
use sunrise_gpui::interaction::{
    ControlValue, PaintLayer, forget_pending_values, get_local_bind_bool, is_disabled, is_inert,
    layer_for_element, record_measured_anchor, set_hovered_element, set_pending_value,
};
use sunrise_gpui::native_settings::{
    NativeAuthorBadge, NativeMarketplaceEntry, NativePluginRow, NativePluginSettingItem,
    NativeSettingsPageSnapshot, NativeThemeRow, SunriseSettingsTab, build_settings_page,
    build_settings_page_shared, open_custom_modal, open_marketplace_detail,
    open_plugin_settings_modal,
    record_live_settings_pane_width, reset_settings_ui_state_for_tests, set_active_settings_tab,
    set_settings_search_query, update_native_settings_snapshot,
};
use sunrise_gpui::prepaint::dispatch_native_hitbox_by_id;
use sunrise_gpui::seams::{STYLE_REFINEMENT_SIZE, StyleRefinementPatcher};
use sunrise_gpui::splicer::{
    PHOENIX_DIV_SIZE, PhoenixAnyElement, PhoenixHostOps, SimulatedPhoenixHostOps,
};
use sunrise_gpui::theme_tokens::current_live_tokens;
use sunrise_gpui::ui_kit::{
    RetainedNode, UiContent, UiStyle, materialize_retained_node, resolve_node_tree, text,
};

static TEST_LOCK: Mutex<()> = Mutex::new(());

/// Lightweight no-op `PhoenixHostOps` that isolates `sunrise-gpui` CPU cost from
/// `SimulatedPhoenixHostOps`'s per-element recording vectors and simulated heap allocations.
struct NoopHostOps;

impl PhoenixHostOps for NoopHostOps {
    fn tracking_alloc(&self, _size: usize, _align: usize) -> *mut u8 {
        std::ptr::null_mut()
    }
    fn tracking_dealloc(&self, _ptr: *mut u8, _size: usize, _align: usize) {}
    fn read_live_bytes(&self) -> i64 {
        0
    }
    fn gpui_div_new(&self, _out_div: &mut [u8; PHOENIX_DIV_SIZE]) {}
    fn gpui_div_into_any(&self, _div_buf: &mut [u8; PHOENIX_DIV_SIZE]) -> PhoenixAnyElement {
        PhoenixAnyElement::empty()
    }
    fn gpui_style_default(&self, _out_style: &mut [u8; STYLE_REFINEMENT_SIZE]) {}
    fn div_children_offset(&self) -> usize {
        0
    }
    fn interactivity_style_ptr_offset(&self) -> usize {
        0
    }
    fn release_any_element(&self, _elem: PhoenixAnyElement) {}
}

fn make_20kb_markdown_readme() -> String {
    let mut md = String::with_capacity(22 * 1024);
    md.push_str("# Mega Plugin Documentation\n\n");
    md.push_str("A comprehensive **Discord Sunrise** plugin with `inline code`, *emphasis*, and rich formatting.\n\n");
    let section = "## Section Heading\n\n\
        This paragraph explains configuration options, **keyboard shortcuts**, and *performance tips* for `sunrise-gpui`.\n\n\
        - First bullet item with **bold** text and `code_snippet()`\n\
        - Second bullet item describing how cards and overlays behave\n\
        - Third bullet item with *italic* details and a note\n\n\
        > Blockquote noting important caveats for large plugin catalogs.\n\n\
        ```rust\n\
        pub fn example(x: usize) -> usize {\n\
            x.saturating_mul(2) + 1\n\
        }\n\
        ```\n\n\
        ---\n\n";
    while md.len() < 20 * 1024 {
        md.push_str(section);
    }
    md
}

fn make_large_snapshot() -> NativeSettingsPageSnapshot {
    let readme = make_20kb_markdown_readme();
    assert!(readme.len() >= 20 * 1024);

    let plugins: Vec<NativePluginRow> = (0..200)
        .map(|i| NativePluginRow {
            id: format!("plugin-{i:03}"),
            name: format!("Awesome Plugin #{i}"),
            version: format!("1.{}.0", i % 10),
            description: format!(
                "Enhances Discord workflow #{i} with custom overlays, shortcuts, and badges."
            ),
            category: match i % 4 {
                0 => "Utility",
                1 => "Privacy",
                2 => "Chat",
                _ => "Appearance",
            }
            .to_owned(),
            enabled: i % 2 == 0,
            asks_for: if i % 5 == 0 {
                vec!["store:read".to_owned(), "styles:write".to_owned()]
            } else {
                Vec::new()
            },
            settings: vec![NativePluginSettingItem {
                key: "enabled_mode".to_owned(),
                label: "Mode".to_owned(),
                description: "Choose behavior".to_owned(),
                bool_value: Some(true),
                ..Default::default()
            }],
        })
        .collect();

    let marketplace: Vec<NativeMarketplaceEntry> = (0..100)
        .map(|i| NativeMarketplaceEntry {
            id: format!("market-pkg-{i:03}"),
            name: format!("Marketplace Package #{i}"),
            version: "2.1.0".to_owned(),
            new_version: (i % 7 == 0).then(|| "2.2.0".to_owned()),
            description: format!(
                "Community package #{i} providing rich customization and productivity tools."
            ),
            readme_markdown: if i == 0 {
                readme.clone()
            } else {
                format!("# Package {i}\n\nShort readme for package {i}.")
            },
            category: match i % 4 {
                0 => "Utility",
                1 => "Privacy",
                2 => "Chat",
                _ => "Appearance",
            }
            .to_owned(),
            authors: vec![NativeAuthorBadge {
                name: format!("Author{i}"),
                role: Some("Maintainer".to_owned()),
            }],
            discord_server: Some("https://discord.gg/sunrise".to_owned()),
            permissions: vec!["store:read".to_owned(), "styles:write".to_owned()],
            sha256: format!("{i:064x}"),
            source_path: format!("plugins/pkg-{i:03}"),
            installed: i % 3 == 0,
        })
        .collect();

    let themes: Vec<NativeThemeRow> = (0..20)
        .map(|i| NativeThemeRow {
            id: format!("theme-{i:02}"),
            name: format!("Theme #{i}"),
            description: format!("Custom CSS theme #{i}"),
            enabled: i == 0,
        })
        .collect();

    NativeSettingsPageSnapshot {
        build_version: "1.0.9999".to_owned(),
        telemetry_shield_enabled: true,
        blocked_telemetry_count: 42,
        quarantined_count: 0,
        plugins,
        marketplace,
        themes,
        marketplace_status: "100 packages loaded".to_owned(),
    }
}

fn stats_us(samples: &mut [u128]) -> (f64, u128) {
    samples.sort_unstable();
    let mean = samples.iter().sum::<u128>() as f64 / samples.len() as f64;
    let p99_idx = ((samples.len() as f64 * 0.99).ceil() as usize)
        .saturating_sub(1)
        .min(samples.len() - 1);
    (mean, samples[p99_idx])
}

fn collect_all_texts(node: &RetainedNode, out: &mut Vec<String>) {
    match &node.content {
        UiContent::Text(s) | UiContent::WrappedText(s) => out.push(s.clone()),
        _ => {}
    }
    for child in &node.children {
        collect_all_texts(child, out);
    }
}

#[test]
fn benchmark_settings_page_60_frames() {
    let _guard = TEST_LOCK.lock();
    reset_settings_ui_state_for_tests();
    let snap = make_large_snapshot();
    update_native_settings_snapshot(snap);

    let tokens = current_live_tokens();
    let patcher = StyleRefinementPatcher::canonical();
    let noop_host = NoopHostOps;

    // 1. Open Marketplace README (20 KB Markdown) and settle initial slide-in animation.
    assert!(open_marketplace_detail("market-pkg-000"));
    for _ in 0..10 {
        let page = build_settings_page_shared();
        let _ = materialize_retained_node(
            &noop_host,
            &patcher,
            &tokens,
            &page,
            std::ptr::null_mut::<c_void>(),
            std::ptr::null_mut::<c_void>(),
        );
        global_motion_engine().lock().step_dt(0.05);
    }

    // Measure 60 hover frames on README view (build_settings_page_shared + materialize_retained_node, NoopHostOps)
    let mut readme_noop_us = Vec::with_capacity(60);
    let mut readme_shared_build_us = Vec::with_capacity(60);
    for frame in 0..60 {
        let hover_id = if frame % 2 == 0 {
            Some("sunrise-market-back")
        } else {
            Some("sunrise-market-more-market-pkg-000")
        };
        set_hovered_element(hover_id);
        let t0 = Instant::now();
        let page = build_settings_page_shared();
        let t1 = Instant::now();
        let elem = materialize_retained_node(
            &noop_host,
            &patcher,
            &tokens,
            &page,
            std::ptr::null_mut::<c_void>(),
            std::ptr::null_mut::<c_void>(),
        )
        .expect("materialize readme noop");
        let t2 = Instant::now();
        noop_host.release_any_element(elem);
        readme_shared_build_us.push((t1 - t0).as_micros());
        readme_noop_us.push((t2 - t0).as_micros());
    }
    let (readme_sb_mean, readme_sb_p99) = stats_us(&mut readme_shared_build_us);
    let (readme_noop_mean, readme_noop_p99) = stats_us(&mut readme_noop_us);

    // Measure 60 hover frames on README view with SimulatedPhoenixHostOps
    let mut readme_sim_us = Vec::with_capacity(60);
    for frame in 0..60 {
        let host = SimulatedPhoenixHostOps::default();
        let hover_id = if frame % 2 == 0 {
            Some("sunrise-market-back")
        } else {
            Some("sunrise-market-more-market-pkg-000")
        };
        set_hovered_element(hover_id);
        let t0 = Instant::now();
        let page = build_settings_page_shared();
        let elem = materialize_retained_node(
            &host,
            &patcher,
            &tokens,
            &page,
            std::ptr::null_mut::<c_void>(),
            std::ptr::null_mut::<c_void>(),
        )
        .expect("materialize readme sim");
        let t1 = Instant::now();
        host.release_any_element(elem);
        readme_sim_us.push((t1 - t0).as_micros());
    }
    let (readme_sim_mean, readme_sim_p99) = stats_us(&mut readme_sim_us);

    // 2. Switch to Plugins tab (200 plugins) and settle slide-in animation.
    set_active_settings_tab(SunriseSettingsTab::Plugins);
    for _ in 0..10 {
        let page = build_settings_page_shared();
        let _ = materialize_retained_node(
            &noop_host,
            &patcher,
            &tokens,
            &page,
            std::ptr::null_mut::<c_void>(),
            std::ptr::null_mut::<c_void>(),
        );
        global_motion_engine().lock().step_dt(0.05);
    }

    // Measure 60 hover frames on 200-plugin list (NoopHostOps)
    let mut plugins_sb_us = Vec::with_capacity(60);
    let mut plugins_noop_us = Vec::with_capacity(60);
    for frame in 0..60 {
        let hover_id = format!("sunrise-plugin-gear-plugin-{:03}", frame % 200);
        set_hovered_element(Some(&hover_id));
        let t0 = Instant::now();
        let page = build_settings_page_shared();
        let t1 = Instant::now();
        let elem = materialize_retained_node(
            &noop_host,
            &patcher,
            &tokens,
            &page,
            std::ptr::null_mut::<c_void>(),
            std::ptr::null_mut::<c_void>(),
        )
        .expect("materialize plugins noop");
        let t2 = Instant::now();
        noop_host.release_any_element(elem);
        plugins_sb_us.push((t1 - t0).as_micros());
        plugins_noop_us.push((t2 - t0).as_micros());
    }
    let (plugins_sb_mean, plugins_sb_p99) = stats_us(&mut plugins_sb_us);
    let (plugins_noop_mean, plugins_noop_p99) = stats_us(&mut plugins_noop_us);

    // Measure 60 cache-miss search frames on 200-plugin list
    let mut search_us = Vec::with_capacity(60);
    for frame in 0..60 {
        let q = format!("Plugin #{}", frame % 20);
        set_settings_search_query(q);
        let t0 = Instant::now();
        let page = build_settings_page_shared();
        let elem = materialize_retained_node(
            &noop_host,
            &patcher,
            &tokens,
            &page,
            std::ptr::null_mut::<c_void>(),
            std::ptr::null_mut::<c_void>(),
        )
        .expect("materialize search");
        let elapsed = t0.elapsed().as_micros();
        noop_host.release_any_element(elem);
        search_us.push(elapsed);
    }
    let (search_mean, search_p99) = stats_us(&mut search_us);

    assert!(layer_for_element("sunrise-plugin-gear-plugin-000").is_some());
    assert!(!is_inert("sunrise-search-input"));

    println!(
        "BENCH_SUMMARY:\n\
         readme_shared_build:   mean={readme_sb_mean:.1}us  p99={readme_sb_p99}us\n\
         readme_noop_frame:     mean={readme_noop_mean:.1}us  p99={readme_noop_p99}us\n\
         readme_sim_frame:      mean={readme_sim_mean:.1}us  p99={readme_sim_p99}us\n\
         plugins_shared_build:  mean={plugins_sb_mean:.1}us  p99={plugins_sb_p99}us\n\
         plugins_noop_frame:    mean={plugins_noop_mean:.1}us  p99={plugins_noop_p99}us\n\
         plugins_search_miss:   mean={search_mean:.1}us  p99={search_p99}us"
    );
}

#[test]
fn page_tree_cache_hit_and_invalidation() {
    let _guard = TEST_LOCK.lock();
    reset_settings_ui_state_for_tests();
    let mut snap = make_large_snapshot();
    update_native_settings_snapshot(snap.clone());
    set_active_settings_tab(SunriseSettingsTab::Plugins);

    // Settle initial mount animation so page tree becomes cacheable.
    let tokens = current_live_tokens();
    for _ in 0..10 {
        let page = build_settings_page();
        let _ = resolve_node_tree(&tokens, page, SunriseCaps::empty());
        global_motion_engine().lock().step_dt(0.05);
    }

    // 1. Consecutive hover frames reuse the exact same Arc<RetainedNode>.
    set_hovered_element(Some("sunrise-plugin-gear-plugin-000"));
    let first = build_settings_page_shared();
    set_hovered_element(Some("sunrise-plugin-gear-plugin-001"));
    let second = build_settings_page_shared();
    assert!(
        Arc::ptr_eq(&first, &second),
        "hover changes must reuse cached page tree Arc"
    );

    // 2. Updating only blocked_telemetry_count must NOT invalidate the page tree cache.
    snap.blocked_telemetry_count += 1;
    update_native_settings_snapshot(snap.clone());
    let after_telemetry_only = build_settings_page_shared();
    assert!(
        Arc::ptr_eq(&second, &after_telemetry_only),
        "blocked_telemetry_count-only snapshot update must not invalidate page tree"
    );

    // 3. Updating a visible snapshot field MUST invalidate the cache.
    snap.plugins[0].enabled = !snap.plugins[0].enabled;
    update_native_settings_snapshot(snap.clone());
    let after_visible_snap = build_settings_page_shared();
    assert!(
        !Arc::ptr_eq(&after_telemetry_only, &after_visible_snap),
        "visible snapshot change must invalidate page tree"
    );

    // 4. SettingsUiState change (search query) MUST invalidate the cache.
    set_settings_search_query("Plugin #1");
    let after_search = build_settings_page_shared();
    assert!(
        !Arc::ptr_eq(&after_visible_snap, &after_search),
        "search query change must invalidate page tree"
    );
    let after_search_hit = build_settings_page_shared();
    assert!(Arc::ptr_eq(&after_search, &after_search_hit));

    // 5. Grid column breakpoint change MUST invalidate; same column count must NOT.
    record_live_settings_pane_width(900.0);
    let cols_before = build_settings_page_shared();
    record_live_settings_pane_width(910.0);
    let cols_same = build_settings_page_shared();
    assert!(
        Arc::ptr_eq(&cols_before, &cols_same),
        "pane width within same column bucket must keep cache hit"
    );
    record_live_settings_pane_width(480.0);
    let cols_narrow = build_settings_page_shared();
    assert!(
        !Arc::ptr_eq(&cols_same, &cols_narrow),
        "grid column count change must invalidate page tree"
    );

    // 6. Pending control value mutation MUST invalidate the cache.
    set_pending_value("sunrise-plugin-toggle-plugin-001", ControlValue::Bool(false));
    let after_pending = build_settings_page_shared();
    assert!(
        !Arc::ptr_eq(&cols_narrow, &after_pending),
        "pending control value change must invalidate page tree"
    );
    forget_pending_values();
    let after_forget = build_settings_page_shared();
    assert!(
        !Arc::ptr_eq(&after_pending, &after_forget),
        "clearing pending values must invalidate page tree"
    );

    // 7. visible_stage() anchor change MUST invalidate the cache.
    record_measured_anchor(
        sunrise_gpui::settings_shell::SUNRISE_NATIVE_PAGE_HOST_ID,
        ClipRectF {
            left: 100.0,
            top: 40.0,
            right: 900.0,
            bottom: 700.0,
        },
    );
    record_measured_anchor(
        "user-settings-content",
        ClipRectF {
            left: 100.0,
            top: 0.0,
            right: 900.0,
            bottom: 740.0,
        },
    );
    let after_stage = build_settings_page_shared();
    assert!(
        !Arc::ptr_eq(&after_forget, &after_stage),
        "visible_stage anchor change must invalidate page tree"
    );
}

#[test]
fn markdown_readme_cache_hit_and_invalidation() {
    let _guard = TEST_LOCK.lock();
    reset_settings_ui_state_for_tests();
    let mut snap = make_large_snapshot();
    snap.marketplace[0].readme_markdown = "# Original Heading\n\nInitial body copy.".to_owned();
    update_native_settings_snapshot(snap.clone());
    assert!(open_marketplace_detail("market-pkg-000"));

    let page1 = build_settings_page_shared();
    let mut texts1 = Vec::new();
    collect_all_texts(&page1, &mut texts1);
    assert!(texts1.iter().any(|t| t.contains("Original Heading")));

    // Update README content for the same package ID; cache must invalidate via content hash.
    snap.marketplace[0].readme_markdown = "# Updated Heading\n\nFresh body copy.".to_owned();
    update_native_settings_snapshot(snap);
    let page2 = build_settings_page_shared();
    let mut texts2 = Vec::new();
    collect_all_texts(&page2, &mut texts2);
    assert!(
        texts2.iter().any(|t| t.contains("Updated Heading")),
        "updated README markdown must invalidate markdown node cache"
    );
    assert!(
        !texts2.iter().any(|t| t.contains("Original Heading")),
        "stale README heading must not remain after update"
    );
}

#[test]
fn deep_nested_hover_ancestry_is_linear_and_exact() {
    let _guard = TEST_LOCK.lock();
    reset_settings_ui_state_for_tests();
    let tokens = current_live_tokens();

    const DEPTH: usize = 64;
    let mut leaf = RetainedNode {
        id: format!("nest-{DEPTH}"),
        style: UiStyle::default()
            .bg(ColorValue::Rgba(10, 10, 10, 255))
            .hover(UiStyle::default().bg(ColorValue::Rgba(200, 100, 50, 255))),
        ..Default::default()
    };
    for d in (0..DEPTH).rev() {
        let reveal = RetainedNode {
            id: format!("reveal-{d}"),
            show_on_hover: Some(true),
            content: UiContent::Text(format!("revealed-{d}")),
            ..Default::default()
        };
        leaf = RetainedNode {
            id: format!("nest-{d}"),
            style: UiStyle::default()
                .bg(ColorValue::Rgba(10, 10, 10, 255))
                .hover(UiStyle::default().bg(ColorValue::Rgba(200, 100, 50, 255))),
            children: vec![reveal, leaf],
            ..Default::default()
        };
    }
    let unhovered_sibling = RetainedNode {
        id: "sibling-branch".to_owned(),
        style: UiStyle::default().hover(UiStyle::default().bg(ColorValue::Rgba(50, 50, 50, 255))),
        children: vec![RetainedNode {
            id: "sibling-reveal".to_owned(),
            show_on_hover: Some(true),
            content: UiContent::Text("should-stay-hidden".to_owned()),
            ..Default::default()
        }],
        ..Default::default()
    };
    let root = RetainedNode {
        id: "nest-root".to_owned(),
        children: vec![leaf, unhovered_sibling],
        ..Default::default()
    };

    set_hovered_element(Some(&format!("nest-{DEPTH}")));
    let t0 = Instant::now();
    let resolved = resolve_node_tree(&tokens, root.clone(), SunriseCaps::empty());
    let elapsed_ms = t0.elapsed().as_millis();

    for d in 0..DEPTH {
        assert!(
            resolved.contains_id(&format!("reveal-{d}")),
            "ancestor at depth {d} must show show_on_hover child when leaf is hovered"
        );
    }
    assert!(
        !resolved.contains_id("sibling-reveal"),
        "unhovered sibling must keep show_on_hover child hidden"
    );
    assert!(
        elapsed_ms < 500,
        "O(N) hover ancestry resolution should be fast, took {elapsed_ms}ms"
    );

    // Verify borrowed materialize_retained_node matches exactly.
    let host = SimulatedPhoenixHostOps::default();
    let patcher = StyleRefinementPatcher::canonical();
    let elem = materialize_retained_node(
        &host,
        &patcher,
        &tokens,
        &root,
        std::ptr::null_mut::<c_void>(),
        std::ptr::null_mut::<c_void>(),
    )
    .expect("materialize deep nested tree");
    host.release_any_element(elem);
    let recorded_ids = host.recorded_ids();
    for d in 0..DEPTH {
        assert!(
            recorded_ids.iter().any(|id| id == &format!("reveal-{d}")),
            "borrowed materialize must emit reveal-{d}"
        );
    }
    assert!(
        !recorded_ids.iter().any(|id| id == "sibling-reveal"),
        "borrowed materialize must hide unhovered sibling-reveal"
    );
}

#[test]
fn materialize_borrowed_parity_with_resolve_node_tree() {
    let _guard = TEST_LOCK.lock();
    reset_settings_ui_state_for_tests();
    let snap = make_large_snapshot();
    update_native_settings_snapshot(snap);
    set_active_settings_tab(SunriseSettingsTab::Plugins);
    assert!(open_plugin_settings_modal("plugin-000"));

    let tokens = current_live_tokens();
    let patcher = StyleRefinementPatcher::canonical();
    let host = SimulatedPhoenixHostOps::default();

    // Hover modal done button and render via borrowed materialize_retained_node.
    set_hovered_element(Some("sunrise-modal-done"));
    let page = build_settings_page_shared();
    let elem = materialize_retained_node(
        &host,
        &patcher,
        &tokens,
        &page,
        std::ptr::null_mut::<c_void>(),
        std::ptr::null_mut::<c_void>(),
    )
    .expect("materialize modal page");
    host.release_any_element(elem);

    assert_eq!(
        layer_for_element("sunrise-modal-done"),
        Some(PaintLayer::ModalContent),
        "borrowed materialize must register modal targets on ModalContent layer"
    );
    assert!(!is_inert("sunrise-modal-done"));
    assert!(!is_disabled("sunrise-modal-done"));

    // Verify custom disabled + show_on_hover parity.
    let disabled_btn = RetainedNode {
        id: "parity-disabled-btn".to_owned(),
        disabled: true,
        on_click: Some(Arc::new(|| {})),
        children: vec![text("Disabled")],
        ..Default::default()
    };
    let host2 = SimulatedPhoenixHostOps::default();
    let elem2 = materialize_retained_node(
        &host2,
        &patcher,
        &tokens,
        &disabled_btn,
        std::ptr::null_mut::<c_void>(),
        std::ptr::null_mut::<c_void>(),
    )
    .expect("materialize disabled button");
    host2.release_any_element(elem2);
    assert!(is_disabled("parity-disabled-btn"));
}

#[test]
fn search_matching_case_insensitive_ascii_and_unicode() {
    let _guard = TEST_LOCK.lock();
    reset_settings_ui_state_for_tests();
    let mut snap = make_large_snapshot();
    snap.plugins[0].name = "Über Audio Enhancer".to_owned();
    snap.marketplace[0].name = "Café Theme Pack".to_owned();
    snap.themes[0].name = "MÜNCHEN Dark".to_owned();
    update_native_settings_snapshot(snap);

    // ASCII case-insensitive match on Plugins
    set_active_settings_tab(SunriseSettingsTab::Plugins);
    set_settings_search_query("AWESOME PLUGIN #42");
    let page = build_settings_page_shared();
    assert!(page.contains_id("sunrise-plugin-plugin-042"));
    assert!(!page.contains_id("sunrise-plugin-plugin-043"));

    // Unicode case-insensitive match on Plugins
    set_settings_search_query("über audio");
    let page = build_settings_page_shared();
    assert!(page.contains_id("sunrise-plugin-plugin-000"));
    assert!(!page.contains_id("sunrise-plugin-plugin-001"));

    // Unicode case-insensitive match on Marketplace
    set_active_settings_tab(SunriseSettingsTab::Marketplace);
    set_settings_search_query("CAFÉ THEME");
    let page = build_settings_page_shared();
    assert!(page.contains_id("sunrise-market-open-market-pkg-000"));
    assert!(!page.contains_id("sunrise-market-open-market-pkg-001"));

    // Unicode case-insensitive match on Themes
    set_active_settings_tab(SunriseSettingsTab::Themes);
    set_settings_search_query("münchen");
    let page = build_settings_page_shared();
    assert!(page.contains_id("sunrise-theme-theme-00"));
    assert!(!page.contains_id("sunrise-theme-theme-01"));
}

fn describe(node: &RetainedNode) -> String {
    let children: Vec<String> = node.children.iter().map(describe).collect();
    format!("{} {:?} {:?} {children:?}", node.id, node.style, node.content)
}

fn draw_settled_page() -> Vec<String> {
    let host = SimulatedPhoenixHostOps::default();
    let tokens = current_live_tokens();
    let patcher = StyleRefinementPatcher::canonical();
    let mut texts = Vec::new();
    for _ in 0..10 {
        host.clear_recorded_texts();
        let page = build_settings_page_shared();
        let (window, app) = (std::ptr::null_mut(), std::ptr::null_mut());
        let elem = materialize_retained_node(&host, &patcher, &tokens, &page, window, app)
            .expect("draw the page");
        host.release_any_element(elem);
        global_motion_engine().lock().step_dt(0.05);
        texts = host.recorded_texts();
    }
    texts
}

fn open_dialog_with(widgets: Vec<WidgetType>, bind: Option<BindTarget>) {
    let mut body_nodes = vec![UiNode {
        id: 1,
        widget_type: WidgetType::Column,
        children: (2..2 + widgets.len() as u32).collect(),
        ..Default::default()
    }];
    body_nodes.extend(widgets.into_iter().zip(2..).map(|(widget_type, id)| UiNode {
        id,
        key: Some(format!("part-{id}")),
        widget_type,
        bind: bind.clone(),
        ..Default::default()
    }));
    let inside = UiNode {
        id: 50,
        widget_type: WidgetType::Text("Inside the card".to_owned()),
        ..Default::default()
    };
    if let WidgetType::Card { .. } = body_nodes[1].widget_type {
        body_nodes[1].children.push(inside.id);
        body_nodes.push(inside);
    }
    open_custom_modal(ModalSpec {
        modal_id: "cache-dialog".to_owned(),
        plugin_id: "cache-plugin".to_owned(),
        title: "Dialog".to_owned(),
        body_root: Some(1),
        body_nodes,
        ..Default::default()
    });
}

#[test]
fn the_tab_under_the_pointer_is_underlined() {
    let _guard = TEST_LOCK.lock();
    reset_settings_ui_state_for_tests();
    update_native_settings_snapshot(make_large_snapshot());
    set_active_settings_tab(SunriseSettingsTab::Plugins);
    fn find<'a>(node: &'a RetainedNode, id: &str) -> Option<&'a RetainedNode> {
        if node.id == id {
            return Some(node);
        }
        node.children.iter().find_map(|child| find(child, id))
    }
    let tab = |hovered: Option<&str>| {
        set_hovered_element(hovered);
        let page = build_settings_page_shared();
        describe(find(&page, "sunrise-tab-themes").expect("tab"))
    };
    set_hovered_element(None);
    draw_settled_page();
    let plain = tab(None);
    let hovered = tab(Some("sunrise-tab-themes"));
    assert_ne!(plain, hovered, "the hovered tab gets a line");
    assert_eq!(tab(Some("sunrise-tab-plugins")), plain, "the line goes with the pointer");
    assert_eq!(tab(Some("sunrise-tab-themes")), hovered);
    set_hovered_element(None);
}

#[test]
fn controls_in_a_plugins_dialog_react() {
    let _guard = TEST_LOCK.lock();
    reset_settings_ui_state_for_tests();
    update_native_settings_snapshot(NativeSettingsPageSnapshot::default());

    open_dialog_with(
        vec![WidgetType::Card {
            title: Some("More".to_owned()),
            subtitle: None,
            collapsible: true,
            open: false,
        }],
        None,
    );
    let inside = |texts: &[String]| texts.iter().any(|t| t == "Inside the card");
    assert!(!inside(&draw_settled_page()));
    assert!(dispatch_native_hitbox_by_id("sunrise-sdk-modal-cache-dialog-part-2-header"));
    assert!(inside(&draw_settled_page()), "a click opens the card");

    let options = vec![
        ("a".to_owned(), "First".to_owned()),
        ("b".to_owned(), "Second".to_owned()),
    ];
    let selected = "a".to_owned();
    open_dialog_with(vec![WidgetType::Select { selected, options }], None);
    let has_list = |texts: &[String]| texts.iter().any(|t| t == "Second");
    assert!(!has_list(&draw_settled_page()));
    assert!(dispatch_native_hitbox_by_id("sunrise-sdk-modal-cache-dialog-part-2"));
    assert!(has_list(&draw_settled_page()), "a click opens the list");

    let bind = BindTarget::Local {
        surface_id: "cache-dialog".to_owned(),
        key: "on".to_owned(),
    };
    open_dialog_with(vec![WidgetType::Toggle(false)], Some(bind));
    let toggle = "sunrise-sdk-modal-cache-dialog-part-2";
    draw_settled_page();
    for wanted in [true, false, true] {
        assert!(dispatch_native_hitbox_by_id(toggle));
        assert_eq!(get_local_bind_bool("cache-dialog", "on"), Some(wanted));
        let page = describe(&build_settings_page_shared());
        assert!(page.contains(&format!("ManaSwitch {{ checked: {wanted}")), "shows {wanted}");
        draw_settled_page();
    }
    reset_settings_ui_state_for_tests();
}

#[test]
fn a_clock_in_a_plugins_dialog_runs() {
    let _guard = TEST_LOCK.lock();
    reset_settings_ui_state_for_tests();
    update_native_settings_snapshot(NativeSettingsPageSnapshot::default());
    let at_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_secs_f64()
        * 1000.0;
    let clock = ClockSpec {
        from_ms: 0.0,
        to_ms: None,
        at_ms,
        rate: 100.0,
        running: true,
    };
    open_dialog_with(vec![WidgetType::Clock(clock)], None);
    let first = draw_settled_page();
    std::thread::sleep(std::time::Duration::from_millis(50));
    assert_ne!(first, draw_settled_page());
    reset_settings_ui_state_for_tests();
}

#[test]
fn a_page_with_a_value_that_waits_is_not_kept() {
    let _guard = TEST_LOCK.lock();
    reset_settings_ui_state_for_tests();
    update_native_settings_snapshot(make_large_snapshot());
    set_active_settings_tab(SunriseSettingsTab::Plugins);
    draw_settled_page();
    set_pending_value("sunrise-plugin-toggle-plugin-001", ControlValue::Bool(true));
    let first = build_settings_page_shared();
    assert!(!Arc::ptr_eq(&first, &build_settings_page_shared()), "it can run out at any time");
    forget_pending_values();
    let settled = build_settings_page_shared();
    assert!(Arc::ptr_eq(&settled, &build_settings_page_shared()));
}
