use std::collections::BTreeMap;
use std::io::Cursor;
use std::sync::Arc;
use sunrise_abi::{
    A11yMeta, ColorValue, CompiledStylesheet, DisplayValue, Edges, EffectPatch, ExprValue, FlexDir,
    IntrinsicSize, KeyframeDef, KeyframeStop, LayerOrder, LengthValue, LocatorTable, OverflowValue,
    PluginManifest, PluginPermission, PluginSettingDef, PositionValue,
    SLOT_MESSAGE_ACCESSORY, SLOT_MESSAGE_TIME, SLOT_SETTINGS_PAGE, SLOT_USER_AREA_BUTTON,
    ScrollPolicy, SettingOptionType, SettingSelectChoice, SlotCommitBatch, SlotCommitSink,
    SlotStatus, StyleProps, StylesheetRegistry, SunriseCaps, TaffyPatch, TemplateChildSpec,
    TemplateDef, TemplateExpr, TransitionSpec, UiNode, UiOp, VisualStylePatch, WallpaperSpec,
    WidgetType,
};
use sunrise_css::compile_stylesheet;
use sunrise_gpui::animations::{AnimatedPropertyValue, AnimationClock, CubicBezier};
use sunrise_gpui::d3d11_renderer::{
    OVERLAY_PS_HLSL, OVERLAY_VS_HLSL, UNDERLAY_PS_HLSL, UNDERLAY_VS_HLSL, compile_hlsl,
};
use sunrise_gpui::dcomp::{
    ClipRectF, DCompSandwich, SandwichLayerSlot, create_premultiplied_swapchain_desc,
};
use sunrise_gpui::drawer::{DrawerPluginEntry, DrawerTab, DrawerThemeEntry};
use sunrise_gpui::picker::{ElementPicker, build_sunrise_selector, compute_box_model};
use sunrise_gpui::scope_tree::{
    PHOENIX_TAFFY_DISPLAY_NONE_BYTE, ScopeTree, TaffyGeometrySnapshot, extract_trailing_snowflake,
};
use sunrise_gpui::seams::{
    ManaThemeTokens, STYLE_REFINEMENT_SIZE, StyleRefinementPatcher,
    canonical_phoenix_style_map, encode_gpui_length,
};
use sunrise_gpui::theme_colors::ThemeColors;
use sunrise_gpui::slots::{
    BoundsTreeSnapshot, MapTemplateContext, SlotRegistry, TemplateEvalContext,
    evaluate_template_to_node, evaluate_template_tree,
};
use sunrise_gpui::splicer::{
    DeferredDrawGuard, PHOENIX_DIV_CHILDREN_DEFAULT_OFFSET, PhoenixHostOps,
    SimulatedPhoenixHostOps, VNodeMaterializer, is_in_deferred_draw,
};
use sunrise_gpui::test_support::{MockPrepaintDiv, mock_div_prepaint_noop};
use sunrise_gpui::underlay::{D3D11UnderlayRenderer, UnderlayWallpaper};
use sunrise_gpui::wndproc::{HotkeyAction, InputRouter, OverlayHitRect, WindowInputDecision};
use sunrise_gpui::{GpuiSubsystem, rect_from_xywh};
use windows::Win32::Graphics::Direct3D11::ID3D11DeviceContext;
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM,
};

static GLOBAL_DETOUR_TEST_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

struct ThreadScopedTrackingAllocator;

static TRACKING_TID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
static TRACKED_MIN_BYTES: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(usize::MAX);
static TRACKED_LARGE_ALLOC_COUNT: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);
static TRACKED_LARGE_ALLOC_BYTES: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

#[inline]
fn record_tracked_alloc(size: usize) {
    let tid = TRACKING_TID.load(std::sync::atomic::Ordering::Relaxed);
    if tid != 0
        && unsafe { windows::Win32::System::Threading::GetCurrentThreadId() } == tid
        && size >= TRACKED_MIN_BYTES.load(std::sync::atomic::Ordering::Relaxed)
    {
        TRACKED_LARGE_ALLOC_COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        TRACKED_LARGE_ALLOC_BYTES.fetch_add(size, std::sync::atomic::Ordering::Relaxed);
    }
}

unsafe impl std::alloc::GlobalAlloc for ThreadScopedTrackingAllocator {
    unsafe fn alloc(&self, layout: std::alloc::Layout) -> *mut u8 {
        record_tracked_alloc(layout.size());
        unsafe { std::alloc::System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: std::alloc::Layout) {
        unsafe { std::alloc::System.dealloc(ptr, layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: std::alloc::Layout) -> *mut u8 {
        record_tracked_alloc(layout.size());
        unsafe { std::alloc::System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: std::alloc::Layout, new_size: usize) -> *mut u8 {
        record_tracked_alloc(new_size);
        unsafe { std::alloc::System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static TEST_ALLOCATOR: ThreadScopedTrackingAllocator = ThreadScopedTrackingAllocator;

struct LargeAllocTrackGuard;

impl LargeAllocTrackGuard {
    fn start(min_bytes: usize) -> Self {
        use std::sync::atomic::Ordering;
        TRACKED_LARGE_ALLOC_COUNT.store(0, Ordering::Release);
        TRACKED_LARGE_ALLOC_BYTES.store(0, Ordering::Release);
        TRACKED_MIN_BYTES.store(min_bytes, Ordering::Release);
        let tid = unsafe { windows::Win32::System::Threading::GetCurrentThreadId() };
        TRACKING_TID.store(tid, Ordering::Release);
        Self
    }

    fn stats(&self) -> (usize, usize) {
        use std::sync::atomic::Ordering;
        (
            TRACKED_LARGE_ALLOC_COUNT.load(Ordering::Acquire),
            TRACKED_LARGE_ALLOC_BYTES.load(Ordering::Acquire),
        )
    }
}

impl Drop for LargeAllocTrackGuard {
    fn drop(&mut self) {
        use std::sync::atomic::Ordering;
        TRACKING_TID.store(0, Ordering::Release);
        TRACKED_MIN_BYTES.store(usize::MAX, Ordering::Release);
    }
}

#[test]
fn post_order_scope_ownership_prevents_ancestor_id_bleed_and_margin_multiplication() {
    let mut tree = ScopeTree::new();
    let mut sheet = compile_stylesheet(
        r#"
        [id^="message-row-"] { margin: 6px 12px 6px 12px; padding: 4px; }
        [id^="message-time-"] { margin-right: 48px; }
        "#,
    );
    sheet.id = "scope-test".to_owned();
    sheet.layer_order = LayerOrder::User;
    tree.upsert_stylesheet(sheet);
    tree.begin_frame();

    tree.on_scope_push("message-row-1234567890");
    tree.on_taffy_node_sync(10, &[], TaffyGeometrySnapshot::with_bounds(0.0, 0.0, 40.0, 40.0));
    tree.on_taffy_node_sync(11, &[], TaffyGeometrySnapshot::with_bounds(44.0, 0.0, 120.0, 20.0));

    tree.on_scope_push("message-time-1234567890");
    tree.on_taffy_node_sync(20, &[], TaffyGeometrySnapshot::with_bounds(170.0, 0.0, 48.0, 16.0));
    tree.on_taffy_node_sync(21, &[20], TaffyGeometrySnapshot::with_bounds(170.0, 0.0, 52.0, 18.0));
    let time_owner = tree.on_scope_drop();
    assert_eq!(time_owner, Some(21));

    tree.on_taffy_node_sync(12, &[11, 21], TaffyGeometrySnapshot::with_bounds(44.0, 0.0, 300.0, 20.0));
    tree.on_taffy_node_sync(13, &[10, 12], TaffyGeometrySnapshot::with_bounds(0.0, 0.0, 600.0, 48.0));
    let row_owner = tree.on_scope_drop();
    assert_eq!(row_owner, Some(13));

    assert_eq!(
        tree.node(13).unwrap().owner_element_id.as_deref(),
        Some("message-row-1234567890")
    );
    assert_eq!(tree.node(13).unwrap().snowflake, Some(1234567890));
    assert_eq!(
        tree.node(21).unwrap().owner_element_id.as_deref(),
        Some("message-time-1234567890")
    );
    assert_eq!(tree.node(21).unwrap().snowflake, Some(1234567890));

    for &anon in &[10u64, 11, 12, 20] {
        assert_eq!(
            tree.node(anon).unwrap().owner_element_id,
            None,
            "anonymous child node {anon} must not inherit ancestor GlobalElementId"
        );
        assert_eq!(tree.node(anon).unwrap().snowflake, None);
    }

    let report = tree.evaluate_top_down_before_compute();
    assert_eq!(report.evaluated_nodes, 6);
    assert_eq!(report.matched_nodes, 2);

    let row_patch = report.resolved.get(&13).expect("message-row owner matched");
    assert_eq!(
        row_patch.taffy.margin,
        Some([
            Some(LengthValue::Px(6.0)),
            Some(LengthValue::Px(12.0)),
            Some(LengthValue::Px(6.0)),
            Some(LengthValue::Px(12.0)),
        ])
    );

    let time_patch = report.resolved.get(&21).expect("message-time owner matched");
    assert_eq!(
        time_patch.taffy.margin,
        Some([None, Some(LengthValue::Px(48.0)), None, None])
    );

    for &anon in &[10u64, 11, 12, 20] {
        assert!(
            !report.resolved.contains_key(&anon),
            "anonymous child {anon} must never receive multiplied margin/padding"
        );
    }
}

#[test]
fn top_down_selector_pass_combinators_snowflakes_a11y_and_display_none_hitbox_suppression() {
    assert_eq!(
        extract_trailing_snowflake("message-time-1234567890"),
        Some(1234567890)
    );
    assert_eq!(
        extract_trailing_snowflake("username-badges-9876543210"),
        Some(9876543210)
    );
    assert_eq!(extract_trailing_snowflake("channel-sidebar-resize"), None);

    let mut tree = ScopeTree::new();
    let css = r#"
        #app-shell:has(view(voice-connected)) > #user-area { width: 260px; }
        #list > *:nth-child(2) { height: 42px; }
        #first-item + #second-item { padding-left: 16px; }
        [role="button"][label="Send Message"] { width: 44px; }
        view(member-list) { display: none; }
    "#;
    let mut sheet = compile_stylesheet(css);
    sheet.id = "combinators".to_owned();
    sheet.layer_order = LayerOrder::User;
    tree.upsert_stylesheet(sheet);

    tree.cache_a11y_meta(
        "app-shell/send-btn",
        A11yMeta {
            role: Some("button".to_owned()),
            label: Some("Send Message".to_owned()),
            checked: None,
            disabled: None,
        },
    );

    tree.begin_frame();
    tree.on_scope_push("app-shell");

    tree.on_taffy_node_sync(100, &[], TaffyGeometrySnapshot::with_bounds(0.0, 0.0, 200.0, 40.0));
    tree.set_node_metadata(
        100,
        Some("voice-connected".to_owned()),
        None,
        Vec::new(),
        Vec::new(),
        0,
    );

    tree.on_scope_push("user-area");
    tree.on_taffy_node_sync(101, &[], TaffyGeometrySnapshot::with_bounds(0.0, 640.0, 240.0, 60.0));
    tree.on_scope_drop();

    tree.on_scope_push("list");
    tree.on_scope_push("first-item");
    tree.on_taffy_node_sync(201, &[], TaffyGeometrySnapshot::with_bounds(0.0, 100.0, 200.0, 30.0));
    tree.on_scope_drop();
    tree.on_scope_push("second-item");
    tree.on_taffy_node_sync(202, &[], TaffyGeometrySnapshot::with_bounds(0.0, 130.0, 200.0, 30.0));
    tree.on_scope_drop();
    tree.on_taffy_node_sync(200, &[201, 202], TaffyGeometrySnapshot::with_bounds(0.0, 100.0, 200.0, 60.0));
    tree.on_scope_drop();

    tree.on_scope_push("send-btn");
    tree.on_taffy_node_sync(300, &[], TaffyGeometrySnapshot::with_bounds(500.0, 650.0, 36.0, 36.0));
    tree.on_scope_drop();

    tree.on_taffy_node_sync(400, &[], TaffyGeometrySnapshot::with_bounds(1000.0, 0.0, 240.0, 720.0));
    tree.set_node_metadata(
        400,
        Some("member-list".to_owned()),
        None,
        Vec::new(),
        Vec::new(),
        0,
    );

    tree.on_taffy_node_sync(
        1,
        &[100, 101, 200, 300, 400],
        TaffyGeometrySnapshot::with_bounds(0.0, 0.0, 1280.0, 720.0),
    );
    tree.on_scope_drop();

    let report = tree.evaluate_top_down_before_compute();

    assert_eq!(
        report.resolved.get(&101).unwrap().taffy.width,
        Some(LengthValue::Px(260.0))
    );
    let second = report.resolved.get(&202).expect("second-item matched + and :nth-child(2)");
    assert_eq!(second.taffy.height, Some(LengthValue::Px(42.0)));
    assert_eq!(
        second.taffy.padding,
        Some([None, None, None, Some(LengthValue::Px(16.0))])
    );
    assert_eq!(
        report.resolved.get(&300).unwrap().taffy.width,
        Some(LengthValue::Px(44.0))
    );

    let hidden = report.resolved.get(&400).expect("member-list matched display:none");
    assert!(hidden.suppress_hitbox);
    assert_eq!(hidden.display_none_byte, Some(PHOENIX_TAFFY_DISPLAY_NONE_BYTE));
    assert!(report.suppressed_hitboxes.contains(&400));
    assert!(tree.node(400).unwrap().hitbox_suppressed);
    assert_eq!(
        tree.node(400).unwrap().geometry.display_byte,
        PHOENIX_TAFFY_DISPLAY_NONE_BYTE
    );
    let hit_on_hidden = tree.hit_test_deepest(1100.0, 200.0);
    assert_ne!(hit_on_hidden.map(|n| n.node_id), Some(400));
}

#[test]
fn d3d11_hlsl_shaders_compile_with_d3dcompiler_47() {
    let overlay_vs = compile_hlsl(OVERLAY_VS_HLSL, "vs_main", "vs_5_0").expect("overlay vs");
    let overlay_ps = compile_hlsl(OVERLAY_PS_HLSL, "ps_main", "ps_5_0").expect("overlay ps");
    let underlay_vs = compile_hlsl(UNDERLAY_VS_HLSL, "vs_main", "vs_5_0").expect("underlay vs");
    let underlay_ps = compile_hlsl(UNDERLAY_PS_HLSL, "ps_main", "ps_5_0").expect("underlay ps");

    for (name, bytecode) in [
        ("overlay_vs", &overlay_vs),
        ("overlay_ps", &overlay_ps),
        ("underlay_vs", &underlay_vs),
        ("underlay_ps", &underlay_ps),
    ] {
        assert!(bytecode.len() > 64, "{name} bytecode unexpectedly small");
        assert_eq!(&bytecode[..4], b"DXBC", "{name} missing DXBC container magic");
    }
}

#[test]
fn style_refinement_640b_patcher_checks_its_offsets() {
    let patcher = StyleRefinementPatcher::canonical();
    assert!(patcher.is_valid());

    let mut bad_map = canonical_phoenix_style_map();
    bad_map.fields.insert("visibility".to_owned(), 624);
    assert!(StyleRefinementPatcher::from_map(bad_map).is_err());

    let mut buf = [0u8; STYLE_REFINEMENT_SIZE];
    let taffy = TaffyPatch {
        display: Some(DisplayValue::Flex),
        position: Some(PositionValue::Absolute),
        overflow_x: Some(OverflowValue::Hidden),
        overflow_y: Some(OverflowValue::Scroll),
        flex_direction: Some(FlexDir::Column),
        width: Some(LengthValue::Percent(100.0)),
        height: Some(LengthValue::Px(48.0)),
        padding: Some([
            Some(LengthValue::Px(8.0)),
            None,
            Some(LengthValue::Px(8.0)),
            None,
        ]),
        margin: Some([None, Some(LengthValue::Px(48.0)), None, None]),
        aspect_ratio: Some(1.5),
        scrollbar_width: Some(6.0),
        ..Default::default()
    };
    let visual = VisualStylePatch {
        background: Some(ColorValue::Rgba(88, 101, 242, 255)),
        corner_radii: Some(Edges::all(10.0)),
        visibility_hidden: Some(true),
        ..Default::default()
    };
    let tokens = ManaThemeTokens::default();

    let writes = patcher
        .patch_buffer(&mut buf, &taffy, &visual, &tokens, true)
        .expect("patch 640B style");
    assert!(writes >= 10);

    assert_eq!(buf[631], 1);
    assert_eq!(buf[629], 1);
    assert_eq!(buf[624], 2);
    assert_eq!(buf[625], 3);
    assert_eq!(buf[626], 1);
    assert_eq!(buf[632], 1);

    let width_bits = u64::from_le_bytes(buf[488..496].try_into().unwrap());
    assert_eq!(width_bits, 0x3F80_0000_0000_0002u64);
    let height_bits = u64::from_le_bytes(buf[496..504].try_into().unwrap());
    assert_eq!(height_bits, encode_gpui_length(LengthValue::Px(48.0)));
    let margin_right = u64::from_le_bytes(buf[544..552].try_into().unwrap());
    assert_eq!(margin_right, encode_gpui_length(LengthValue::Px(48.0)));
    let bg_tag = u32::from_le_bytes(buf[336..340].try_into().unwrap());
    let bg_space = u32::from_le_bytes(buf[340..344].try_into().unwrap());
    let bg_alpha = f32::from_le_bytes(buf[356..360].try_into().unwrap());
    assert_eq!(bg_tag, 0);
    assert_eq!(bg_space, 0);
    assert!((bg_alpha - 1.0).abs() < 1e-4);

    let mut visual_only_buf = [0u8; STYLE_REFINEMENT_SIZE];
    visual_only_buf[340..344].copy_from_slice(&2u32.to_le_bytes());
    patcher
        .patch_buffer(&mut visual_only_buf, &taffy, &visual, &tokens, false)
        .expect("visual-only patch");
    assert_eq!(visual_only_buf[631], 0);
    assert_eq!(u32::from_le_bytes(visual_only_buf[336..340].try_into().unwrap()), 0);
    assert_eq!(u32::from_le_bytes(visual_only_buf[340..344].try_into().unwrap()), 0);
}

#[test]
fn egui_safe_mode_drawer_renders_all_tabs_and_plugin_settings_form() {
    let _detour_guard = GLOBAL_DETOUR_TEST_LOCK.lock();
    let mut locators = LocatorTable::default();
    locators.set_caps(SunriseCaps::tier0() | SunriseCaps::tier1());
    locators.quarantine("gpui_div_request_layout");
    let sub = GpuiSubsystem::new(locators, None);

    {
        let mut drawer = sub.drawer.lock();
        drawer.plugins.push(DrawerPluginEntry {
            manifest: PluginManifest {
                id: "message-latency".to_owned(),
                name: "MessageLatency".to_owned(),
                version: "1.0.0".to_owned(),
                description: "Displays message send latency next to timestamps".to_owned(),
                authors: vec!["Sunrise".to_owned()],
                entry: "message-latency.js".to_owned(),
                builtin: true,
                is_wasm: false,
                permissions: PluginPermission::STORE_READ | PluginPermission::UI_SLOTS,
                subscribed_events: vec!["MESSAGE_CREATE".to_owned()],
            },
            enabled: true,
            settings_defs: vec![
                PluginSettingDef {
                    key: "showMs".to_owned(),
                    label: "Show Milliseconds".to_owned(),
                    description: "Display sub-second precision".to_owned(),
                    option_type: SettingOptionType::Boolean,
                    default_json: "true".to_owned(),
                    choices: Vec::new(),
                    min: None,
                    max: None,
                    step: None,
                    restart_needed: false,
                },
                PluginSettingDef {
                    key: "threshold".to_owned(),
                    label: "Warn Threshold".to_owned(),
                    description: "Highlight slow messages".to_owned(),
                    option_type: SettingOptionType::Slider,
                    default_json: "500".to_owned(),
                    choices: Vec::new(),
                    min: Some(100.0),
                    max: Some(5000.0),
                    step: Some(50.0),
                    restart_needed: false,
                },
                PluginSettingDef {
                    key: "format".to_owned(),
                    label: "Badge Style".to_owned(),
                    description: "Visual badge preset".to_owned(),
                    option_type: SettingOptionType::Select,
                    default_json: "\"compact\"".to_owned(),
                    choices: vec![
                        SettingSelectChoice {
                            label: "Compact".to_owned(),
                            value: "compact".to_owned(),
                        },
                        SettingSelectChoice {
                            label: "Verbose".to_owned(),
                            value: "verbose".to_owned(),
                        },
                    ],
                    min: None,
                    max: None,
                    step: None,
                    restart_needed: false,
                },
            ],
            settings_values: BTreeMap::new(),
        });
        drawer.selected_plugin = Some("message-latency".to_owned());
        drawer.themes.push(DrawerThemeEntry {
            id: "frosted-midnight".to_owned(),
            name: "Frosted Midnight".to_owned(),
            author: Some("Sunrise".to_owned()),
            description: Some("Dark glass palette".to_owned()),
            enabled: true,
            is_legacy: false,
            diagnostics: Vec::new(),
        });
        drawer.quick_css = "#channel-sidebar-resize { width: 2px; }".to_owned();
        drawer.diagnostics.caps = SunriseCaps::tier0() | SunriseCaps::tier1();
        drawer.diagnostics.quarantined_hooks = vec!["gpui_div_request_layout".to_owned()];
        drawer.diagnostics.slots = sub.slot_diagnostics();
    }

    let mut theme_sheet = compile_stylesheet(":root { --bg-primary: #1a1b26; }");
    theme_sheet.id = "test-theme".to_owned();
    sub.upsert_stylesheet(theme_sheet).expect("upsert stylesheet");
    assert_eq!(sub.list_stylesheet_ids(), vec!["test-theme".to_owned()]);

    let decision = sub.input_router.lock().route_key_down(b'S' as u32, true, true, false);
    assert!(matches!(decision, WindowInputDecision::ConsumeByOverlay { .. }));

    let bounds = BoundsTreeSnapshot::new();
    for tab in [
        DrawerTab::Plugins,
        DrawerTab::Themes,
        DrawerTab::QuickCss,
        DrawerTab::Diagnostics,
    ] {
        sub.drawer.lock().active_tab = tab;
        let empty_ctx = MapTemplateContext::default();
        let out = sub.tick_frame(1280.0, 720.0, 1.0, 1000, 16, &bounds, &|_, _, _, eval| {
            eval(&empty_ctx)
        });
        assert!(out.overlay_active);
        assert!(sub.drawer.lock().open);
        assert!(sub.drawer.lock().last_panel_rect.is_some());
        let prims = sub
            .egui_ctx
            .lock()
            .tessellate(out.egui_output.shapes, 1.0);
        assert!(!prims.is_empty(), "drawer tab {tab:?} must emit tessellated primitives");
    }
}

#[test]
fn slot_native_to_overlay_degradation_scissor_clip_and_bounds_tree_occlusion() {
    let caps_full = SunriseCaps::OVERLAY_DCOMP
        | SunriseCaps::NATIVE_DIV_SPLICE
        | SunriseCaps::MESSAGE_SLOTS
        | SunriseCaps::SHELL_SLOTS
        | SunriseCaps::SETTINGS_PAGE;
    let registry = SlotRegistry::new(caps_full, Vec::new());

    assert_eq!(registry.slot_status(SLOT_MESSAGE_TIME), SlotStatus::ActiveNative);
    assert_eq!(registry.slot_status(SLOT_SETTINGS_PAGE), SlotStatus::ActiveNative);

    registry
        .mount_template(TemplateDef {
            plugin_id: "message-latency".to_owned(),
            slot_id: SLOT_MESSAGE_TIME.to_owned(),
            when_expr: Some(TemplateExpr::Gt(
                Box::new(TemplateExpr::Meta("latency_ms".to_owned())),
                Box::new(TemplateExpr::Const(ExprValue::Int(0))),
            )),
            badge_text: Some(TemplateExpr::Concat(vec![
                TemplateExpr::Const(ExprValue::Str("+".to_owned())),
                TemplateExpr::FormatDecimal {
                    value: Box::new(TemplateExpr::Div(
                        Box::new(TemplateExpr::Meta("latency_ms".to_owned())),
                        Box::new(TemplateExpr::Const(ExprValue::Float(1000.0))),
                    )),
                    precision: 2,
                    suffix: "s".to_owned(),
                },
            ])),
            fg_expr: Some(TemplateExpr::Const(ExprValue::Str("#23a55a".to_owned()))),
            bg_expr: None,
            classes: vec!["latency-pill".to_owned()],
            style: StyleProps {
                font_size: Some(11.0),
                ..Default::default()
            },
            on_click: Some(7),
            ..Default::default()
        })
        .expect("mount template");

    registry
        .commit_slot_batch(SlotCommitBatch {
            plugin_id: "message-logger".to_owned(),
            slot_id: SLOT_MESSAGE_ACCESSORY.to_owned(),
            target_id: 999,
            ops: vec![UiOp::ReplaceTree {
                root: Some(1),
                nodes: vec![UiNode {
                    id: 1,
                    widget_type: WidgetType::Badge("edited (2)".to_owned()),
                    style: StyleProps::default(),
                    classes: Vec::new(),
                    on_click: Some(11),
                    on_change: None,
                    children: Vec::new(),
                    ..Default::default()
                }],
            }],
            intrinsic_size: IntrinsicSize {
                width: Some(80.0),
                height: Some(22.0),
                min_height: None,
            },
            scroll_policy: ScrollPolicy::Reserve,
        })
        .expect("commit accessory batch");

    registry.set_caps(SunriseCaps::OVERLAY_DCOMP);
    assert_eq!(registry.slot_status(SLOT_MESSAGE_TIME), SlotStatus::DegradedOverlay);
    assert_eq!(registry.slot_status(SLOT_MESSAGE_ACCESSORY), SlotStatus::DegradedOverlay);

    let mut scope_tree = ScopeTree::new();
    scope_tree.begin_frame();
    scope_tree.on_scope_push("message-time-999");
    scope_tree.on_taffy_node_sync(1, &[], TaffyGeometrySnapshot::with_bounds(120.0, 200.0, 50.0, 18.0));
    scope_tree.on_scope_drop();
    scope_tree.set_node_bounds_and_mask(
        1,
        rect_from_xywh(120.0, 200.0, 50.0, 18.0),
        rect_from_xywh(0.0, 48.0, 1280.0, 620.0),
    );

    scope_tree.on_scope_push("message-content-999");
    scope_tree.on_taffy_node_sync(2, &[], TaffyGeometrySnapshot::with_bounds(120.0, 224.0, 300.0, 24.0));
    scope_tree.on_scope_drop();
    scope_tree.set_node_bounds_and_mask(
        2,
        rect_from_xywh(120.0, 224.0, 300.0, 24.0),
        rect_from_xywh(0.0, 48.0, 1280.0, 620.0),
    );

    let mut bounds_tree = BoundsTreeSnapshot::new();
    let mut ctx = MapTemplateContext::default();
    ctx.meta
        .insert("latency_ms".to_owned(), ExprValue::Int(2450));
    let provider =
        |_plugin: &str, _slot: &str, _sf: u64, eval: &mut dyn FnMut(&dyn TemplateEvalContext)| {
            eval(&ctx);
        };

    let (batches, hit_rects) =
        registry.build_overlay_fallback_batches(&mut scope_tree, &bounds_tree, &provider);
    assert_eq!(batches.len(), 2);
    assert_eq!(hit_rects.len(), 2);

    let report = scope_tree.evaluate_top_down_before_compute();
    assert!(report.resolved.get(&1).unwrap().gutter_reserve.right > 30.0);
    assert!(report.resolved.get(&2).unwrap().gutter_reserve.bottom >= 26.0);

    bounds_tree.insert_draw_rect(rect_from_xywh(100.0, 190.0, 350.0, 90.0), 500);
    let (occluded_batches, occluded_hits) =
        registry.build_overlay_fallback_batches(&mut scope_tree, &bounds_tree, &provider);
    assert!(occluded_batches.is_empty());
    assert!(occluded_hits.is_empty());

    registry.set_caps(SunriseCaps::empty());
    assert_eq!(registry.slot_status(SLOT_MESSAGE_TIME), SlotStatus::Unavailable);
}

#[test]
fn native_vnode_materializer_smallvec_spill_and_tracking_allocator_zero_leak() {
    let _guard = GLOBAL_DETOUR_TEST_LOCK.lock();
    let host = Arc::new(SimulatedPhoenixHostOps::new(
        PHOENIX_DIV_CHILDREN_DEFAULT_OFFSET,
    ));
    let mat = VNodeMaterializer::new(host.clone(), StyleRefinementPatcher::canonical());
    let tokens = ManaThemeTokens::default();

    let nodes = vec![
        UiNode {
            id: 1,
            widget_type: WidgetType::Row,
            style: StyleProps {
                gap: Some(4.0),
                padding: Some(Edges::all(6.0)),
                bg: Some(ColorValue::Rgba(43, 45, 49, 255)),
                ..Default::default()
            },
            classes: Vec::new(),
            on_click: None,
            on_change: None,
            children: vec![2, 3, 4, 5],
            ..Default::default()
        },
        UiNode {
            id: 2,
            widget_type: WidgetType::Badge("+0.42s".to_owned()),
            style: StyleProps::default(),
            classes: Vec::new(),
            on_click: None,
            on_change: None,
            children: Vec::new(),
            ..Default::default()
        },
        UiNode {
            id: 3,
            widget_type: WidgetType::Text("he/him".to_owned()),
            style: StyleProps::default(),
            classes: Vec::new(),
            on_click: None,
            on_change: None,
            children: Vec::new(),
            ..Default::default()
        },
        UiNode {
            id: 4,
            widget_type: WidgetType::Icon("desktop".to_owned()),
            style: StyleProps::default(),
            classes: Vec::new(),
            on_click: None,
            on_change: None,
            children: Vec::new(),
            ..Default::default()
        },
        UiNode {
            id: 5,
            widget_type: WidgetType::Button {
                label: "Copy".to_owned(),
                variant: "primary".to_owned(),
                disabled: false,
            },
            style: StyleProps::default(),
            classes: Vec::new(),
            on_click: Some(9),
            on_change: None,
            children: Vec::new(),
            ..Default::default()
        },
    ];

    assert_eq!(host.read_live_bytes(), 0);
    for _ in 0..500 {
        let elem = mat
            .materialize_tree(&nodes, 1, &tokens)
            .expect("materialize tree");
        assert!(elem.is_valid());
        assert_eq!(elem.vtable_ptr, host.phoenix_div_vtable_addr());
        assert!(host.read_live_bytes() > 0);
        mat.release_element(elem);
    }
    assert_eq!(host.read_live_bytes(), 0);

    assert!(!is_in_deferred_draw());
    {
        let guard = DeferredDrawGuard::try_enter().expect("outer deferred draw");
        assert!(is_in_deferred_draw());
        assert!(DeferredDrawGuard::try_enter().is_none());
        drop(guard);
    }
    assert!(!is_in_deferred_draw());
}

#[test]
fn dcomp_rewrap_order_and_swapchain_format() {
    let mut sandwich = DCompSandwich::new();
    sandwich.simulate_rewrap();
    assert_eq!(
        sandwich.state.ordered_children,
        vec![
            SandwichLayerSlot::UnderlayLayer,
            SandwichLayerSlot::PhoenixGpuiRoot,
            SandwichLayerSlot::OverlayLayer,
        ]
    );
    sandwich.simulate_rewrap();
    assert_eq!(sandwich.state.rewrap_count, 2);

    let sdr_desc = create_premultiplied_swapchain_desc(1280, 720);
    assert_eq!(sdr_desc.Format, DXGI_FORMAT_B8G8R8A8_UNORM);
    assert_eq!(sdr_desc.AlphaMode, DXGI_ALPHA_MODE_PREMULTIPLIED);
}

#[test]
fn underlay_png_decoding_animation_clock_picker_and_wndproc() {
    // Other tests turn motion off for the whole process.
    let _guard = GLOBAL_DETOUR_TEST_LOCK.lock();
    sunrise_gpui::theme_tokens::set_reduced_motion_override_for_tests(Some(false));
    let mut img = image::RgbaImage::new(4, 2);
    for p in img.pixels_mut() {
        *p = image::Rgba([120, 80, 200, 128]);
    }
    let mut png_bytes = Vec::new();
    img.write_to(&mut Cursor::new(&mut png_bytes), image::ImageFormat::Png)
        .expect("encode png");

    let spec = WallpaperSpec {
        url_or_path: "mem.png".to_owned(),
        opacity: 0.5,
        blur_px: 8.0,
        animated: false,
    };
    let wp = UnderlayWallpaper::load_from_bytes(&png_bytes, &spec).expect("decode png");
    assert!(wp.is_active());
    assert_eq!(wp.current().unwrap().width, 4);
    assert_eq!(wp.current().unwrap().rgba_premultiplied[3], 128);
    assert_eq!(wp.current().unwrap().rgba_premultiplied[0], 60);

    let mut clock = AnimationClock::new();
    clock.start_transition(
        77,
        &TransitionSpec {
            property: "opacity".to_owned(),
            duration_ms: 200.0,
            delay_ms: 0.0,
            timing_function: "linear".to_owned(),
        },
        AnimatedPropertyValue::Scalar(0.0),
        AnimatedPropertyValue::Scalar(1.0),
        1000,
        rect_from_xywh(10.0, 10.0, 100.0, 40.0),
    );
    let mut kf = BTreeMap::new();
    kf.insert(
        "pulse".to_owned(),
        KeyframeDef {
            name: "pulse".to_owned(),
            stops: vec![
                KeyframeStop {
                    offset: 0.0,
                    visual: VisualStylePatch {
                        opacity: Some(0.4),
                        ..Default::default()
                    },
                    taffy: TaffyPatch::default(),
                },
                KeyframeStop {
                    offset: 1.0,
                    visual: VisualStylePatch {
                        opacity: Some(1.0),
                        ..Default::default()
                    },
                    taffy: TaffyPatch::default(),
                },
            ],
        },
    );
    clock.set_keyframes(kf);
    clock.sync_keyframe_from_effect(
        88,
        &EffectPatch {
            backdrop_blur_px: None,
            transitions: Vec::new(),
            animation_name: Some("pulse".to_owned()),
            animation_duration_ms: Some(1000.0),
            animation_iterations: Some(f32::MAX),
        },
        1000,
        rect_from_xywh(0.0, 0.0, 50.0, 50.0),
    );
    let mid = clock.tick(1100);
    assert!(mid.has_active);
    let op = mid.overrides[&77].visual.opacity.unwrap();
    assert!((op - 0.5).abs() < 0.05);
    assert!((CubicBezier::EASE.sample(0.5) - 0.8).abs() < 0.15);

    let mut picker_tree = ScopeTree::new();
    picker_tree.begin_frame();
    picker_tree.on_scope_push("message-header-5555");
    picker_tree.on_taffy_node_sync(
        90,
        &[],
        TaffyGeometrySnapshot {
            bounds: rect_from_xywh(50.0, 60.0, 200.0, 30.0),
            margin: Edges::all(4.0),
            border: Edges::all(1.0),
            padding: Edges::all(3.0),
            display_byte: 2,
            flex_direction: Some("row".to_owned()),
            width: Some(200.0),
            height: Some(30.0),
        },
    );
    picker_tree.on_scope_drop();
    let bm = compute_box_model(picker_tree.node(90).unwrap());
    assert_eq!(bm.margin_rect, ClipRectF::new(46.0, 56.0, 254.0, 94.0));
    assert_eq!(bm.content_rect, ClipRectF::new(54.0, 64.0, 246.0, 86.0));
    assert_eq!(
        build_sunrise_selector(picker_tree.node(90).unwrap(), &picker_tree),
        "[id^=\"message-header-\"]"
    );

    let mut picker = ElementPicker::new();
    picker.set_active(true);
    let hovered = picker.update_hover(&picker_tree, 80.0, 70.0).unwrap();
    assert_eq!(hovered.snowflake, Some(5555));
    let copied = picker.pick_current(false).unwrap();
    assert_eq!(copied.as_deref(), Some("[id^=\"message-header-\"]"));

    let mut router = InputRouter::new();
    router.set_hit_rects(vec![OverlayHitRect {
        slot_id: SLOT_MESSAGE_TIME.to_owned(),
        target_id: 999,
        rect: rect_from_xywh(100.0, 100.0, 60.0, 20.0),
        z_order: 10,
        occluded: false,
        handler_id: Some(1),
    }]);
    assert_eq!(
        router.route_pointer_move(10.0, 10.0),
        WindowInputDecision::PassToPhoenix
    );
    assert_eq!(
        router.route_pointer_move(110.0, 110.0),
        WindowInputDecision::ConsumeByOverlay {
            synthesize_phoenix_leave: true
        }
    );
    assert_eq!(
        router.route_pointer_move(115.0, 110.0),
        WindowInputDecision::ConsumeByOverlay {
            synthesize_phoenix_leave: false
        }
    );
    assert_eq!(
        router.route_pointer_move(10.0, 10.0),
        WindowInputDecision::PassToPhoenix
    );
    let hk = router.route_key_down(b'I' as u32, true, true, false);
    assert!(matches!(hk, WindowInputDecision::ConsumeByOverlay { .. }));
    assert_eq!(router.drain_hotkeys(), vec![HotkeyAction::TogglePicker]);

    let tpl_false = TemplateDef {
        plugin_id: "p".to_owned(),
        slot_id: SLOT_MESSAGE_TIME.to_owned(),
        when_expr: Some(TemplateExpr::Const(ExprValue::Bool(false))),
        badge_text: Some(TemplateExpr::Const(ExprValue::Str("never".to_owned()))),
        fg_expr: None,
        bg_expr: None,
        classes: Vec::new(),
        style: StyleProps::default(),
        on_click: None,
        ..Default::default()
    };
    assert!(evaluate_template_to_node(&tpl_false, &MapTemplateContext::default(), 1).is_none());
}

#[test]
fn animated_gif_underlay_directwrite_com_registration_and_three_layer_invalidation() {
    let mut gif_bytes = Vec::new();
    {
        let mut encoder = image::codecs::gif::GifEncoder::new(&mut gif_bytes);
        let f1 = image::Frame::from_parts(
            image::RgbaImage::from_pixel(2, 2, image::Rgba([255, 0, 0, 255])),
            0,
            0,
            image::Delay::from_numer_denom_ms(50, 1),
        );
        let f2 = image::Frame::from_parts(
            image::RgbaImage::from_pixel(2, 2, image::Rgba([0, 255, 0, 255])),
            0,
            0,
            image::Delay::from_numer_denom_ms(50, 1),
        );
        encoder.encode_frames([f1, f2]).expect("encode gif");
    }

    let spec = WallpaperSpec {
        url_or_path: "anim.gif".to_owned(),
        opacity: 0.75,
        blur_px: 4.0,
        animated: true,
    };
    let mut wp = UnderlayWallpaper::load_from_bytes(&gif_bytes, &spec).expect("decode gif");
    assert!(wp.is_animated());
    assert_eq!(wp.frames.len(), 2);
    assert_eq!(wp.current_frame, 0);
    assert!(wp.tick(60));
    assert_eq!(wp.current_frame, 1);
    assert!(wp.tick(60));
    assert_eq!(wp.current_frame, 0);

    let mut locators = LocatorTable::default();
    locators.set_caps(SunriseCaps::tier0() | SunriseCaps::tier1() | SunriseCaps::tier2());
    let sub = GpuiSubsystem::new(locators, None);
    let before = sub.seams.invalidation.counts();
    sub.seams.invalidation.invalidate_all_three_layers(
        &[10, 20],
        &[rect_from_xywh(0.0, 0.0, 100.0, 40.0)],
        None,
        None,
    );
    let after = sub.seams.invalidation.counts();
    assert_eq!(after.mana_pool_flushes, before.mana_pool_flushes + 1);
    assert_eq!(after.taffy_dirty_marks, before.taffy_dirty_marks + 2);
    assert_eq!(after.cached_view_flushes, before.cached_view_flushes + 1);
    assert_eq!(after.damage_diff_emissions, before.damage_diff_emissions + 1);
}

#[test]
fn phoenix_element_id_sso_static_and_arc() {
    let _detour_guard = GLOBAL_DETOUR_TEST_LOCK.lock();
    use sunrise_gpui::scope_tree::{
        PHOENIX_ELEMENT_ID_SIZE, PHOENIX_ELEMENT_ID_TAG_NAME, PHOENIX_SHARED_STRING_ARC_FLAG,
        PHOENIX_SHARED_STRING_STATIC_FLAG, read_phoenix_element_id,
    };

    let mut sso_buf = [0u8; PHOENIX_ELEMENT_ID_SIZE];
    let sso_str = b"message-actions";
    sso_buf[0] = PHOENIX_ELEMENT_ID_TAG_NAME;
    sso_buf[8] = sso_str.len() as u8;
    sso_buf[9..9 + sso_str.len()].copy_from_slice(sso_str);
    assert_eq!(
        unsafe { read_phoenix_element_id(sso_buf.as_ptr()) }.as_deref(),
        Some("message-actions")
    );

    let mut static_buf = [0u8; PHOENIX_ELEMENT_ID_SIZE];
    let static_str = "channel-sidebar-resize-handle-long";
    static_buf[0] = PHOENIX_ELEMENT_ID_TAG_NAME;
    static_buf[8] = PHOENIX_SHARED_STRING_STATIC_FLAG;
    static_buf[16..24].copy_from_slice(&(static_str.as_ptr() as usize).to_le_bytes());
    static_buf[24..32].copy_from_slice(&static_str.len().to_le_bytes());
    assert_eq!(
        unsafe { read_phoenix_element_id(static_buf.as_ptr()) }.as_deref(),
        Some(static_str)
    );

    let arc_str = b"message-row-123456789012345678";
    let mut arc_backing = vec![0u8; 16 + arc_str.len()];
    arc_backing[16..].copy_from_slice(arc_str);
    let mut arc_buf = [0u8; PHOENIX_ELEMENT_ID_SIZE];
    arc_buf[0] = PHOENIX_ELEMENT_ID_TAG_NAME;
    arc_buf[8] = PHOENIX_SHARED_STRING_ARC_FLAG;
    arc_buf[16..24].copy_from_slice(&(arc_backing.as_ptr() as usize).to_le_bytes());
    arc_buf[24..32].copy_from_slice(&arc_str.len().to_le_bytes());
    assert_eq!(
        unsafe { read_phoenix_element_id(arc_buf.as_ptr()) }.as_deref(),
        Some("message-row-123456789012345678")
    );

    let mut invalid_ptr_buf = [0u8; PHOENIX_ELEMENT_ID_SIZE];
    invalid_ptr_buf[0] = PHOENIX_ELEMENT_ID_TAG_NAME;
    invalid_ptr_buf[8] = PHOENIX_SHARED_STRING_STATIC_FLAG;
    invalid_ptr_buf[16..24].copy_from_slice(&0x100usize.to_le_bytes());
    invalid_ptr_buf[24..32].copy_from_slice(&12usize.to_le_bytes());
    assert_eq!(unsafe { read_phoenix_element_id(invalid_ptr_buf.as_ptr()) }, None);

    let mut invalid_tag_buf = [0u8; PHOENIX_ELEMENT_ID_SIZE];
    invalid_tag_buf[0] = PHOENIX_ELEMENT_ID_TAG_NAME;
    invalid_tag_buf[8] = 99;
    assert_eq!(unsafe { read_phoenix_element_id(invalid_tag_buf.as_ptr()) }, None);

}

#[test]
fn dcomp_multi_device_isolation_and_per_vtable_commit_dispatch() {
    let _detour_guard = GLOBAL_DETOUR_TEST_LOCK.lock();
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use sunrise_gpui::dcomp::{
        DCompSandwich, attach_hooks_to_dcomp_unknown, register_commit_callback,
        sunrise_dcomp_create_device, sunrise_dcomp_create_device3,
    };
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::DirectComposition::{
        DCompositionCreateDevice, DCompositionCreateDevice3, IDCompositionDesktopDevice,
        IDCompositionDevice, IDCompositionDevice2, IDCompositionDevice3,
    };
    use windows::core::{IUnknown, Interface};

    let mut sandwich = DCompSandwich::new();
    let dev1: IDCompositionDevice = unsafe { DCompositionCreateDevice(None) }.expect("dcomp dev1");
    let dev2: IDCompositionDesktopDevice =
        unsafe { DCompositionCreateDevice3(None) }.expect("dcomp dev2");
    let dev1_unk: IUnknown = dev1.cast().expect("dev1 unk");
    let dev2_unk: IUnknown = dev2.cast().expect("dev2 unk");

    sandwich.attach_device_from_unknown(&dev1_unk).expect("attach dev1");
    sandwich.attach_device_from_unknown(&dev2_unk).expect("attach dev2");

    let target1_key = 0x1000_0001usize;
    let target2_key = 0x2000_0002usize;
    sandwich.register_target_for_device(
        target1_key,
        dev1_unk.as_raw() as usize,
        Some(dev1_unk.clone()),
        HWND(0x1111 as *mut c_void),
    );
    sandwich.register_target_for_device(
        target2_key,
        dev2_unk.as_raw() as usize,
        Some(dev2_unk.clone()),
        HWND(0x2222 as *mut c_void),
    );
    assert_eq!(sandwich.target_count(), 2);
    assert_eq!(
        sandwich.target_owner_device_key(target1_key),
        Some(dev1_unk.as_raw() as usize)
    );
    assert_eq!(
        sandwich.target_owner_device_key(target2_key),
        Some(dev2_unk.as_raw() as usize)
    );
    assert!(!sandwich.is_target_fallback(target2_key));
    sandwich.mark_target_fallback(target2_key);
    assert!(sandwich.is_target_fallback(target2_key));

    let dev2_as_dev: IDCompositionDevice = dev2.cast().expect("dev2 QI IDCompositionDevice");
    let dev2_as_dev2: IDCompositionDevice2 = dev2.cast().expect("dev2 QI IDCompositionDevice2");
    let dev2_as_dev3: IDCompositionDevice3 = dev2.cast().expect("dev2 QI IDCompositionDevice3");

    let commit_hits = Arc::new(AtomicUsize::new(0));
    let commit_hits_clone = commit_hits.clone();
    register_commit_callback(move || {
        commit_hits_clone.fetch_add(1, Ordering::AcqRel);
    });

    assert_ne!(sunrise_dcomp_create_device as *const c_void as usize, 0);
    assert_ne!(sunrise_dcomp_create_device3 as *const c_void as usize, 0);

    unsafe {
        attach_hooks_to_dcomp_unknown(&dev1_unk);
        attach_hooks_to_dcomp_unknown(&dev2_unk);
        dev1.Commit().expect("dev1 v1 commit");
        dev2.Commit().expect("dev2 desktop commit");
        dev2_as_dev.Commit().expect("dev2 dev commit");
        dev2_as_dev2.Commit().expect("dev2 dev2 commit");
        dev2_as_dev3.Commit().expect("dev2 dev3 commit");
    }
    assert_eq!(commit_hits.load(Ordering::Acquire), 5);
}

#[test]
fn live_overlay_host_real_d3d11_composition_render_and_close_clear() {
    let _detour_guard = GLOBAL_DETOUR_TEST_LOCK.lock();
    use sunrise_gpui::live_overlay::{LiveOverlayHost, is_live_overlay_active_fast};

    let mut locators = LocatorTable::default();
    locators.set_caps(SunriseCaps::tier0() | SunriseCaps::tier1());
    let sub = GpuiSubsystem::new(locators, None);

    let mut host = LiveOverlayHost::new();
    assert!(!host.is_initialized());

    sub.open_drawer_live();
    assert!(sub.drawer.lock().open);
    assert!(sub.input_router.lock().drawer_open());
    assert!(is_live_overlay_active_fast());

    let prims = host
        .test_render_headless_egui(&sub, 1280, 720)
        .expect("real D3D11 headless overlay render");
    assert!(host.is_initialized());
    assert!(prims > 0);
    assert_eq!(host.rendered_frames(), 1);
    assert_eq!(host.dimensions(), (1280, 720));

    sub.drawer.lock().set_open(false);
    let active_after_close = sub.sync_post_command_state(false);
    assert!(!active_after_close);
    assert!(!sub.input_router.lock().drawer_open());
}

#[test]
fn plugin_shortcuts_run_before_discord_gets_the_keys() {
    let _detour_guard = GLOBAL_DETOUR_TEST_LOCK.lock();
    use parking_lot::Mutex;
    use sunrise_gpui::interaction::register_owned_ui_event_sink;
    use sunrise_gpui::keybinds::{Keybind, set_keybinds};
    use sunrise_gpui::wndproc::{
        global_input_router, intercept_queued_message_with_mods, register_global_input_router,
    };
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        MSG, WM_CHAR, WM_KEYDOWN, WM_KEYUP, WM_NULL, WM_SYSKEYDOWN,
    };

    let router = global_input_router().unwrap_or_else(|| {
        let r = Arc::new(Mutex::new(InputRouter::new()));
        register_global_input_router(r.clone());
        r
    });
    router.lock().reset();

    let keybind = |plugin_id: &str, shortcut: &str| Keybind {
        plugin_id: plugin_id.to_owned(),
        handler_id: 7,
        shortcut: shortcut.parse().unwrap(),
    };
    set_keybinds(vec![
        keybind("shortcut-first", "ctrl-shift-q"),
        keybind("shortcut-second", "ctrl-shift-q"),
        keybind("shortcut-second", "alt-q"),
    ]);
    let ran = Arc::new(Mutex::new(Vec::new()));
    let sink = ran.clone();
    register_owned_ui_event_sink(move |event| {
        if event.plugin_id.starts_with("shortcut-") {
            sink.lock().push((event.plugin_id, event.handler_id));
        }
    });

    // What Discord gets, and who ran.
    let press = |message: u32, key: u8, is_repeat: bool, (ctrl, shift, alt): (bool, bool, bool)| {
        let mut msg = MSG {
            message,
            wParam: WPARAM(key.into()),
            lParam: LPARAM(isize::from(is_repeat) << 30),
            ..Default::default()
        };
        intercept_queued_message_with_mods(&mut msg, ctrl, shift, alt);
        let ran = std::mem::take(&mut *ran.lock());
        ((msg.message, msg.wParam.0), ran)
    };
    let first = ("shortcut-first".to_owned(), 7);
    let second = ("shortcut-second".to_owned(), 7);
    let q = usize::from(b'Q');
    let ctrl_shift = (true, true, false);
    let alt = (false, false, true);

    assert_eq!(press(WM_KEYDOWN, b'Q', false, ctrl_shift), ((WM_NULL, q), vec![first]));
    assert_eq!(press(WM_KEYDOWN, b'Q', true, ctrl_shift), ((WM_NULL, q), vec![]));
    // Windows has to see that Alt was not pressed alone.
    assert_eq!(press(WM_SYSKEYDOWN, b'Q', false, alt), ((WM_SYSKEYDOWN, 0xE8), vec![second]));

    for (message, key, mods) in [
        (WM_KEYDOWN, b'Q', (false, false, false)),
        (WM_KEYDOWN, b'Q', (true, false, false)),
        (WM_KEYDOWN, b'Q', (true, true, true)),
        (WM_KEYDOWN, b'W', ctrl_shift),
        (WM_KEYUP, b'Q', ctrl_shift),
        (WM_CHAR, b'Q', ctrl_shift),
    ] {
        assert_eq!(press(message, key, false, mods), ((message, key.into()), vec![]));
    }

    set_keybinds(Vec::new());
    assert_eq!(press(WM_KEYDOWN, b'Q', false, ctrl_shift), ((WM_KEYDOWN, q), vec![]));
}

#[test]
fn wndproc_queued_message_interception_swallows_hotkeys_and_typing_as_wm_null() {
    let _detour_guard = GLOBAL_DETOUR_TEST_LOCK.lock();
    use parking_lot::Mutex;
    use sunrise_gpui::wndproc::{
        global_input_router, intercept_queued_message_with_mods, peek_message_w_hook_target,
        register_global_input_router,
    };
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;
    use windows::Win32::UI::WindowsAndMessaging::{MSG, WM_CHAR, WM_KEYDOWN, WM_NULL};

    let router = global_input_router().unwrap_or_else(|| {
        let r = Arc::new(Mutex::new(InputRouter::new()));
        register_global_input_router(r.clone());
        r
    });
    router.lock().reset();
    assert_ne!(peek_message_w_hook_target() as usize, 0);

    let mut idle_key = MSG {
        message: WM_KEYDOWN,
        wParam: WPARAM(b'A' as usize),
        lParam: LPARAM(0),
        ..Default::default()
    };
    assert!(!intercept_queued_message_with_mods(&mut idle_key, false, false, false));
    assert_eq!(idle_key.message, WM_KEYDOWN);

    let mut open_hotkey = MSG {
        message: WM_KEYDOWN,
        wParam: WPARAM(b'S' as usize),
        lParam: LPARAM(0),
        ..Default::default()
    };
    assert!(intercept_queued_message_with_mods(&mut open_hotkey, true, true, false));
    assert_eq!(open_hotkey.message, WM_NULL);
    assert!(router.lock().drawer_open());

    let mut repeat_hotkey = MSG {
        message: WM_KEYDOWN,
        wParam: WPARAM(b'S' as usize),
        lParam: LPARAM(1isize << 30),
        ..Default::default()
    };
    assert!(intercept_queued_message_with_mods(&mut repeat_hotkey, true, true, false));
    assert_eq!(repeat_hotkey.message, WM_NULL);
    assert!(router.lock().drawer_open());

    assert!(!router.lock().hit_test_overlay(100.0, 100.0));
    router.lock().drawer_rect = Some(ClipRectF::new(860.0, 0.0, 1280.0, 720.0));
    assert!(!router.lock().hit_test_overlay(100.0, 100.0));
    assert!(router.lock().hit_test_overlay(900.0, 100.0));

    let mut unfocused_char = MSG {
        message: WM_CHAR,
        wParam: WPARAM('x' as usize),
        lParam: LPARAM(0),
        ..Default::default()
    };
    assert!(!intercept_queued_message_with_mods(&mut unfocused_char, false, false, false));
    assert_eq!(unfocused_char.message, WM_CHAR);

    router.lock().set_egui_wants_keyboard(true);
    let mut typed_char = MSG {
        message: WM_CHAR,
        wParam: WPARAM('#' as usize),
        lParam: LPARAM(0),
        ..Default::default()
    };
    assert!(intercept_queued_message_with_mods(&mut typed_char, false, false, false));
    assert_eq!(typed_char.message, WM_NULL);
    let evs = router.lock().drain_egui_events();
    assert!(evs.iter().any(|e| matches!(e, egui::Event::Text(s) if s == "#")));

    let mut copy_key = MSG {
        message: WM_KEYDOWN,
        wParam: WPARAM(b'C' as usize),
        lParam: LPARAM(0),
        ..Default::default()
    };
    assert!(intercept_queued_message_with_mods(&mut copy_key, true, false, false));
    assert_eq!(copy_key.message, WM_NULL);
    let copy_evs = router.lock().drain_egui_events();
    assert!(copy_evs.iter().any(|e| matches!(e, egui::Event::Copy)));

    let outside_click = router.lock().route_pointer_button(
        100.0,
        100.0,
        egui::PointerButton::Primary,
        true,
        egui::Modifiers::default(),
    );
    assert_eq!(outside_click, WindowInputDecision::PassToPhoenix);
    assert!(!router.lock().egui_wants_keyboard());

    let mut picker_hotkey = MSG {
        message: WM_KEYDOWN,
        wParam: WPARAM(b'I' as usize),
        lParam: LPARAM(0),
        ..Default::default()
    };
    assert!(intercept_queued_message_with_mods(&mut picker_hotkey, true, true, false));
    assert_eq!(picker_hotkey.message, WM_NULL);
    assert!(router.lock().picker_active());
    assert!(!router.lock().drawer_open());

    let mut picker = ElementPicker::new();
    picker.set_active(true);
    assert_eq!(picker.pick_current(false).unwrap(), None);
    assert!(!picker.active);

    let mut esc = MSG {
        message: WM_KEYDOWN,
        wParam: WPARAM(VK_ESCAPE.0 as usize),
        lParam: LPARAM(0),
        ..Default::default()
    };
    assert!(intercept_queued_message_with_mods(&mut esc, false, false, false));
    assert_eq!(esc.message, WM_NULL);
    assert!(!router.lock().drawer_open());
    assert!(!router.lock().picker_active());
}

#[test]
fn settings_sidebar_native_splice_inserts_sunrise_directly_under_phoenix_and_fires_click() {
    let _detour_guard = GLOBAL_DETOUR_TEST_LOCK.lock();
    use std::alloc::{Layout, alloc_zeroed, dealloc};
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use sunrise_gpui::settings_nav::{
        OFF_ENTRY_BADGE_OPT, OFF_ENTRY_BUTTON_ID, OFF_ENTRY_BUTTON_LABEL, OFF_ENTRY_CLICK_DATA,
        OFF_ENTRY_CLICK_VTABLE, OFF_ENTRY_DANGER, OFF_ENTRY_EXPANDABLE_ID,
        OFF_ENTRY_EXPANDABLE_INNER, OFF_ENTRY_ICON, OFF_ENTRY_SELECTED, OFF_ENTRY_TAG,
        OFF_ENTRY_TRAILING, RawVec168, SHARED_STRING_OPT_NONE, SIDEBAR_ENTRY_SIZE,
        SIDEBAR_ENTRY_TAG_BUTTON, SIDEBAR_ENTRY_TAG_EXPANDABLE, SUNRISE_SETTINGS_DEFAULT_ICON,
        SUNRISE_SETTINGS_ENTRY_ID, SUNRISE_SETTINGS_ENTRY_LABEL, TRAILING_NONE,
        install_settings_sidebar_orig_ptrs, read_phoenix_shared_string_24,
        register_settings_click_callback, settings_sidebar_click_count,
        settings_sidebar_splice_count, splice_sunrise_under_phoenix,
        sunrise_settings_sidebar_build_detour, write_inline_shared_string_24,
    };

    unsafe extern "C" fn mock_grow(vec: *mut RawVec168) {
        unsafe {
            let v = &mut *vec;
            let next_cap = v.cap.saturating_mul(2).max(4);
            let old_layout = Layout::from_size_align(v.cap * SIDEBAR_ENTRY_SIZE, 8).unwrap();
            let new_layout = Layout::from_size_align(next_cap * SIDEBAR_ENTRY_SIZE, 8).unwrap();
            let next_ptr = alloc_zeroed(new_layout);
            std::ptr::copy_nonoverlapping(v.ptr, next_ptr, v.len * SIDEBAR_ENTRY_SIZE);
            dealloc(v.ptr, old_layout);
            v.ptr = next_ptr;
            v.cap = next_cap;
        }
    }

    unsafe extern "C" fn mock_build(
        out: *mut u8,
        _provider_opt: *const u8,
        _fixed_vec: *mut RawVec168,
        scroll_vec: *mut RawVec168,
        _window: *mut c_void,
        _app: *mut c_void,
    ) -> *mut u8 {
        unsafe {
            *(out as *mut usize) = (*scroll_vec).len;
        }
        out
    }

    let layout = Layout::from_size_align(3 * SIDEBAR_ENTRY_SIZE, 8).unwrap();
    let ptr = unsafe { alloc_zeroed(layout) };
    unsafe {
        let e0 = ptr.add(0 * SIDEBAR_ENTRY_SIZE);
        *(e0.add(OFF_ENTRY_TAG) as *mut u32) = SIDEBAR_ENTRY_TAG_BUTTON;
        assert!(write_inline_shared_string_24(e0.add(OFF_ENTRY_BUTTON_ID), "us-Language"));
        assert!(write_inline_shared_string_24(e0.add(OFF_ENTRY_BUTTON_LABEL), "Language"));

        let e1 = ptr.add(1 * SIDEBAR_ENTRY_SIZE);
        *(e1.add(OFF_ENTRY_TAG) as *mut u32) = SIDEBAR_ENTRY_TAG_BUTTON;
        assert!(write_inline_shared_string_24(e1.add(OFF_ENTRY_BUTTON_ID), "us-Phoenix"));
        assert!(write_inline_shared_string_24(e1.add(OFF_ENTRY_BUTTON_LABEL), "Phoenix"));

        let e2 = ptr.add(2 * SIDEBAR_ENTRY_SIZE);
        *(e2.add(OFF_ENTRY_TAG) as *mut u32) = SIDEBAR_ENTRY_TAG_BUTTON;
        assert!(write_inline_shared_string_24(e2.add(OFF_ENTRY_BUTTON_ID), "us-logout"));
        assert!(write_inline_shared_string_24(e2.add(OFF_ENTRY_BUTTON_LABEL), "Log Out"));
    }

    let mut scroll_vec = RawVec168 {
        cap: 3,
        ptr,
        len: 3,
    };
    let mut fixed_vec = RawVec168 {
        cap: 0,
        ptr: std::ptr::null_mut(),
        len: 0,
    };

    install_settings_sidebar_orig_ptrs(mock_build as *mut c_void, mock_grow as *mut c_void);
    let splice_before = settings_sidebar_splice_count();
    let mut out_buf = [0u8; 24];
    unsafe {
        let ret = sunrise_settings_sidebar_build_detour(
            out_buf.as_mut_ptr(),
            std::ptr::null(),
            &mut fixed_vec,
            &mut scroll_vec,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        );
        assert_eq!(ret, out_buf.as_mut_ptr());
    }

    assert_eq!(scroll_vec.len, 4);
    assert_eq!(scroll_vec.cap, 6);
    assert_eq!(usize::from_le_bytes(out_buf[0..8].try_into().unwrap()), 4);
    assert_eq!(settings_sidebar_splice_count(), splice_before + 1);

    unsafe {
        let e1 = scroll_vec.ptr.add(1 * SIDEBAR_ENTRY_SIZE);
        let e2 = scroll_vec.ptr.add(2 * SIDEBAR_ENTRY_SIZE);
        let e3 = scroll_vec.ptr.add(3 * SIDEBAR_ENTRY_SIZE);

        assert_eq!(read_phoenix_shared_string_24(e1.add(OFF_ENTRY_BUTTON_LABEL)), Some("Phoenix"));
        assert_eq!(*(e2.add(OFF_ENTRY_TAG) as *const u32), SIDEBAR_ENTRY_TAG_BUTTON);
        assert_eq!(
            read_phoenix_shared_string_24(e2.add(OFF_ENTRY_BUTTON_ID)),
            Some(SUNRISE_SETTINGS_ENTRY_ID)
        );
        assert_eq!(
            read_phoenix_shared_string_24(e2.add(OFF_ENTRY_BUTTON_LABEL)),
            Some(SUNRISE_SETTINGS_ENTRY_LABEL)
        );
        assert_eq!(*e2.add(OFF_ENTRY_BADGE_OPT), SHARED_STRING_OPT_NONE);
        assert_eq!(*(e2.add(OFF_ENTRY_CLICK_DATA) as *const usize), 8usize);
        let expected_icon = if sunrise_gpui::assets::is_composite_asset_hook_installed() {
            sunrise_gpui::settings_nav::SUNRISE_SETTINGS_CUSTOM_ICON_ID
        } else {
            SUNRISE_SETTINGS_DEFAULT_ICON
        };
        assert_eq!(*(e2.add(OFF_ENTRY_ICON) as *const u16), expected_icon);
        assert_eq!(*e2.add(OFF_ENTRY_SELECTED), 0u8);
        assert_eq!(*e2.add(OFF_ENTRY_DANGER), 0u8);
        assert_eq!(*e2.add(OFF_ENTRY_TRAILING), TRAILING_NONE);
        assert_eq!(read_phoenix_shared_string_24(e3.add(OFF_ENTRY_BUTTON_ID)), Some("us-logout"));

        let vtable_ptr = *(e2.add(OFF_ENTRY_CLICK_VTABLE) as *const *const usize);
        let vtable = std::slice::from_raw_parts(vtable_ptr, 6);
        assert_ne!(vtable[0], 0);
        assert_eq!(vtable[1], 0);
        assert_eq!(vtable[2], 8);
        assert_eq!(vtable[3], vtable[4]);
        assert_eq!(vtable[4], vtable[5]);

        let clicks = Arc::new(AtomicUsize::new(0));
        let clicks_clone = clicks.clone();
        register_settings_click_callback(move || {
            clicks_clone.fetch_add(1, Ordering::AcqRel);
        });
        let count_before = settings_sidebar_click_count();
        let drop_fn: unsafe extern "C" fn(*mut c_void) = std::mem::transmute(vtable[0]);
        let call_fn: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) =
            std::mem::transmute(vtable[5]);
        drop_fn(8usize as *mut c_void);
        call_fn(8usize as *mut c_void, std::ptr::null_mut(), std::ptr::null_mut());
        assert_eq!(clicks.load(Ordering::Acquire), 1);
        assert_eq!(settings_sidebar_click_count(), count_before + 1);

        assert!(!splice_sunrise_under_phoenix(&mut scroll_vec, Some(mock_grow)));
        assert_eq!(scroll_vec.len, 4);

        let final_layout = Layout::from_size_align(scroll_vec.cap * SIDEBAR_ENTRY_SIZE, 8).unwrap();
        dealloc(scroll_vec.ptr, final_layout);
    }

    let mut inner_phoenix = [0u8; SIDEBAR_ENTRY_SIZE];
    unsafe {
        *(inner_phoenix.as_mut_ptr().add(OFF_ENTRY_TAG) as *mut u32) = SIDEBAR_ENTRY_TAG_BUTTON;
        assert!(write_inline_shared_string_24(
            inner_phoenix.as_mut_ptr().add(OFF_ENTRY_BUTTON_LABEL),
            "Phoenix"
        ));
    }
    let mut expandable_storage = vec![0u8; 2 * SIDEBAR_ENTRY_SIZE];
    unsafe {
        let e0 = expandable_storage.as_mut_ptr();
        *(e0.add(OFF_ENTRY_TAG) as *mut u32) = SIDEBAR_ENTRY_TAG_EXPANDABLE;
        assert!(write_inline_shared_string_24(e0.add(OFF_ENTRY_EXPANDABLE_ID), "us-Phoenix"));
        *(e0.add(OFF_ENTRY_EXPANDABLE_INNER) as *mut *mut u8) = inner_phoenix.as_mut_ptr();
    }
    let mut exp_vec = RawVec168 {
        cap: 2,
        ptr: expandable_storage.as_mut_ptr(),
        len: 1,
    };
    assert!(unsafe { splice_sunrise_under_phoenix(&mut exp_vec, None) });
    assert_eq!(exp_vec.len, 2);
    assert_eq!(
        unsafe {
            read_phoenix_shared_string_24(
                exp_vec.ptr.add(SIDEBAR_ENTRY_SIZE + OFF_ENTRY_BUTTON_LABEL),
            )
        },
        Some("Sunrise")
    );

    let mut unrelated = vec![0u8; 2 * SIDEBAR_ENTRY_SIZE];
    unsafe {
        let e0 = unrelated.as_mut_ptr();
        *(e0.add(OFF_ENTRY_TAG) as *mut u32) = SIDEBAR_ENTRY_TAG_BUTTON;
        assert!(write_inline_shared_string_24(e0.add(OFF_ENTRY_BUTTON_LABEL), "Voice & Video"));
    }
    let mut search_vec = RawVec168 {
        cap: 2,
        ptr: unrelated.as_mut_ptr(),
        len: 1,
    };
    assert!(!unsafe { splice_sunrise_under_phoenix(&mut search_vec, None) });
    assert_eq!(search_vec.len, 1);

    unsafe {
        let e0 = unrelated.as_mut_ptr();
        assert!(write_inline_shared_string_24(e0.add(OFF_ENTRY_BUTTON_ID), "us-logout"));
    }
    search_vec.ptr = unrelated.as_mut_ptr();
    assert!(unsafe { splice_sunrise_under_phoenix(&mut search_vec, None) });
    let label = |index: usize| unsafe {
        read_phoenix_shared_string_24(
            unrelated.as_ptr().add(index * SIDEBAR_ENTRY_SIZE + OFF_ENTRY_BUTTON_LABEL),
        )
    };
    assert_eq!([label(0), label(1)], [Some("Sunrise"), Some("Voice & Video")]);

    let mut bad_align_vec = RawVec168 {
        cap: 4,
        ptr: 0x20003usize as *mut u8,
        len: 1,
    };
    assert!(!unsafe { splice_sunrise_under_phoenix(&mut bad_align_vec, None) });
}

#[test]
fn composite_asset_source_serves_sunrise_plugin_and_rotated_svgs() {
    let _detour_guard = GLOBAL_DETOUR_TEST_LOCK.lock();
    use std::ffi::c_void;
    use sunrise_gpui::assets::{
        COW_OPTION_BORROWED_TAG, COW_OPTION_NONE_TAG, SUNRISE_ICON_ASSET_PATH,
        SUNRISE_ICON_SVG_BYTES, asset_intercept_hits, install_composite_asset_load_orig_ptr,
        normalize_plugin_svg_asset_path, register_custom_asset, register_plugin_svg_asset,
        resolve_rotated_svg_asset, set_sunrise_icon_alias_path,
        sunrise_composite_asset_load_detour, unregister_plugin_assets,
        wrap_svg_with_center_rotation,
    };

    assert!(SUNRISE_ICON_SVG_BYTES.len() > 200);
    assert!(SUNRISE_ICON_SVG_BYTES.starts_with(b"<svg "));
    assert!(SUNRISE_ICON_SVG_BYTES.trim_ascii_end().ends_with(b"</svg>"));

    unsafe extern "C" fn mock_orig_load(
        out: *mut [u64; 3],
        _self_ptr: *const u8,
        _path_ptr: *const u8,
        path_len: usize,
    ) -> *mut [u64; 3] {
        unsafe {
            (*out)[0] = COW_OPTION_NONE_TAG;
            (*out)[1] = 0xCAFE;
            (*out)[2] = path_len as u64;
        }
        out
    }

    install_composite_asset_load_orig_ptr(mock_orig_load as *mut c_void);

    let hits_before = asset_intercept_hits();
    let mut out = [0u64; 3];
    let ret = unsafe {
        sunrise_composite_asset_load_detour(
            &mut out,
            std::ptr::null(),
            SUNRISE_ICON_ASSET_PATH.as_ptr(),
            SUNRISE_ICON_ASSET_PATH.len(),
        )
    };
    assert_eq!(ret, &mut out as *mut [u64; 3]);
    assert_eq!(out[0], COW_OPTION_BORROWED_TAG);
    assert_eq!(out[1], SUNRISE_ICON_SVG_BYTES.as_ptr() as u64);
    assert_eq!(out[2], SUNRISE_ICON_SVG_BYTES.len() as u64);
    assert_eq!(asset_intercept_hits(), hits_before + 1);

    let custom_bytes = b"<svg viewBox=\"0 0 24 24\"></svg>".to_vec();
    let pinned = register_custom_asset("sunrise/silent-typing/eye.svg", custom_bytes.clone());
    let custom_path = "sunrise/silent-typing/eye.svg";
    let mut out_custom = [0u64; 3];
    unsafe {
        sunrise_composite_asset_load_detour(
            &mut out_custom,
            std::ptr::null(),
            custom_path.as_ptr(),
            custom_path.len(),
        );
    }
    assert_eq!(out_custom[0], COW_OPTION_BORROWED_TAG);
    assert_eq!(out_custom[1], pinned.as_ptr() as u64);
    assert_eq!(out_custom[2], custom_bytes.len() as u64);

    set_sunrise_icon_alias_path(Some("icons/TestSunriseAlias.svg".to_owned()));
    let alias_path = "icons/TestSunriseAlias.svg";
    let mut out_alias = [0u64; 3];
    unsafe {
        sunrise_composite_asset_load_detour(
            &mut out_alias,
            std::ptr::null(),
            alias_path.as_ptr(),
            alias_path.len(),
        );
    }
    assert_eq!(out_alias[0], COW_OPTION_BORROWED_TAG);
    assert_eq!(out_alias[1], SUNRISE_ICON_SVG_BYTES.as_ptr() as u64);
    set_sunrise_icon_alias_path(None);

    let svg_src = b"<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 24 24\"><path d=\"M4 4h16v16H4z\"/></svg>";
    let (plugin_path, _) = register_plugin_svg_asset("asset-test-plugin", "glyph.svg", svg_src.to_vec())
        .expect("register plugin svg");
    assert_eq!(
        plugin_path,
        normalize_plugin_svg_asset_path("asset-test-plugin", "glyph.svg").expect("normalize svg path")
    );
    assert_eq!(plugin_path, "sunrise/icons/asset-test-plugin/glyph.svg");

    let rot_bytes = wrap_svg_with_center_rotation(svg_src, -12).expect("wrapped svg");
    let rot_str = std::str::from_utf8(&rot_bytes).expect("utf8");
    assert!(rot_str.contains("translate(12.00 12.00) rotate(-12)"));
    assert!(rot_str.contains("translate(-12.00 -12.00)"));

    let rot_path = resolve_rotated_svg_asset(&plugin_path, -12);
    assert_eq!(rot_path, format!("{plugin_path}#rot=-12"));
    assert_eq!(resolve_rotated_svg_asset(&plugin_path, 0), plugin_path);

    let mut out_rot = [0u64; 3];
    unsafe {
        sunrise_composite_asset_load_detour(
            &mut out_rot,
            std::ptr::null(),
            rot_path.as_ptr(),
            rot_path.len(),
        );
    }
    assert_eq!(out_rot[0], COW_OPTION_BORROWED_TAG);
    assert_eq!(out_rot[2], rot_bytes.len() as u64);

    assert!(unregister_plugin_assets("asset-test-plugin") >= 2);
    let mut out_after_unreg = [0u64; 3];
    unsafe {
        sunrise_composite_asset_load_detour(
            &mut out_after_unreg,
            std::ptr::null(),
            plugin_path.as_ptr(),
            plugin_path.len(),
        );
    }
    assert_eq!(out_after_unreg[0], COW_OPTION_NONE_TAG);

    let passthrough = "icons/Fire.svg";
    let mut out_pass = [0u64; 3];
    unsafe {
        sunrise_composite_asset_load_detour(
            &mut out_pass,
            std::ptr::null(),
            passthrough.as_ptr(),
            passthrough.len(),
        );
    }
    assert_eq!(out_pass[0], COW_OPTION_NONE_TAG);
    assert_eq!(out_pass[1], 0xCAFE);
    assert_eq!(out_pass[2], passthrough.len() as u64);
}

#[test]
fn universal_gui_mutation_engine_prepend_append_insert_replace_hide_and_patch_style() {
    let _guard = GLOBAL_DETOUR_TEST_LOCK.lock();
    use sunrise_gpui::dom_mutations::{
        ElementSelector, GuiMutationEngine, GuiMutationOp, GuiMutationRule,
        are_dom_mutations_active, clear_children_of_phoenix_div, read_div_children,
    };
    use sunrise_gpui::splicer::PHOENIX_DIV_SIZE;

    assert!(ElementSelector::parse("#apps-button").matches("apps-button"));
    assert!(ElementSelector::parse(r#"[id^="message-time-"]"#).matches("message-time-999"));
    assert!(ElementSelector::parse(r#"[id$="-footer"]"#).matches("modal-footer"));
    assert!(ElementSelector::parse(r#"[id*="composer"]"#).matches("chat-composer-bar"));
    assert!(ElementSelector::parse("regex:^msg-\\d+$").matches("msg-42"));
    assert!(!ElementSelector::parse("regex:^msg-\\d+$").matches("msg-abc"));

    let host = Arc::new(SimulatedPhoenixHostOps::new(
        PHOENIX_DIV_CHILDREN_DEFAULT_OFFSET,
    ));
    let patcher = StyleRefinementPatcher::canonical();
    let mat = VNodeMaterializer::new(host.clone(), patcher.clone());
    let tokens = ManaThemeTokens::default();
    let engine = GuiMutationEngine::new();

    let badge_node = vec![UiNode {
        id: 1,
        widget_type: WidgetType::Badge("Silent".to_owned()),
        style: StyleProps::default(),
        classes: Vec::new(),
        on_click: Some(1),
        on_change: None,
        children: Vec::new(),
        ..Default::default()
    }];

    engine
        .register_rule(GuiMutationRule {
            rule_id: "r-append".to_owned(),
            plugin_id: "silent-typing".to_owned(),
            selector: ElementSelector::parse("#chat-actions"),
            op: GuiMutationOp::Append {
                root: 1,
                nodes: badge_node.clone(),
            },
            priority: 10,
            enabled: true,
        })
        .unwrap();
    engine
        .register_rule(GuiMutationRule {
            rule_id: "r-prepend".to_owned(),
            plugin_id: "silent-typing".to_owned(),
            selector: ElementSelector::parse("#chat-actions"),
            op: GuiMutationOp::Prepend {
                root: 1,
                nodes: badge_node.clone(),
            },
            priority: 5,
            enabled: true,
        })
        .unwrap();
    engine
        .register_rule(GuiMutationRule {
            rule_id: "r-style".to_owned(),
            plugin_id: "custom-theme".to_owned(),
            selector: ElementSelector::parse(r#"[id^="message-row-"]"#),
            op: GuiMutationOp::PatchStyle {
                style: StyleProps {
                    padding: Some(Edges::all(8.0)),
                    ..Default::default()
                },
            },
            priority: 1,
            enabled: true,
        })
        .unwrap();
    engine
        .register_rule(GuiMutationRule {
            rule_id: "r-hide".to_owned(),
            plugin_id: "declutter".to_owned(),
            selector: ElementSelector::parse("#gift-button"),
            op: GuiMutationOp::Hide,
            priority: 1,
            enabled: true,
        })
        .unwrap();
    assert!(are_dom_mutations_active());

    let mut actions_div = [0u8; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut actions_div);
    let initial_child = mat
        .materialize_tree(&badge_node, 1, &tokens)
        .expect("initial child");
    sunrise_gpui::splicer::push_child_into_phoenix_div(
        host.as_ref(),
        &mut actions_div,
        initial_child,
    )
    .expect("push initial child");

    let applied = engine.apply_rules_to_div(
        &mut actions_div,
        "chat-actions",
        &mat,
        &patcher,
        &tokens,
    );
    assert_eq!(applied, 2);
    let children = read_div_children(host.as_ref(), &actions_div);
    assert_eq!(children.len(), 3);
    assert_eq!(children[1].element_ptr, initial_child.element_ptr);
    clear_children_of_phoenix_div(host.as_ref(), &mut actions_div);
    let actions_elem = host.gpui_div_into_any(&mut actions_div);
    mat.release_element(actions_elem);

    let mut gift_div = [0u8; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut gift_div);
    let hidden_count =
        engine.apply_rules_to_div(&mut gift_div, "gift-button", &mat, &patcher, &tokens);
    assert_eq!(hidden_count, 1);
    let inter_ptr = unsafe { *(gift_div.as_ptr().add(8) as *const *const u8) };
    let style_ptr =
        unsafe { *(inter_ptr.add(host.interactivity_style_ptr_offset()) as *const *const u8) };
    assert_eq!(unsafe { *style_ptr.add(631) }, 3);
    let gift_elem = host.gpui_div_into_any(&mut gift_div);
    mat.release_element(gift_elem);

    assert_eq!(host.read_live_bytes(), 0);
    assert_eq!(engine.unregister_plugin_rules("silent-typing"), 2);
    assert_eq!(engine.unregister_plugin_rules("custom-theme"), 1);
    assert_eq!(engine.unregister_plugin_rules("declutter"), 1);
    assert!(!are_dom_mutations_active());
}

#[test]
fn native_settings_page_reuses_discord_builders_highlights_tab_and_dispatches_actions() {
    let _detour_guard = GLOBAL_DETOUR_TEST_LOCK.lock();
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicU8, Ordering};
    use sunrise_gpui::native_settings::{
        DEFAULT_SETTINGS_FRAME_MAX_WIDTH, NAV_ENTRY_ELEMENT_ID_OFFSET, NativePluginRow,
        NativeSettingsAction, NativeSettingsPageSnapshot, NativeThemeRow,
        activate_sunrise_settings_page, deactivate_sunrise_settings_page,
        install_native_settings_detour_orig_ptrs, install_us_nav_item_on_click_orig_ptr,
        is_native_settings_page_ready, is_sunrise_settings_page_active,
        make_phoenix_shared_string_24, native_settings_page_renders,
        register_native_settings_action_callback, sunrise_us_item_click_detour,
        sunrise_us_nav_item_on_click_detour, sunrise_us_pane_dispatch_detour,
        sunrise_us_render_nav_item_detour, update_native_settings_snapshot,
    };
    use sunrise_gpui::prepaint::{
        clear_committed_hitboxes, dispatch_native_hitbox_click, install_div_prepaint_orig_ptr,
        on_prepaint_frame_committed,
    };
    use sunrise_gpui::settings_nav::{
        SHARED_STRING_STATIC_TAG, SUNRISE_SETTINGS_ENTRY_ID, read_phoenix_shared_string_24,
        write_inline_shared_string_24,
    };

    let short_ss = make_phoenix_shared_string_24("Sunrise");
    assert_eq!(short_ss.0[0], 7);
    assert_eq!(unsafe { read_phoenix_shared_string_24(short_ss.0.as_ptr()) }, Some("Sunrise"));

    let long_text = "This is a long description string exceeding twenty-three bytes for static SharedString";
    let long_ss = make_phoenix_shared_string_24(long_text);
    assert_eq!(long_ss.0[0], SHARED_STRING_STATIC_TAG);
    assert_eq!(unsafe { read_phoenix_shared_string_24(long_ss.0.as_ptr()) }, Some(long_text));

    static LAST_SELECTED: AtomicU8 = AtomicU8::new(99);

    unsafe extern "C" fn mock_nav_item(
        _entry: *const u8,
        is_selected: u8,
        _flag: u8,
        _theme: *const c_void,
    ) -> *mut c_void {
        LAST_SELECTED.store(is_selected, Ordering::Release);
        0x11110usize as *mut c_void
    }

    unsafe extern "C" fn mock_orig_pane(
        _action: *const u8,
        _win: *mut c_void,
        _flag: u8,
        _app: *mut c_void,
    ) -> *mut c_void {
        0x22220usize as *mut c_void
    }

    unsafe extern "C" fn mock_orig_item_click(
        _action: *const u8,
        _win: *mut c_void,
        _app: *mut c_void,
    ) -> *mut c_void {
        0x33330usize as *mut c_void
    }

    open_settings_page_for_tests();
    deactivate_sunrise_settings_page();
    install_native_settings_detour_orig_ptrs(
        mock_nav_item as *mut c_void,
        mock_orig_item_click as *mut c_void,
        mock_orig_pane as *mut c_void,
    );

    update_native_settings_snapshot(NativeSettingsPageSnapshot {
        updates_plugins: true,
        build_version: "2.0.101989".to_owned(),
        telemetry_shield_enabled: true,
        blocked_telemetry_count: 14,
        quarantined_count: 0,
        plugins: vec![NativePluginRow {
            id: "silent-typing".to_owned(),
            name: "SilentTyping".to_owned(),
            version: "1.0.0".to_owned(),
            description: "Suppress outbound typing indicator".to_owned(),
            category: "Privacy".to_owned(),
            enabled: true,
            asks_for: Vec::new(),
            settings: Vec::new(),
        }],
        marketplace: Vec::new(),
        themes: vec![NativeThemeRow {
            id: "frosted-midnight".to_owned(),
            name: "Frosted Midnight".to_owned(),
            description: "Dark glass".to_owned(),
            enabled: false,
            notes: Vec::new(),
        }],
        can_theme_colors: true,
        marketplace_status: String::new(),
    });

    let fake_theme = [0u8; 64];
    let mut sunrise_nav = [0u8; 168];
    let mut phoenix_nav = [0u8; 168];
    unsafe {
        write_inline_shared_string_24(
            sunrise_nav.as_mut_ptr().add(NAV_ENTRY_ELEMENT_ID_OFFSET),
            SUNRISE_SETTINGS_ENTRY_ID,
        );
        write_inline_shared_string_24(
            phoenix_nav.as_mut_ptr().add(NAV_ENTRY_ELEMENT_ID_OFFSET),
            "us-Phoenix",
        );
        sunrise_us_render_nav_item_detour(
            phoenix_nav.as_ptr(),
            1,
            0,
            fake_theme.as_ptr() as *const c_void,
        );
    }
    assert!(is_native_settings_page_ready());

    let native_tab_a: [u64; 4] = [2, 100, 0xAA, 0];
    let native_tab_b: [u64; 4] = [2, 200, 0xBB, 0];
    unsafe {
        let orig_res = sunrise_us_pane_dispatch_detour(
            native_tab_a.as_ptr() as *const u8,
            std::ptr::null_mut(),
            1,
            std::ptr::null_mut(),
        );
        assert_eq!(orig_res as usize, 0x22220);
    }

    assert!(activate_sunrise_settings_page());
    assert!(is_sunrise_settings_page_active());

    unsafe {
        sunrise_us_render_nav_item_detour(
            sunrise_nav.as_ptr(),
            0,
            0,
            fake_theme.as_ptr() as *const c_void,
        );
        assert_eq!(LAST_SELECTED.load(Ordering::Acquire), 1);
        sunrise_us_render_nav_item_detour(
            phoenix_nav.as_ptr(),
            1,
            0,
            fake_theme.as_ptr() as *const c_void,
        );
        assert_eq!(LAST_SELECTED.load(Ordering::Acquire), 0);
    }

    let renders_before = native_settings_page_renders();
    unsafe {
        let pane_res = sunrise_us_pane_dispatch_detour(
            native_tab_a.as_ptr() as *const u8,
            std::ptr::null_mut(),
            1,
            std::ptr::null_mut(),
        );
        assert_eq!(pane_res as usize, TEST_SETTINGS_V_FLEX_PTR);
        assert_eq!(
            f32::from_bits(TEST_SETTINGS_LAST_FRAME_WIDTH_BITS.load(Ordering::Acquire) as u32),
            DEFAULT_SETTINGS_FRAME_MAX_WIDTH
        );

        let item_res = sunrise_us_item_click_detour(
            native_tab_a.as_ptr() as *const u8,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        );
        assert_eq!(item_res as usize, TEST_SETTINGS_V_FLEX_PTR);
    }
    assert_eq!(native_settings_page_renders(), renders_before + 2);
    let sim_page_host = sunrise_gpui::splicer::SimulatedPhoenixHostOps::default();
    let mut page_div = [0u8; sunrise_gpui::splicer::PHOENIX_DIV_SIZE];
    sim_page_host.gpui_div_new(&mut page_div);
    assert!(unsafe {
        sunrise_gpui::native_settings::populate_sunrise_native_page_div_with_host(
            &sim_page_host,
            &mut page_div,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    });
    let rendered_texts = sim_page_host.recorded_texts();
    assert!(rendered_texts.iter().any(|t| t == "SilentTyping"));
    let drop_page = sunrise_gpui::splicer::PhoenixHostOps::gpui_div_into_any(&sim_page_host, &mut page_div);
    sunrise_gpui::splicer::PhoenixHostOps::release_any_element(&sim_page_host, drop_page);

    let fired: Arc<parking_lot::Mutex<Vec<NativeSettingsAction>>> =
        Arc::new(parking_lot::Mutex::new(Vec::new()));
    let fired_clone = fired.clone();
    register_native_settings_action_callback(move |act| {
        fired_clone.lock().push(act);
    });

    install_div_prepaint_orig_ptr(mock_div_prepaint_noop as *mut c_void);
    clear_committed_hitboxes();

    MockPrepaintDiv::new("sunrise-plugin-toggle-silent-typing", [300.0, 200.0, 620.0, 56.0])
        .prepaint(std::ptr::null_mut());
    on_prepaint_frame_committed();
    assert!(dispatch_native_hitbox_click(450.0, 225.0));
    assert!(!dispatch_native_hitbox_click(10.0, 10.0));

    let received = fired.lock().clone();
    assert_eq!(received.len(), 1);
    assert_eq!(
        received[0],
        NativeSettingsAction::TogglePlugin {
            plugin_id: "silent-typing".to_owned(),
            next_enabled: false,
        }
    );

    unsafe extern "C" fn mock_tab_click(_d: *mut c_void, _w: *mut c_void, _a: *mut c_void) {}
    install_us_nav_item_on_click_orig_ptr(mock_tab_click as *mut c_void);
    unsafe {
        sunrise_us_nav_item_on_click_detour(
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        );
        let switched = sunrise_us_pane_dispatch_detour(
            native_tab_b.as_ptr() as *const u8,
            std::ptr::null_mut(),
            1,
            std::ptr::null_mut(),
        );
        assert_eq!(switched as usize, 0x22220);
    }
    assert!(!is_sunrise_settings_page_active());
    assert!(!dispatch_native_hitbox_click(450.0, 225.0));
    clear_committed_hitboxes();
    deactivate_sunrise_settings_page();
}

#[test]
fn us_content_hdr_theme_unwrap_div_request_layout_and_chatbar_rc_vtable() {
    let _detour_guard = GLOBAL_DETOUR_TEST_LOCK.lock();
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
    use sunrise_gpui::chatbar::{
        ChatbarButtonRegistry, ChatbarButtonSpec, ICON_EYE, ICON_EYE_SLASH,
        SUNRISE_ICON_BUTTON_VTABLE_4, chatbar_click_count,
        chatbar_rc_fat_ptr, chatbar_splice_count, clear_composer_gift_orig_ptr,
        global_chatbar_registry, install_composer_apps_orig_ptr, register_chatbar_click_callback,
        register_global_chatbar_registry, sunrise_composer_apps_detour,
    };
    use sunrise_gpui::dom_mutations::{
        DRAWABLE_DIV_INNER_OFFSET, ElementSelector, GuiMutationEngine, GuiMutationOp,
        GuiMutationRule, INTERACTIVITY_ELEMENT_ID_OFFSET, install_div_request_layout_orig_ptr,
        register_global_mutation_engine, sunrise_div_request_layout_detour,
    };
    use sunrise_gpui::native_settings::{
        US_CONTENT_HDR_COPY_SIZE, US_CONTENT_HDR_CRUMBS_NONE, US_CONTENT_HDR_CRUMBS_OFFSET,
        US_CONTENT_HDR_TITLE_OFFSET, deactivate_sunrise_settings_page,
        install_us_content_hdr_orig_ptr, sunrise_us_content_hdr_detour, unwrap_mana_cx_theme,
    };
    use sunrise_gpui::scope_tree::PHOENIX_ELEMENT_ID_TAG_NAME;
    use sunrise_gpui::seams::{SeamCoordinator, register_global_seam_coordinator};
    use sunrise_gpui::settings_nav::{
        read_phoenix_shared_string_24, write_inline_shared_string_24,
    };
    use sunrise_gpui::splicer::{
        PHOENIX_DIV_SIZE, PhoenixAnyElement, register_global_materializer,
    };

    let fake_inner = [0u8; 256];
    let mut wrapped0 = [0usize; 4];
    wrapped0[2] = 0;
    wrapped0[3] = fake_inner.as_ptr() as usize;
    assert_eq!(
        unsafe { unwrap_mana_cx_theme(wrapped0.as_ptr() as *const u8) } as usize,
        fake_inner.as_ptr() as usize
    );
    wrapped0[2] = 2;
    assert_eq!(
        unsafe { unwrap_mana_cx_theme(wrapped0.as_ptr() as *const u8) } as usize,
        fake_inner.as_ptr() as usize + 0x10
    );
    wrapped0[2] = 5;
    assert_eq!(
        unsafe { unwrap_mana_cx_theme(wrapped0.as_ptr() as *const u8) } as usize,
        fake_inner.as_ptr() as usize + 0x70
    );

    static HDR_CRUMBS_SEEN: AtomicU8 = AtomicU8::new(99);
    static HDR_TITLE_OK: AtomicUsize = AtomicUsize::new(0);
    unsafe extern "C" fn mock_hdr(
        hdr: *const u8,
        _a2: *mut c_void,
        _a3: *mut c_void,
        _a4: *mut c_void,
    ) -> *mut c_void {
        unsafe {
            HDR_CRUMBS_SEEN.store(*hdr.add(US_CONTENT_HDR_CRUMBS_OFFSET), Ordering::Release);
            if read_phoenix_shared_string_24(hdr.add(US_CONTENT_HDR_TITLE_OFFSET)) == Some("Sunrise") {
                HDR_TITLE_OK.fetch_add(1, Ordering::AcqRel);
            }
        }
        0x99990usize as *mut c_void
    }

    open_settings_page_for_tests();

    install_us_content_hdr_orig_ptr(mock_hdr as *mut c_void);
    let mut hdr_buf = [0u8; US_CONTENT_HDR_COPY_SIZE];
    hdr_buf[US_CONTENT_HDR_CRUMBS_OFFSET] = 1;
    unsafe {
        write_inline_shared_string_24(hdr_buf.as_mut_ptr().add(US_CONTENT_HDR_TITLE_OFFSET), "Phoenix");
    }
    let title_hits_before = HDR_TITLE_OK.load(Ordering::Acquire);
    unsafe {
        let _ = sunrise_us_content_hdr_detour(
            hdr_buf.as_ptr(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        );
    }
    assert_eq!(HDR_CRUMBS_SEEN.load(Ordering::Acquire), US_CONTENT_HDR_CRUMBS_NONE);
    assert_eq!(HDR_TITLE_OK.load(Ordering::Acquire), title_hits_before + 1);
    deactivate_sunrise_settings_page();

    let host = Arc::new(SimulatedPhoenixHostOps::new(
        PHOENIX_DIV_CHILDREN_DEFAULT_OFFSET,
    ));
    let mat = Arc::new(VNodeMaterializer::new(
        host.clone(),
        StyleRefinementPatcher::canonical(),
    ));
    let seams = Arc::new(SeamCoordinator::from_locators(&LocatorTable::default()));
    let engine = sunrise_gpui::dom_mutations::global_mutation_engine().unwrap_or_else(|| {
        let e = Arc::new(GuiMutationEngine::new());
        register_global_mutation_engine(e.clone());
        e
    });
    let chatbar_reg = global_chatbar_registry().unwrap_or_else(|| {
        let r = Arc::new(ChatbarButtonRegistry::new());
        register_global_chatbar_registry(r.clone());
        r
    });
    register_global_materializer(mat.clone());
    register_global_seam_coordinator(seams);
    clear_composer_gift_orig_ptr();

    engine
        .register_rule(GuiMutationRule {
            rule_id: "hide-target".to_owned(),
            plugin_id: "test-plugin".to_owned(),
            selector: ElementSelector::parse("#apps-button"),
            op: GuiMutationOp::Hide,
            priority: 1,
            enabled: true,
        })
        .unwrap();

    static DIV_LAYOUT_CALLS: AtomicUsize = AtomicUsize::new(0);
    unsafe extern "C" fn mock_div_req_layout(
        _drawable: *mut u8,
        _win: *mut c_void,
        _app: *mut c_void,
    ) {
        DIV_LAYOUT_CALLS.fetch_add(1, Ordering::AcqRel);
    }
    install_div_request_layout_orig_ptr(mock_div_req_layout as *mut c_void);

    let mut drawable_div = [0u8; 0x110];
    let mut inner_div = [0u8; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut inner_div);
    let inter_ptr = unsafe { *(inner_div.as_ptr().add(8) as *const *mut u8) };
    unsafe {
        let eid = inter_ptr.add(INTERACTIVITY_ELEMENT_ID_OFFSET);
        *eid = PHOENIX_ELEMENT_ID_TAG_NAME;
        let id_bytes = b"apps-button";
        *eid.add(8) = id_bytes.len() as u8;
        std::ptr::copy_nonoverlapping(id_bytes.as_ptr(), eid.add(9), id_bytes.len());
    }
    drawable_div[DRAWABLE_DIV_INNER_OFFSET..DRAWABLE_DIV_INNER_OFFSET + PHOENIX_DIV_SIZE]
        .copy_from_slice(&inner_div);

    let calls_before = DIV_LAYOUT_CALLS.load(Ordering::Acquire);
    unsafe {
        sunrise_div_request_layout_detour(
            drawable_div.as_mut_ptr(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        );
    }
    assert_eq!(DIV_LAYOUT_CALLS.load(Ordering::Acquire), calls_before + 1);
    let style_ptr =
        unsafe { *(inter_ptr.add(host.interactivity_style_ptr_offset()) as *const *const u8) };
    assert_eq!(unsafe { *style_ptr.add(631) }, 3);
    let cleanup_any = host.gpui_div_into_any(&mut inner_div);
    mat.release_element(cleanup_any);
    engine.unregister_plugin_rules("test-plugin");

    let mut demo_btn = ChatbarButtonSpec::custom_svg(
        "demo-chat-toggle",
        "demo-plugin",
        "Demo Chat Action",
        "sunrise/demo-plugin/idle.svg",
        Some("sunrise/demo-plugin/active.svg".to_owned()),
        true,
        Some(42),
    );
    demo_btn.icon_id = ICON_EYE_SLASH;
    chatbar_reg.upsert_button(demo_btn);
    assert_eq!(chatbar_reg.list_buttons()[0].icon_id, ICON_EYE_SLASH);
    assert!(chatbar_reg.update_button_state(
        "demo-plugin",
        "demo-chat-toggle",
        false,
        ICON_EYE,
        Some("Idle"),
        None,
    ));
    assert_eq!(chatbar_reg.list_buttons()[0].icon_id, ICON_EYE);

    let clicked_ids: Arc<parking_lot::Mutex<Vec<(String, Option<u32>)>>> =
        Arc::new(parking_lot::Mutex::new(Vec::new()));
    let clicked_clone = clicked_ids.clone();
    register_chatbar_click_callback(move |_plugin_id, id, handler| {
        clicked_clone.lock().push((id.to_owned(), handler));
    });
    let (rc_data, rc_vt) = chatbar_rc_fat_ptr(0).expect("rc slot 0");
    assert_eq!(
        rc_vt,
        &SUNRISE_ICON_BUTTON_VTABLE_4 as *const _ as u64
    );
    let strong_before = unsafe { *(rc_data as *const usize) };
    assert!(strong_before > 1_000_000);
    let clicks_before = chatbar_click_count();
    unsafe {
        (SUNRISE_ICON_BUTTON_VTABLE_4.call)(
            rc_data as *mut c_void,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        );
    }
    assert_eq!(chatbar_click_count(), clicks_before + 1);
    assert_eq!(
        clicked_ids.lock().as_slice(),
        &[("demo-chat-toggle".to_owned(), Some(42))]
    );

    unsafe extern "C" fn mock_composer_apps(
        out: *mut PhoenixAnyElement,
        _comp: *const c_void,
        _flags: *const u8,
        _win: *const c_void,
        _app: *mut c_void,
    ) -> *mut PhoenixAnyElement {
        unsafe {
            *out = PhoenixAnyElement {
                arena_token: 1,
                element_ptr: 0xDEAD_BEE0,
                vtable_ptr: 0x157f_7b980,
                reserved: 0,
            };
        }
        out
    }
    install_composer_apps_orig_ptr(mock_composer_apps as *mut c_void);
    let splices_before = chatbar_splice_count();
    let mut composer_out = PhoenixAnyElement::empty();
    unsafe {
        sunrise_composer_apps_detour(
            &mut composer_out,
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null_mut(),
        );
    }
    assert_eq!(chatbar_splice_count(), splices_before + 1);
    assert!(composer_out.is_valid());
    assert_ne!(composer_out.element_ptr, 0xDEAD_BEE0);

    unsafe extern "C" fn mock_composer_apps_dm_none_with_garbage(
        out: *mut PhoenixAnyElement,
        _comp: *const c_void,
        _flags: *const u8,
        _win: *const c_void,
        _app: *mut c_void,
    ) -> *mut PhoenixAnyElement {
        unsafe {
            (*out).arena_token = 0;
            (*out).element_ptr = 0xBAD0_CAFE;
            (*out).vtable_ptr = 0x1234_5678;
        }
        out
    }
    install_composer_apps_orig_ptr(mock_composer_apps_dm_none_with_garbage as *mut c_void);
    let mut dm_out = PhoenixAnyElement::empty();
    unsafe {
        sunrise_composer_apps_detour(
            &mut dm_out,
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null_mut(),
        );
    }
    assert!(dm_out.is_valid());
    assert_eq!(chatbar_splice_count(), splices_before + 2);
    chatbar_reg.unregister_plugin_buttons("demo-plugin");

    sunrise_gpui::prepaint::clear_committed_hitboxes();
    sunrise_gpui::prepaint::set_picker_active_fast(true);
    sunrise_gpui::prepaint::record_native_hitbox_for_frame(
        "sunrise-chatbar-sunrise-silent-typing",
        ClipRectF::new(800.0, 650.0, 860.0, 680.0),
    );
    sunrise_gpui::prepaint::record_picker_element_for_frame(
        "message-row-987654321",
        ClipRectF::new(100.0, 200.0, 700.0, 248.0),
    );
    sunrise_gpui::prepaint::on_prepaint_frame_committed();
    sunrise_gpui::prepaint::record_picker_element_for_frame(
        "cursor-blink-only",
        ClipRectF::new(50.0, 650.0, 52.0, 670.0),
    );
    sunrise_gpui::prepaint::on_prepaint_frame_committed();
    assert_eq!(
        sunrise_gpui::prepaint::hit_test_native_clickable(820.0, 665.0).as_deref(),
        Some("sunrise-chatbar-sunrise-silent-typing")
    );
    let mut live_picker = ElementPicker::new();
    live_picker.set_active(true);
    let empty_tree = ScopeTree::new();
    let hovered_live = live_picker
        .update_hover_scaled(&empty_tree, 150.0, 220.0, 1.5)
        .expect("live prepaint picker hover at 1.5x HiDPI");
    assert!(hovered_live.logical_units);
    assert_eq!(hovered_live.snowflake, Some(987654321));
    assert_eq!(hovered_live.selector, r#"[id^="message-row-"]"#);
    sunrise_gpui::prepaint::set_picker_active_fast(false);
    sunrise_gpui::prepaint::clear_committed_hitboxes();
}

#[test]
fn settings_sidebar_selection_unstick_breadcrumb_and_close_reset() {
    let _detour_guard = GLOBAL_DETOUR_TEST_LOCK.lock();
    use parking_lot::Mutex;
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
    use sunrise_gpui::native_settings::{
        NAV_SECTION_ID_CUSTOM_TAG, NavSectionIdCustom, WRAP_CTX_SELECTED_ID_OFFSET, WRAP_CTX_SIZE,
        WRAP_CTX_THEME_OFFSET, activate_sunrise_settings_page, deactivate_sunrise_settings_page,
        install_us_nav_item_on_click_orig_ptr, install_us_sidebar_row_wrap_orig_ptr,
        is_sunrise_settings_page_active, native_nav_unstick_count,
        sunrise_us_nav_item_on_click_detour, sunrise_us_sidebar_row_wrap_detour,
    };
    use sunrise_gpui::prepaint::{
        clear_committed_hitboxes, handle_passive_native_click,
        record_settings_close_hitbox_for_frame,
    };
    use sunrise_gpui::settings_nav::{
        OFF_ENTRY_BUTTON_ID, OFF_ENTRY_BUTTON_LABEL, OFF_ENTRY_EXPANDABLE_ID,
        OFF_ENTRY_EXPANDABLE_INNER, OFF_ENTRY_SELECTED, OFF_ENTRY_TAG, RawVec168,
        SIDEBAR_ENTRY_SIZE, SIDEBAR_ENTRY_TAG_BUTTON, SIDEBAR_ENTRY_TAG_EXPANDABLE,
        SUNRISE_SETTINGS_ENTRY_ID, install_settings_sidebar_orig_ptrs,
        sunrise_settings_sidebar_build_detour, write_inline_shared_string_24,
    };
    use sunrise_gpui::wndproc::{
        intercept_queued_message_with_mods, register_global_input_router,
    };
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;
    use windows::Win32::UI::WindowsAndMessaging::{MSG, WM_KEYDOWN};

    open_settings_page_for_tests();
    deactivate_sunrise_settings_page();

    static WRAP_SELECTED_TAG: AtomicU8 = AtomicU8::new(0);
    static WRAP_SELECTED_LEN: AtomicUsize = AtomicUsize::new(0);
    static WRAP_SELECTED_MATCH: AtomicUsize = AtomicUsize::new(0);
    unsafe extern "C" fn mock_row_wrap_orig(out: *mut c_void, ctx: *const u8) -> *mut c_void {
        unsafe {
            let sel_ptr = *(ctx.add(WRAP_CTX_SELECTED_ID_OFFSET) as *const *const NavSectionIdCustom);
            if !sel_ptr.is_null() {
                let sel = *sel_ptr;
                WRAP_SELECTED_TAG.store(sel.tag, Ordering::Release);
                WRAP_SELECTED_LEN.store(sel.len, Ordering::Release);
                if sel.tag == NAV_SECTION_ID_CUSTOM_TAG && sel.ptr >= 0x10000 && sel.len <= 64 {
                    let s = std::slice::from_raw_parts(sel.ptr as *const u8, sel.len);
                    if s == SUNRISE_SETTINGS_ENTRY_ID.as_bytes() {
                        WRAP_SELECTED_MATCH.fetch_add(1, Ordering::AcqRel);
                    }
                }
            }
        }
        out
    }
    install_us_sidebar_row_wrap_orig_ptr(mock_row_wrap_orig as *mut c_void);

    #[repr(C, align(8))]
    struct AlignedWrapCtxTest([u8; WRAP_CTX_SIZE]);

    let fake_theme = [0u8; 64];
    let mut wrap_ctx = AlignedWrapCtxTest([0u8; WRAP_CTX_SIZE]);
    unsafe {
        *(wrap_ctx.0.as_mut_ptr().add(WRAP_CTX_THEME_OFFSET) as *mut usize) =
            fake_theme.as_ptr() as usize;
        let _ = sunrise_us_sidebar_row_wrap_detour(std::ptr::null_mut(), wrap_ctx.0.as_ptr());
    }

    assert!(activate_sunrise_settings_page());
    assert!(is_sunrise_settings_page_active());

    let match_before = WRAP_SELECTED_MATCH.load(Ordering::Acquire);
    unsafe {
        let _ = sunrise_us_sidebar_row_wrap_detour(std::ptr::null_mut(), wrap_ctx.0.as_ptr());
    }
    assert_eq!(WRAP_SELECTED_TAG.load(Ordering::Acquire), NAV_SECTION_ID_CUSTOM_TAG);
    assert_eq!(WRAP_SELECTED_LEN.load(Ordering::Acquire), SUNRISE_SETTINGS_ENTRY_ID.len());
    assert_eq!(WRAP_SELECTED_MATCH.load(Ordering::Acquire), match_before + 1);

    unsafe extern "C" fn mock_sidebar_build(
        out: *mut u8,
        _p: *const u8,
        _f: *mut RawVec168,
        _s: *mut RawVec168,
        _w: *mut c_void,
        _a: *mut c_void,
    ) -> *mut u8 {
        out
    }
    install_settings_sidebar_orig_ptrs(mock_sidebar_build as *mut c_void, std::ptr::null_mut());

    let mut fixed_buf = vec![0u8; SIDEBAR_ENTRY_SIZE];
    let mut inner_phoenix = [0u8; SIDEBAR_ENTRY_SIZE];
    let mut scroll_buf = vec![0u8; 4 * SIDEBAR_ENTRY_SIZE];
    unsafe {
        let f0 = fixed_buf.as_mut_ptr();
        *(f0.add(OFF_ENTRY_TAG) as *mut u32) = SIDEBAR_ENTRY_TAG_BUTTON;
        assert!(write_inline_shared_string_24(f0.add(OFF_ENTRY_BUTTON_ID), "us-account"));
        assert!(write_inline_shared_string_24(f0.add(OFF_ENTRY_BUTTON_LABEL), "My Account"));
        *f0.add(OFF_ENTRY_SELECTED) = 1u8;

        *(inner_phoenix.as_mut_ptr().add(OFF_ENTRY_TAG) as *mut u32) = SIDEBAR_ENTRY_TAG_BUTTON;
        assert!(write_inline_shared_string_24(
            inner_phoenix.as_mut_ptr().add(OFF_ENTRY_BUTTON_LABEL),
            "Phoenix"
        ));
        *inner_phoenix.as_mut_ptr().add(OFF_ENTRY_SELECTED) = 1u8;

        let s0 = scroll_buf.as_mut_ptr();
        *(s0.add(OFF_ENTRY_TAG) as *mut u32) = SIDEBAR_ENTRY_TAG_EXPANDABLE;
        assert!(write_inline_shared_string_24(s0.add(OFF_ENTRY_EXPANDABLE_ID), "us-Phoenix"));
        *(s0.add(OFF_ENTRY_EXPANDABLE_INNER) as *mut *mut u8) = inner_phoenix.as_mut_ptr();

        let s1 = scroll_buf.as_mut_ptr().add(SIDEBAR_ENTRY_SIZE);
        *(s1.add(OFF_ENTRY_TAG) as *mut u32) = SIDEBAR_ENTRY_TAG_BUTTON;
        assert!(write_inline_shared_string_24(s1.add(OFF_ENTRY_BUTTON_ID), "us-appearance"));
        assert!(write_inline_shared_string_24(s1.add(OFF_ENTRY_BUTTON_LABEL), "Appearance"));
        *s1.add(OFF_ENTRY_SELECTED) = 1u8;
    }
    let mut fixed_vec = RawVec168 {
        cap: 1,
        ptr: fixed_buf.as_mut_ptr(),
        len: 1,
    };
    let mut scroll_vec = RawVec168 {
        cap: 4,
        ptr: scroll_buf.as_mut_ptr(),
        len: 2,
    };
    let mut sidebar_out = [0u8; 24];
    unsafe {
        sunrise_settings_sidebar_build_detour(
            sidebar_out.as_mut_ptr(),
            std::ptr::null(),
            &mut fixed_vec,
            &mut scroll_vec,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        );
    }
    assert_eq!(scroll_vec.len, 3);
    unsafe {
        assert_eq!(*fixed_buf.as_ptr().add(OFF_ENTRY_SELECTED), 0u8);
        assert_eq!(*inner_phoenix.as_ptr().add(OFF_ENTRY_SELECTED), 0u8);
        assert_eq!(*scroll_buf.as_ptr().add(SIDEBAR_ENTRY_SIZE + OFF_ENTRY_SELECTED), 1u8);
        assert_eq!(*scroll_buf.as_ptr().add(2 * SIDEBAR_ENTRY_SIZE + OFF_ENTRY_SELECTED), 0u8);
    }

    static NAV_CLICK_CALLS: AtomicUsize = AtomicUsize::new(0);
    unsafe extern "C" fn mock_nav_on_click(_d: *mut c_void, _w: *mut c_void, _a: *mut c_void) {
        NAV_CLICK_CALLS.fetch_add(1, Ordering::AcqRel);
    }
    install_us_nav_item_on_click_orig_ptr(mock_nav_on_click as *mut c_void);
    let unsticks_before = native_nav_unstick_count();
    let clicks_before = NAV_CLICK_CALLS.load(Ordering::Acquire);
    unsafe {
        sunrise_us_nav_item_on_click_detour(
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        );
    }
    assert!(!is_sunrise_settings_page_active());
    assert_eq!(native_nav_unstick_count(), unsticks_before + 1);
    assert_eq!(NAV_CLICK_CALLS.load(Ordering::Acquire), clicks_before + 1);

    assert!(activate_sunrise_settings_page());
    clear_committed_hitboxes();
    record_settings_close_hitbox_for_frame(
        "user-settings-close",
        ClipRectF::new(1180.0, 24.0, 1216.0, 60.0),
    );
    assert!(handle_passive_native_click(1198.0, 42.0));
    assert!(!is_sunrise_settings_page_active());

    let router = sunrise_gpui::wndproc::global_input_router().unwrap_or_else(|| {
        let r = Arc::new(Mutex::new(InputRouter::new()));
        register_global_input_router(r.clone());
        r
    });
    router.lock().reset();
    assert!(activate_sunrise_settings_page());
    let mut esc_msg = MSG {
        message: WM_KEYDOWN,
        wParam: WPARAM(VK_ESCAPE.0 as usize),
        lParam: LPARAM(0),
        ..Default::default()
    };
    assert!(!intercept_queued_message_with_mods(&mut esc_msg, false, false, false));
    assert_eq!(esc_msg.message, WM_KEYDOWN);
    assert!(!is_sunrise_settings_page_active());

    clear_committed_hitboxes();
    deactivate_sunrise_settings_page();
}

#[test]
fn chatbar_detours_splice_multi_anchor_buttons_and_live_toggle() {
    let _detour_guard = GLOBAL_DETOUR_TEST_LOCK.lock();
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicBool, Ordering};
    use sunrise_abi::ChatbarAnchor;
    use sunrise_gpui::assets::{register_plugin_svg_asset, unregister_plugin_assets};
    use sunrise_gpui::chatbar::{
        COMPOSER_ICON_SIZE_PX, ChatbarButtonRegistry, ChatbarButtonSpec, ICON_EYE,
        ICON_EYE_SLASH, chatbar_splice_count, clear_composer_gift_orig_ptr,
        global_chatbar_registry, install_composer_apps_orig_ptr, install_composer_gift_orig_ptr,
        last_spliced_chatbar_icon_id, last_spliced_chatbar_icon_path,
        register_chatbar_click_callback, register_global_chatbar_registry,
        resolve_chatbar_icon_asset_path, sunrise_composer_apps_detour,
        sunrise_composer_gift_detour,
    };
    use sunrise_gpui::prepaint::{
        clear_committed_hitboxes, clear_settings_hitboxes, dispatch_native_hitbox_by_id,
        list_committed_hitboxes, record_native_hitbox_for_frame,
    };
    use sunrise_gpui::seams::{SeamCoordinator, register_global_seam_coordinator};
    use sunrise_gpui::splicer::{PhoenixAnyElement, register_global_materializer};

    let idle_svg = b"<svg viewBox=\"0 0 24 24\"><circle cx=\"12\" cy=\"12\" r=\"8\" fill=\"currentColor\"/></svg>";
    let active_svg = b"<svg viewBox=\"0 0 24 24\"><path d=\"M4 4L20 20\" stroke=\"currentColor\" stroke-width=\"2\"/></svg>";
    let right_svg = b"<svg viewBox=\"0 0 24 24\"><rect width=\"20\" height=\"20\"/></svg>";
    let (idle_path, _) =
        register_plugin_svg_asset("sample-chat-plugin", "idle.svg", idle_svg.to_vec())
            .expect("idle svg");
    let (active_path, _) =
        register_plugin_svg_asset("sample-chat-plugin", "active.svg", active_svg.to_vec())
            .expect("active svg");
    let (right_path, _) =
        register_plugin_svg_asset("sample-chat-plugin", "right.svg", right_svg.to_vec())
            .expect("right svg");

    let host = Arc::new(SimulatedPhoenixHostOps::new(
        PHOENIX_DIV_CHILDREN_DEFAULT_OFFSET,
    ));
    let mat = Arc::new(VNodeMaterializer::new(
        host.clone(),
        StyleRefinementPatcher::canonical(),
    ));
    let seams = Arc::new(SeamCoordinator::from_locators(&LocatorTable::default()));
    let chatbar_reg = global_chatbar_registry().unwrap_or_else(|| {
        let r = Arc::new(ChatbarButtonRegistry::new());
        register_global_chatbar_registry(r.clone());
        r
    });
    register_global_materializer(mat.clone());
    register_global_seam_coordinator(seams);

    let mut spec = ChatbarButtonSpec::custom_svg(
        "sample-chat-toggle",
        "sample-chat-plugin",
        "Toggle Sample Action",
        idle_path.clone(),
        Some(active_path.clone()),
        false,
        Some(77),
    );
    spec.icon_id = ICON_EYE;
    spec.active_icon_id = Some(ICON_EYE_SLASH);
    assert_eq!(resolve_chatbar_icon_asset_path(&spec), idle_path);
    chatbar_reg.upsert_button(spec);

    let toggled = Arc::new(AtomicBool::new(false));
    let toggled_cb = toggled.clone();
    let reg_cb = chatbar_reg.clone();
    register_chatbar_click_callback(move |plugin_id, id, _handler| {
        if id == "sample-chat-toggle" {
            let next = !toggled_cb.load(Ordering::Acquire);
            toggled_cb.store(next, Ordering::Release);
            reg_cb.update_button_state(
                plugin_id,
                id,
                next,
                if next { ICON_EYE_SLASH } else { ICON_EYE },
                None,
                None,
            );
        }
    });

    unsafe extern "C" fn mock_gift_valid(
        out: *mut PhoenixAnyElement,
        _state: *const c_void,
        _ctx: *const c_void,
        _win: *mut c_void,
        _app: *mut c_void,
    ) -> *mut PhoenixAnyElement {
        unsafe {
            *out = PhoenixAnyElement {
                arena_token: 1,
                element_ptr: 0xFACE_B000,
                vtable_ptr: 0x157f_7b980,
                reserved: 0,
            };
        }
        out
    }
    unsafe extern "C" fn mock_gift_none(
        out: *mut PhoenixAnyElement,
        _state: *const c_void,
        _ctx: *const c_void,
        _win: *mut c_void,
        _app: *mut c_void,
    ) -> *mut PhoenixAnyElement {
        unsafe {
            (*out).arena_token = 0;
            (*out).element_ptr = 0xBAD0_1111;
        }
        out
    }
    unsafe extern "C" fn mock_apps_valid(
        out: *mut PhoenixAnyElement,
        _c: *const c_void,
        _f: *const u8,
        _w: *const c_void,
        _a: *mut c_void,
    ) -> *mut PhoenixAnyElement {
        unsafe {
            *out = PhoenixAnyElement {
                arena_token: 1,
                element_ptr: 0xAABB_CC00,
                vtable_ptr: 0x157f_7b980,
                reserved: 0,
            };
        }
        out
    }

    install_composer_gift_orig_ptr(mock_gift_none as *mut c_void);
    let splices_none_before = chatbar_splice_count();
    let mut none_out = PhoenixAnyElement::empty();
    unsafe {
        sunrise_composer_gift_detour(
            &mut none_out,
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        );
    }
    assert!(none_out.is_valid(), "the buttons stay without the gift button");
    assert_eq!(chatbar_splice_count(), splices_none_before + 1);

    let mut fake_app_ctx = [0u8; 64];
    install_composer_gift_orig_ptr(mock_gift_valid as *mut c_void);
    let splices_before = chatbar_splice_count();
    let mut gift_out = PhoenixAnyElement::empty();
    unsafe {
        sunrise_composer_gift_detour(
            &mut gift_out,
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null_mut(),
            fake_app_ctx.as_mut_ptr() as *mut c_void,
        );
    }
    assert!(gift_out.is_valid());
    assert_ne!(gift_out.element_ptr, 0xFACE_B000);
    assert_eq!(chatbar_splice_count(), splices_before + 1);
    assert_eq!(last_spliced_chatbar_icon_id(), ICON_EYE);
    assert_eq!(
        last_spliced_chatbar_icon_path().as_deref(),
        Some(idle_path.as_str())
    );
    assert_eq!(COMPOSER_ICON_SIZE_PX, 20.0);

    install_composer_apps_orig_ptr(mock_apps_valid as *mut c_void);
    let splices_before_apps = chatbar_splice_count();
    let mut apps_pass_out = PhoenixAnyElement::empty();
    unsafe {
        sunrise_composer_apps_detour(
            &mut apps_pass_out,
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null_mut(),
        );
    }
    assert_eq!(chatbar_splice_count(), splices_before_apps);
    assert_eq!(apps_pass_out.element_ptr, 0xAABB_CC00);

    clear_committed_hitboxes();
    record_native_hitbox_for_frame(
        "sunrise-chatbar-sample-chat-plugin::sample-chat-toggle",
        ClipRectF::new(920.0, 960.0, 952.0, 992.0),
    );
    record_native_hitbox_for_frame(
        "sunrise-market-open-old-card",
        ClipRectF::new(400.0, 300.0, 700.0, 420.0),
    );
    clear_settings_hitboxes();
    let listed = list_committed_hitboxes();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].element_id, "sunrise-chatbar-sample-chat-plugin::sample-chat-toggle");
    assert!(dispatch_native_hitbox_by_id("sunrise-chatbar-sample-chat-plugin::sample-chat-toggle"));
    assert!(toggled.load(Ordering::Acquire));

    let mut gift_out_on = PhoenixAnyElement::empty();
    unsafe {
        sunrise_composer_gift_detour(
            &mut gift_out_on,
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null_mut(),
            fake_app_ctx.as_mut_ptr() as *mut c_void,
        );
    }
    assert!(gift_out_on.is_valid());
    assert_eq!(last_spliced_chatbar_icon_id(), ICON_EYE_SLASH);
    assert_eq!(
        last_spliced_chatbar_icon_path().as_deref(),
        Some(active_path.as_str())
    );

    let mut right_spec = ChatbarButtonSpec::custom_svg(
        "sample-chat-right",
        "sample-chat-plugin",
        "Right Anchor Action",
        right_path.clone(),
        None,
        false,
        Some(78),
    );
    right_spec.anchor = ChatbarAnchor::RightOfEmoji;
    chatbar_reg.upsert_button(right_spec);
    let splices_before_right = chatbar_splice_count();
    let mut apps_spliced_out = PhoenixAnyElement::empty();
    unsafe {
        sunrise_composer_apps_detour(
            &mut apps_spliced_out,
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            fake_app_ctx.as_mut_ptr() as *mut c_void,
        );
    }
    assert!(apps_spliced_out.is_valid());
    assert_ne!(apps_spliced_out.element_ptr, 0xAABB_CC00);
    assert_eq!(chatbar_splice_count(), splices_before_right + 1);
    assert_eq!(
        last_spliced_chatbar_icon_path().as_deref(),
        Some(right_path.as_str())
    );

    clear_composer_gift_orig_ptr();
    assert_eq!(chatbar_reg.unregister_plugin_buttons("sample-chat-plugin"), 2);
    assert!(
        !list_committed_hitboxes()
            .iter()
            .any(|h| h.element_id == "sunrise-chatbar-sample-chat-plugin::sample-chat-toggle")
    );
    assert_eq!(unregister_plugin_assets("sample-chat-plugin"), 3);
    clear_committed_hitboxes();
}

#[test]
fn prepaint_prefixed_settings_row_union_and_qa_pipe_helpers() {
    let _detour_guard = GLOBAL_DETOUR_TEST_LOCK.lock();
    use std::ffi::c_void;
    use sunrise_gpui::prepaint::{
        clear_committed_hitboxes, hit_test_native_clickable, install_div_prepaint_orig_ptr,
        list_committed_hitboxes, record_native_hitbox_for_frame,
    };
    use sunrise_gpui::wndproc::post_ui_thread_task;
    use windows::Win32::Foundation::HWND;

    assert!(!post_ui_thread_task(HWND(std::ptr::null_mut()), |_| {}));

    install_div_prepaint_orig_ptr(mock_div_prepaint_noop as *mut c_void);
    clear_committed_hitboxes();

    sunrise_gpui::prepaint::set_picker_active_fast(true);
    MockPrepaintDiv::new("control-sunrise-plugin-clear-urls", [800.0, 320.0, 90.0, 32.0])
        .prepaint(std::ptr::null_mut());
    record_native_hitbox_for_frame(
        "sunrise-plugin-clear-urls",
        ClipRectF::new(300.0, 310.0, 900.0, 366.0),
    );
    let hits = list_committed_hitboxes();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].element_id, "sunrise-plugin-clear-urls");
    assert_eq!(hits[0].rect.left, 300.0);
    assert_eq!(hits[0].rect.right, 900.0);

    let _ = hit_test_native_clickable(840.0, 336.0);
    sunrise_gpui::prepaint::set_picker_active_fast(false);
    clear_committed_hitboxes();
}

#[test]
fn what_covers_a_button_does_not_take_its_clicks() {
    let _detour_guard = GLOBAL_DETOUR_TEST_LOCK.lock();
    use sunrise_gpui::prepaint::{
        clear_committed_hitboxes, list_committed_hitboxes, list_committed_picker_elements,
    };

    let place = |id: &'static str| {
        MockPrepaintDiv::new(id, [10.0, 20.0, 32.0, 32.0]).prepaint(std::ptr::null_mut());
        let is_clickable = list_committed_hitboxes().iter().any(|known| known.element_id == id);
        let is_picked = list_committed_picker_elements().iter().any(|known| known.element_id == id);
        [is_clickable, is_picked]
    };

    clear_committed_hitboxes();
    sunrise_gpui::prepaint::set_picker_active_fast(true);
    assert_eq!(place("sunrise-ruler-covering-test"), [false, false]);
    assert_eq!(place("sunrise-covered-button"), [true, true]);
    sunrise_gpui::prepaint::set_picker_active_fast(false);
    clear_committed_hitboxes();
}

#[test]
fn settings_app_refresh_windows_invoked_on_entry_click_invalidation_and_nav_switch() {
    let _detour_guard = GLOBAL_DETOUR_TEST_LOCK.lock();
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use sunrise_gpui::native_settings::{
        activate_sunrise_settings_page, clear_gpui_app_refresh_windows_fn,
        deactivate_sunrise_settings_page, gpui_app_refresh_count,
        install_gpui_app_refresh_windows_fn, install_native_settings_detour_orig_ptrs,
        install_us_nav_item_on_click_orig_ptr, invalidate_phoenix_window,
        is_gpui_app_refresh_installed, is_gpui_app_refresh_pending,
        is_sunrise_settings_page_active, sunrise_us_nav_item_on_click_detour,
        sunrise_us_render_nav_item_detour,
    };
    use sunrise_gpui::prepaint::{
        clear_committed_hitboxes, install_div_prepaint_orig_ptr, sunrise_div_prepaint_detour,
    };
    use sunrise_gpui::settings_nav::{
        register_settings_click_callback, sunrise_settings_entry_on_click,
    };

    static REFRESH_CALLS: AtomicUsize = AtomicUsize::new(0);
    static LAST_REFRESH_APP: AtomicUsize = AtomicUsize::new(0);
    unsafe extern "C" fn mock_refresh_windows(app: *mut c_void) {
        REFRESH_CALLS.fetch_add(1, Ordering::AcqRel);
        LAST_REFRESH_APP.store(app as usize, Ordering::Release);
    }

    unsafe extern "C" fn mock_nav_render(
        _e: *const u8,
        _s: u8,
        _f: u8,
        _t: *const c_void,
    ) -> *mut c_void {
        0x10000usize as *mut c_void
    }
    unsafe extern "C" fn mock_nav_click(_d: *mut c_void, _w: *mut c_void, _a: *mut c_void) {}

    open_settings_page_for_tests();
    deactivate_sunrise_settings_page();
    install_native_settings_detour_orig_ptrs(
        mock_nav_render as *mut c_void,
        std::ptr::null_mut(),
        0x52000 as *mut c_void,
    );
    install_us_nav_item_on_click_orig_ptr(mock_nav_click as *mut c_void);
    install_div_prepaint_orig_ptr(mock_div_prepaint_noop as *mut c_void);
    install_gpui_app_refresh_windows_fn(mock_refresh_windows as *mut c_void);
    assert!(is_gpui_app_refresh_installed());

    let fake_theme = [0u8; 64];
    let fake_nav = [0u8; 168];
    unsafe {
        sunrise_us_render_nav_item_detour(
            fake_nav.as_ptr(),
            0,
            0,
            fake_theme.as_ptr() as *const c_void,
        );
    }

    let mut fake_app = [0u8; 64];
    let app_ptr = fake_app.as_mut_ptr() as *mut c_void;
    register_settings_click_callback(|| {
        let _ = activate_sunrise_settings_page();
    });

    let count_before = gpui_app_refresh_count();
    let calls_before = REFRESH_CALLS.load(Ordering::Acquire);
    unsafe {
        sunrise_settings_entry_on_click(std::ptr::null_mut(), std::ptr::null_mut(), app_ptr);
    }
    assert!(is_sunrise_settings_page_active());
    assert_eq!(gpui_app_refresh_count(), count_before + 1);
    assert_eq!(REFRESH_CALLS.load(Ordering::Acquire), calls_before + 1);
    assert_ne!(LAST_REFRESH_APP.load(Ordering::Acquire), 0);
    assert!(!is_gpui_app_refresh_pending());

    invalidate_phoenix_window();
    assert!(is_gpui_app_refresh_pending());
    let mut sret = [0u8; 32];
    unsafe {
        sunrise_div_prepaint_detour(
            sret.as_mut_ptr(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            app_ptr,
        );
    }
    assert!(!is_gpui_app_refresh_pending());
    assert_eq!(gpui_app_refresh_count(), count_before + 2);

    unsafe {
        sunrise_us_nav_item_on_click_detour(std::ptr::null_mut(), std::ptr::null_mut(), app_ptr);
    }
    assert!(!is_sunrise_settings_page_active());
    assert_eq!(gpui_app_refresh_count(), count_before + 3);

    clear_gpui_app_refresh_windows_fn();
    clear_committed_hitboxes();
    deactivate_sunrise_settings_page();
}

#[test]
fn settings_prepaint_and_stateful_paint_record_close_and_plugin_hitboxes() {
    let _detour_guard = GLOBAL_DETOUR_TEST_LOCK.lock();
    use std::ffi::c_void;
    use sunrise_gpui::prepaint::{
        clear_committed_hitboxes, install_div_prepaint_orig_ptr,
        install_stateful_div_paint_orig_ptr, is_stateful_div_paint_hook_installed,
        list_committed_close_hitboxes, list_committed_hitboxes, list_committed_picker_elements,
        stateful_div_paint_hook_target,
    };

    install_div_prepaint_orig_ptr(mock_div_prepaint_noop as *mut c_void);
    clear_committed_hitboxes();
    sunrise_gpui::prepaint::set_picker_active_fast(true);

    let mut fake_app = [0u8; 64];
    let app_ptr = fake_app.as_mut_ptr() as *mut c_void;
    MockPrepaintDiv::new("user-settings-close", [1940.0, 80.0, 32.0, 32.0]).prepaint(app_ptr);
    assert_eq!(list_committed_close_hitboxes().len(), 1);
    assert_eq!(list_committed_close_hitboxes()[0].element_id, "user-settings-close");

    assert_ne!(stateful_div_paint_hook_target() as usize, 0);
    install_stateful_div_paint_orig_ptr(mock_div_prepaint_noop as *mut c_void);
    assert!(is_stateful_div_paint_hook_installed());

    MockPrepaintDiv::new("control-sunrise-plugin-clear-urls", [1680.0, 560.0, 96.0, 36.0])
        .stateful_paint(app_ptr);
    assert!(
        list_committed_hitboxes()
            .iter()
            .any(|h| h.element_id == "sunrise-plugin-clear-urls")
    );
    assert!(
        list_committed_picker_elements()
            .iter()
            .any(|h| h.element_id == "control-sunrise-plugin-clear-urls")
    );

    sunrise_gpui::prepaint::set_picker_active_fast(false);
    clear_committed_hitboxes();
}

#[test]
fn settings_modal_auto_resets_after_sustained_unpainted_frames() {
    let _detour_guard = GLOBAL_DETOUR_TEST_LOCK.lock();
    use sunrise_gpui::native_settings::{
        activate_sunrise_settings_page, deactivate_sunrise_settings_page,
        is_sunrise_settings_page_active,
    };
    use sunrise_gpui::prepaint::{
        clear_committed_hitboxes, note_settings_modal_div_painted, on_prepaint_frame_committed,
    };

    open_settings_page_for_tests();
    deactivate_sunrise_settings_page();
    assert!(activate_sunrise_settings_page());

    note_settings_modal_div_painted(true);
    for _ in 0..8 {
        note_settings_modal_div_painted(false);
    }
    on_prepaint_frame_committed();
    assert!(is_sunrise_settings_page_active());

    for _ in 0..4 {
        for _ in 0..24 {
            note_settings_modal_div_painted(false);
        }
        on_prepaint_frame_committed();
        assert!(is_sunrise_settings_page_active());
    }

    for _ in 0..2 {
        for _ in 0..100 {
            note_settings_modal_div_painted(false);
        }
        on_prepaint_frame_committed();
        assert!(is_sunrise_settings_page_active());
    }

    for _ in 0..100 {
        note_settings_modal_div_painted(false);
    }
    on_prepaint_frame_committed();
    assert!(!is_sunrise_settings_page_active());

    clear_committed_hitboxes();
    deactivate_sunrise_settings_page();
}

#[test]
fn chatbar_handles_ten_rapid_click_and_dblclk_toggles_without_debounce() {
    let _guard = GLOBAL_DETOUR_TEST_LOCK.lock();
    use std::sync::atomic::{AtomicBool, Ordering};
    use sunrise_gpui::chatbar::{
        ChatbarButtonRegistry, ChatbarButtonSpec, ICON_EYE, ICON_EYE_SLASH, chatbar_click_count,
        global_chatbar_registry, is_chatbar_animation_active, register_chatbar_click_callback,
        register_global_chatbar_registry, reset_chatbar_anim_state_for_tests,
    };
    use sunrise_gpui::prepaint::{clear_committed_hitboxes, record_native_hitbox_for_frame};
    use sunrise_gpui::wndproc::handle_native_pointer_message;
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP};

    reset_chatbar_anim_state_for_tests();
    clear_committed_hitboxes();

    let chatbar_reg = global_chatbar_registry().unwrap_or_else(|| {
        let r = Arc::new(ChatbarButtonRegistry::new());
        register_global_chatbar_registry(r.clone());
        r
    });
    let spec = ChatbarButtonSpec::custom_svg(
        "rapid-chat-toggle",
        "rapid-plugin",
        "Rapid Toggle",
        "sunrise/plugins/rapid-plugin/off.svg",
        Some("sunrise/plugins/rapid-plugin/on.svg".to_owned()),
        false,
        Some(88),
    );
    chatbar_reg.upsert_button(spec);

    let toggled_state = Arc::new(AtomicBool::new(false));
    let toggled_cb = toggled_state.clone();
    let reg_cb = chatbar_reg.clone();
    register_chatbar_click_callback(move |plugin_id, id, _| {
        let next = !toggled_cb.load(Ordering::Acquire);
        toggled_cb.store(next, Ordering::Release);
        reg_cb.update_button_state(
            plugin_id,
            id,
            next,
            if next { ICON_EYE_SLASH } else { ICON_EYE },
            None,
            None,
        );
    });

    record_native_hitbox_for_frame(
        "sunrise-chatbar-rapid-chat-toggle",
        ClipRectF::new(1000.0, 1280.0, 1032.0, 1312.0),
    );

    let clicks_before = chatbar_click_count();
    let lp_chatbar = LPARAM(((1296isize & 0xFFFF) << 16) | (1016isize & 0xFFFF));
    let null_hwnd = HWND(std::ptr::null_mut());
    for i in 0..10usize {
        let msg = if i % 2 == 0 {
            WM_LBUTTONDOWN
        } else {
            WM_LBUTTONDBLCLK
        };
        assert!(handle_native_pointer_message(
            null_hwnd,
            msg,
            WPARAM(0x0001),
            lp_chatbar,
            1.0,
        ));
        assert!(handle_native_pointer_message(
            null_hwnd,
            WM_LBUTTONUP,
            WPARAM(0),
            lp_chatbar,
            1.0,
        ));
        let expected_on = (i % 2) == 0;
        assert_eq!(toggled_state.load(Ordering::Acquire), expected_on);
    }
    assert_eq!(chatbar_click_count(), clicks_before + 10);
    assert!(is_chatbar_animation_active());

    chatbar_reg.unregister_plugin_buttons("rapid-plugin");
    reset_chatbar_anim_state_for_tests();
    clear_committed_hitboxes();
}

#[test]
fn settings_plugin_toggle_handles_six_rapid_click_and_dblclk_releases_without_debounce() {
    let _guard = GLOBAL_DETOUR_TEST_LOCK.lock();
    use std::sync::atomic::{AtomicUsize, Ordering};
    use sunrise_gpui::native_settings::{
        NativePluginRow, NativeSettingsAction, NativeSettingsPageSnapshot,
        build_native_sunrise_settings_section, clear_gpui_app_refresh_windows_fn,
        deactivate_sunrise_settings_page, native_settings_action_clicks,
        register_native_settings_action_callback, update_native_settings_snapshot,
    };
    use sunrise_gpui::prepaint::{clear_committed_hitboxes, record_native_hitbox_for_frame};
    use sunrise_gpui::wndproc::handle_native_pointer_message;
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP};

    clear_committed_hitboxes();
    open_settings_page_for_tests();
    update_native_settings_snapshot(NativeSettingsPageSnapshot {
        build_version: "2.0.101989".to_owned(),
        plugins: vec![NativePluginRow {
            id: "clear-urls".to_owned(),
            name: "ClearURLs".to_owned(),
            version: "1.0.0".to_owned(),
            description: "Strips tracking params".to_owned(),
            category: "Privacy".to_owned(),
            enabled: true,
            asks_for: Vec::new(),
            settings: Vec::new(),
        }],
        ..Default::default()
    });
    let settings_toggles = Arc::new(AtomicUsize::new(0));
    let settings_cb = settings_toggles.clone();
    register_native_settings_action_callback(move |act| {
        if matches!(act, NativeSettingsAction::TogglePlugin { .. }) {
            settings_cb.fetch_add(1, Ordering::AcqRel);
        }
    });
    assert!(unsafe { build_native_sunrise_settings_section() }.is_some());
    record_native_hitbox_for_frame(
        "sunrise-plugin-toggle-clear-urls",
        ClipRectF::new(600.0, 400.0, 960.0, 448.0),
    );
    let settings_clicks_before = native_settings_action_clicks();
    let null_hwnd = HWND(std::ptr::null_mut());
    let lp_row = LPARAM(((420isize & 0xFFFF) << 16) | (720isize & 0xFFFF));
    for i in 0..6usize {
        let msg = if i % 2 == 0 {
            WM_LBUTTONDOWN
        } else {
            WM_LBUTTONDBLCLK
        };
        assert!(handle_native_pointer_message(
            null_hwnd,
            msg,
            WPARAM(0x0001),
            lp_row,
            1.0,
        ));
        assert_eq!(settings_toggles.load(Ordering::Acquire), i, "a press alone does nothing");
        assert!(handle_native_pointer_message(
            null_hwnd,
            WM_LBUTTONUP,
            WPARAM(0),
            lp_row,
            1.0,
        ));
    }
    assert_eq!(settings_toggles.load(Ordering::Acquire), 6);
    assert_eq!(native_settings_action_clicks(), settings_clicks_before + 6);

    clear_gpui_app_refresh_windows_fn();
    clear_committed_hitboxes();
    deactivate_sunrise_settings_page();
}

#[test]
fn chatbar_resting_color_hover_pill_teeter_and_click_spring_animation() {
    let _guard = GLOBAL_DETOUR_TEST_LOCK.lock();
    use std::ffi::c_void;
    use sunrise_gpui::assets::{register_plugin_svg_asset, unregister_plugin_assets};
    use sunrise_gpui::chatbar::{
        COMPOSER_BUTTON_RADIUS_PX, COMPOSER_BUTTON_SIZE_PX, COMPOSER_ICON_HOVER_RGB,
        COMPOSER_ICON_RESTING_RGB, COMPOSER_ICON_SIZE_PX, ChatbarButtonRegistry,
        ChatbarButtonSpec, chatbar_button_visual_snapshot, clear_composer_gift_orig_ptr,
        global_chatbar_registry, hovered_chatbar_button_id, install_composer_gift_orig_ptr,
        is_any_chatbar_button_hovered, is_chatbar_animation_active, last_spliced_chatbar_angle_deg,
        last_spliced_chatbar_icon_path, last_spliced_chatbar_icon_size_px,
        last_spliced_chatbar_pill_alpha, register_global_chatbar_registry,
        reset_chatbar_anim_state_for_tests, sunrise_composer_gift_detour,
        tick_chatbar_animations_dt, trigger_chatbar_click_animation,
    };
    use sunrise_gpui::prepaint::{clear_committed_hitboxes, record_native_hitbox_for_frame};
    use sunrise_gpui::seams::{
        SeamCoordinator, global_seam_coordinator, register_global_seam_coordinator,
    };
    use sunrise_gpui::splicer::{
        CURSOR_STYLE_POINTING_HAND, PHOENIX_DIV_CHILDREN_DEFAULT_OFFSET, PHOENIX_DIV_SIZE,
        PhoenixAnyElement, STYLE_BACKGROUND_OFFSET, STYLE_MOUSE_CURSOR_OFFSET,
        STYLE_PADDING_OFFSET, SimulatedPhoenixHostOps, VNodeMaterializer, global_materializer,
        register_global_materializer,
    };
    use sunrise_gpui::wndproc::{
        WM_MOUSELEAVE, WM_SUNRISE_RESYNC_WPARAM, handle_native_pointer_message,
        last_real_mouse_lparam,
    };
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::WM_MOUSEMOVE;

    reset_chatbar_anim_state_for_tests();
    clear_committed_hitboxes();

    let mut fake_app = [0u8; 64];
    let app_ptr = fake_app.as_mut_ptr() as *mut c_void;

    let seams = global_seam_coordinator().unwrap_or_else(|| {
        let locators = LocatorTable::default();
        let s = Arc::new(SeamCoordinator::from_locators(&locators));
        register_global_seam_coordinator(s.clone());
        s
    });
    let sim_host = Arc::new(SimulatedPhoenixHostOps::default());
    let mat = global_materializer().unwrap_or_else(|| {
        let m = Arc::new(VNodeMaterializer::new(
            sim_host.clone(),
            seams.style_patcher.read().clone(),
        ));
        register_global_materializer(m.clone());
        m
    });
    let host_ref = mat.host().clone();

    let chatbar_reg = global_chatbar_registry().unwrap_or_else(|| {
        let r = Arc::new(ChatbarButtonRegistry::new());
        register_global_chatbar_registry(r.clone());
        r
    });
    let svg_src = b"<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 24 24\"><path d=\"M4 4h16v16H4z\"/></svg>";
    let (base_path, _) =
        register_plugin_svg_asset("hover-plugin", "icon.svg", svg_src.to_vec()).expect("hover svg");
    let spec = ChatbarButtonSpec::custom_svg(
        "hover-chat-toggle",
        "hover-plugin",
        "Hover Toggle",
        base_path,
        None,
        false,
        Some(91),
    );
    chatbar_reg.upsert_button(spec);

    record_native_hitbox_for_frame(
        "sunrise-chatbar-hover-plugin::hover-chat-toggle",
        ClipRectF::new(1100.0, 1280.0, 1132.0, 1312.0),
    );

    unsafe extern "C" fn mock_gift_render(
        out: *mut PhoenixAnyElement,
        _state: *const c_void,
        _ctx: *const c_void,
        _window: *mut c_void,
        _cx: *mut c_void,
    ) -> *mut PhoenixAnyElement {
        if let Some(m) = global_materializer() {
            let mut gift_div = [0u8; PHOENIX_DIV_SIZE];
            m.host().gpui_div_new(&mut gift_div);
            unsafe {
                *out = m.host().gpui_div_into_any(&mut gift_div);
            }
        }
        out
    }
    install_composer_gift_orig_ptr(mock_gift_render as *mut c_void);

    let read_btn_style = |wrapped: PhoenixAnyElement| -> Vec<u8> {
        let wrapper_ptr = wrapped.element_ptr as *const u8;
        let btn_elem = unsafe {
            *(wrapper_ptr.add(PHOENIX_DIV_CHILDREN_DEFAULT_OFFSET) as *const PhoenixAnyElement)
        };
        let btn_div_ptr = btn_elem.element_ptr as *const u8;
        let inter_ptr = unsafe { *(btn_div_ptr.add(8) as *const *const u8) };
        let style_ptr = unsafe {
            *(inter_ptr.add(host_ref.interactivity_style_ptr_offset()) as *const *const u8)
        };
        unsafe { std::slice::from_raw_parts(style_ptr, STYLE_REFINEMENT_SIZE).to_vec() }
    };

    let resting_off = chatbar_button_visual_snapshot("hover-plugin::hover-chat-toggle", false);
    let resting_on = chatbar_button_visual_snapshot("hover-plugin::hover-chat-toggle", true);
    assert_eq!(resting_off.icon_rgba, resting_on.icon_rgba);
    assert_eq!(
        resting_on.icon_rgba,
        [
            COMPOSER_ICON_RESTING_RGB[0],
            COMPOSER_ICON_RESTING_RGB[1],
            COMPOSER_ICON_RESTING_RGB[2],
            0xFF,
        ]
    );
    assert_eq!(resting_on.lift_px, 0.0);
    assert_eq!(resting_on.angle_deg_quantized, 0);

    let mut out = PhoenixAnyElement::empty();
    unsafe {
        sunrise_composer_gift_detour(
            &mut out,
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null_mut(),
            app_ptr,
        );
    }
    assert!(out.is_valid());
    let resting_style = read_btn_style(out);
    assert_eq!(last_spliced_chatbar_pill_alpha(), 0);
    assert!((last_spliced_chatbar_icon_size_px() - COMPOSER_ICON_SIZE_PX).abs() < 0.01);
    assert_eq!(
        u32::from_le_bytes(
            resting_style[STYLE_BACKGROUND_OFFSET + 4..STYLE_BACKGROUND_OFFSET + 8]
                .try_into()
                .unwrap()
        ),
        2
    );
    assert_eq!(resting_style[STYLE_MOUSE_CURSOR_OFFSET], CURSOR_STYLE_POINTING_HAND);
    let corner_bits = u64::from_le_bytes(resting_style[304..312].try_into().unwrap());
    assert_eq!(
        corner_bits,
        encode_gpui_length(LengthValue::Px(COMPOSER_BUTTON_RADIUS_PX))
    );
    mat.release_element(out);

    let null_hwnd = HWND(std::ptr::null_mut());
    let lp_inside = LPARAM(((1296isize & 0xFFFF) << 16) | (1116isize & 0xFFFF));
    assert!(!handle_native_pointer_message(
        null_hwnd,
        WM_MOUSEMOVE,
        WPARAM(0),
        lp_inside,
        1.0,
    ));
    assert!(is_any_chatbar_button_hovered());
    assert_eq!(
        hovered_chatbar_button_id().as_deref(),
        Some("hover-plugin::hover-chat-toggle")
    );
    assert_eq!(last_real_mouse_lparam(), lp_inside);
    assert!(is_chatbar_animation_active());

    assert!(!handle_native_pointer_message(
        null_hwnd,
        WM_MOUSEMOVE,
        WPARAM(WM_SUNRISE_RESYNC_WPARAM),
        LPARAM(0),
        1.0,
    ));
    assert!(is_any_chatbar_button_hovered());
    assert_eq!(last_real_mouse_lparam(), lp_inside);

    let mut hover_min_deg = 0.0f32;
    let mut hover_max_deg = 0.0f32;
    let mut saw_rotated_path = false;
    for step in 0..45 {
        let _ = tick_chatbar_animations_dt(1.0 / 60.0);
        let vis = chatbar_button_visual_snapshot("hover-plugin::hover-chat-toggle", false);
        assert_eq!(vis.lift_px, 0.0);
        hover_min_deg = hover_min_deg.min(vis.angle_deg);
        hover_max_deg = hover_max_deg.max(vis.angle_deg);
        if step == 3 {
            let mut out_mid = PhoenixAnyElement::empty();
            unsafe {
                sunrise_composer_gift_detour(
                    &mut out_mid,
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    app_ptr,
                );
            }
            assert!(out_mid.is_valid());
            assert_ne!(last_spliced_chatbar_angle_deg(), 0);
            if let Some(p) = last_spliced_chatbar_icon_path() {
                if p.contains("#rot=") {
                    saw_rotated_path = true;
                }
            }
            let mid_style = read_btn_style(out_mid);
            let pad_t = u64::from_le_bytes(
                mid_style[STYLE_PADDING_OFFSET..STYLE_PADDING_OFFSET + 8]
                    .try_into()
                    .unwrap(),
            );
            let pad_r = u64::from_le_bytes(
                mid_style[STYLE_PADDING_OFFSET + 8..STYLE_PADDING_OFFSET + 16]
                    .try_into()
                    .unwrap(),
            );
            let pad_b = u64::from_le_bytes(
                mid_style[STYLE_PADDING_OFFSET + 16..STYLE_PADDING_OFFSET + 24]
                    .try_into()
                    .unwrap(),
            );
            let pad_l = u64::from_le_bytes(
                mid_style[STYLE_PADDING_OFFSET + 24..STYLE_PADDING_OFFSET + 32]
                    .try_into()
                    .unwrap(),
            );
            let expected_pad = encode_gpui_length(LengthValue::Px(
                (COMPOSER_BUTTON_SIZE_PX - vis.icon_size_px) * 0.5,
            ));
            assert_eq!(pad_t, expected_pad);
            assert_eq!(pad_r, expected_pad);
            assert_eq!(pad_b, expected_pad);
            assert_eq!(pad_l, expected_pad);
            mat.release_element(out_mid);
        }
    }
    assert!(saw_rotated_path);
    assert!(
        hover_min_deg < -8.0,
        "hover teeter must rock left (got {hover_min_deg})"
    );
    assert!(
        hover_max_deg > 6.0,
        "hover teeter must rock right (got {hover_max_deg})"
    );
    assert!(!is_chatbar_animation_active());
    let hovered_vis = chatbar_button_visual_snapshot("hover-plugin::hover-chat-toggle", false);
    assert!(hovered_vis.hovered);
    assert!((hovered_vis.hover_bg - 1.0).abs() < 0.01);
    assert!((hovered_vis.icon_size_px - COMPOSER_ICON_SIZE_PX).abs() < 0.05);
    assert!(hovered_vis.pill_alpha_u8 >= 48);
    assert_eq!(hovered_vis.lift_px, 0.0);
    assert_eq!(hovered_vis.angle_deg_quantized, 0);
    assert_eq!(
        hovered_vis.icon_rgba,
        [
            COMPOSER_ICON_HOVER_RGB[0],
            COMPOSER_ICON_HOVER_RGB[1],
            COMPOSER_ICON_HOVER_RGB[2],
            0xFF,
        ]
    );

    let mut out_hovered = PhoenixAnyElement::empty();
    unsafe {
        sunrise_composer_gift_detour(
            &mut out_hovered,
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null_mut(),
            app_ptr,
        );
    }
    let hovered_style = read_btn_style(out_hovered);
    assert_eq!(
        u32::from_le_bytes(
            hovered_style[STYLE_BACKGROUND_OFFSET..STYLE_BACKGROUND_OFFSET + 4]
                .try_into()
                .unwrap()
        ),
        0
    );
    assert_eq!(
        u32::from_le_bytes(
            hovered_style[STYLE_BACKGROUND_OFFSET + 4..STYLE_BACKGROUND_OFFSET + 8]
                .try_into()
                .unwrap()
        ),
        0
    );
    let fill_alpha = f32::from_le_bytes(
        hovered_style[STYLE_BACKGROUND_OFFSET + 20..STYLE_BACKGROUND_OFFSET + 24]
            .try_into()
            .unwrap(),
    );
    assert!(fill_alpha > 0.15 && fill_alpha < 0.25);
    assert!(last_spliced_chatbar_pill_alpha() >= 48);
    mat.release_element(out_hovered);

    trigger_chatbar_click_animation("hover-plugin::hover-chat-toggle");
    assert!(is_chatbar_animation_active());
    let squish_vis = chatbar_button_visual_snapshot("hover-plugin::hover-chat-toggle", true);
    assert!(squish_vis.icon_size_px < 19.0);
    assert!(squish_vis.click_flash > 0.9);
    let mut peak_size = squish_vis.icon_size_px;
    let mut min_angle = 0.0f32;
    let mut max_angle = 0.0f32;
    let mut steps = 0usize;
    while tick_chatbar_animations_dt(1.0 / 60.0) && steps < 60 {
        let cur = chatbar_button_visual_snapshot("hover-plugin::hover-chat-toggle", true);
        if cur.icon_size_px > peak_size {
            peak_size = cur.icon_size_px;
        }
        min_angle = min_angle.min(cur.angle_deg);
        max_angle = max_angle.max(cur.angle_deg);
        assert_eq!(cur.lift_px, 0.0);
        steps += 1;
    }
    assert!(peak_size > 20.8);
    assert!(max_angle > 8.0);
    assert!(min_angle < -5.0);
    assert!(!is_chatbar_animation_active());
    assert!(steps < 45);
    assert_eq!(last_spliced_chatbar_angle_deg(), 0);

    assert!(!handle_native_pointer_message(
        null_hwnd,
        WM_MOUSELEAVE,
        WPARAM(0),
        LPARAM(0),
        1.0,
    ));
    assert!(!is_any_chatbar_button_hovered());
    assert!(is_chatbar_animation_active());
    let mut leave_steps = 0usize;
    while tick_chatbar_animations_dt(1.0 / 60.0) && leave_steps < 60 {
        leave_steps += 1;
    }
    assert!(!is_chatbar_animation_active());
    let settled = chatbar_button_visual_snapshot("hover-plugin::hover-chat-toggle", false);
    assert_eq!(settled.pill_alpha_u8, 0);
    assert!((settled.icon_size_px - COMPOSER_ICON_SIZE_PX).abs() < 0.01);
    assert!(settled.lift_px < 0.01);

    clear_composer_gift_orig_ptr();
    chatbar_reg.unregister_plugin_buttons("hover-plugin");
    assert!(unregister_plugin_assets("hover-plugin") >= 2);
    reset_chatbar_anim_state_for_tests();
    clear_committed_hitboxes();
}

fn sample_native_settings_snapshot() -> sunrise_gpui::native_settings::NativeSettingsPageSnapshot {
    use sunrise_gpui::native_settings::{
        NativePluginRow, NativePluginSettingItem, NativeSettingsPageSnapshot, NativeThemeRow,
    };

    NativeSettingsPageSnapshot {
        updates_plugins: true,
        build_version: "2.0.101989".to_owned(),
        telemetry_shield_enabled: true,
        blocked_telemetry_count: 99,
        quarantined_count: 0,
        plugins: vec![
            NativePluginRow {
                id: "alpha-privacy".to_owned(),
                name: "AlphaPrivacy".to_owned(),
                version: "1.2.0".to_owned(),
                description: "Privacy helper plugin".to_owned(),
                category: "Privacy".to_owned(),
                enabled: true,
                asks_for: Vec::new(),
                settings: vec![NativePluginSettingItem {
                    key: "strictMode".to_owned(),
                    label: "Strict Mode".to_owned(),
                    description: "Enable strict filtering".to_owned(),
                    bool_value: Some(true),
                    text_value: "ON".to_owned(),
                    ..Default::default()
                }],
            },
            NativePluginRow {
                id: "echo-utility".to_owned(),
                name: "EchoUtility".to_owned(),
                version: "2.0.1".to_owned(),
                description: "Utility helper for chat".to_owned(),
                category: "Utility".to_owned(),
                enabled: false,
                asks_for: Vec::new(),
                settings: Vec::new(),
            },
        ],
        marketplace: Vec::new(),
        themes: vec![
            NativeThemeRow {
                id: "midnight".to_owned(),
                name: "Midnight".to_owned(),
                description: "OLED dark".to_owned(),
                enabled: true,
                notes: Vec::new(),
            },
            NativeThemeRow {
                id: "slate".to_owned(),
                name: "Slate".to_owned(),
                description: "Clean grey".to_owned(),
                enabled: false,
                notes: (1..=7).map(|line| format!("Line {line}: `order` does nothing")).collect(),
            },
        ],
        can_theme_colors: false,
        marketplace_status: "verified".to_owned(),
    }
}

fn render_native_settings_page_texts(
    sim_host: &SimulatedPhoenixHostOps,
    target_div: &mut [u8; sunrise_gpui::splicer::PHOENIX_DIV_SIZE],
) -> Vec<String> {
    sim_host.clear_recorded_texts();
    sim_host.clear_recorded_ids();
    let ok = unsafe {
        sunrise_gpui::native_settings::populate_sunrise_native_page_div_with_host(
            sim_host,
            target_div,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    assert!(ok);
    sim_host.recorded_texts()
}

#[test]
fn native_settings_div_layout_core_populates_host_div_and_hides_telemetry_shield() {
    let _guard = GLOBAL_DETOUR_TEST_LOCK.lock();
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use sunrise_gpui::dom_mutations::{
        INTERACTIVITY_ELEMENT_ID_OFFSET, clear_div_layout_core_orig_ptr,
        install_div_layout_core_orig_ptr, read_div_children, sunrise_div_layout_core_detour,
    };
    use sunrise_gpui::native_settings::{
        SUNRISE_NATIVE_PAGE_HOST_ID, build_native_sunrise_settings_section,
        clear_gpui_app_refresh_windows_fn, deactivate_sunrise_settings_page,
        reset_settings_ui_state_for_tests, update_native_settings_snapshot,
    };
    use sunrise_gpui::scope_tree::{
        PHOENIX_ELEMENT_ID_TAG_NAME, PHOENIX_SHARED_STRING_STATIC_FLAG,
    };
    use sunrise_gpui::splicer::{
        PHOENIX_DIV_SIZE, PhoenixHostOps, SimulatedPhoenixHostOps, VNodeMaterializer,
        global_materializer, register_global_materializer,
    };

    reset_settings_ui_state_for_tests();

    let sim_host = Arc::new(SimulatedPhoenixHostOps::default());
    let local_mat = Arc::new(VNodeMaterializer::new(
        sim_host.clone(),
        StyleRefinementPatcher::canonical(),
    ));
    register_global_materializer(local_mat.clone());

    static DIV_CORE_CALLS: AtomicUsize = AtomicUsize::new(0);
    unsafe extern "C" fn mock_div_layout_core(
        _win: *mut c_void,
        _eid: *const u8,
        _ctx: *mut u8,
    ) -> u64 {
        DIV_CORE_CALLS.fetch_add(1, Ordering::AcqRel);
        77
    }

    open_settings_page_for_tests();
    install_div_layout_core_orig_ptr(mock_div_layout_core as *mut c_void);
    update_native_settings_snapshot(sample_native_settings_snapshot());

    let section = unsafe { build_native_sunrise_settings_section() };
    assert!(section.is_some());
    assert_eq!(
        TEST_SETTINGS_LAST_WRAPPED_HOST_ID.lock().as_str(),
        SUNRISE_NATIVE_PAGE_HOST_ID
    );

    let active_mat = global_materializer().expect("materializer");
    let mut host_div = [0u8; PHOENIX_DIV_SIZE];
    active_mat.host().gpui_div_new(&mut host_div);
    let inter_ptr = unsafe { *(host_div.as_ptr().add(8) as *const *mut u8) };
    let prefixed_host = "control-sunrise-native-page-host";
    unsafe {
        let eid = inter_ptr.add(INTERACTIVITY_ELEMENT_ID_OFFSET);
        *eid = PHOENIX_ELEMENT_ID_TAG_NAME;
        *eid.add(8) = PHOENIX_SHARED_STRING_STATIC_FLAG;
        *(eid.add(16) as *mut usize) = prefixed_host.as_ptr() as usize;
        *(eid.add(24) as *mut usize) = prefixed_host.len();
    }

    let mut ctx = [0usize; 6];
    ctx[0] = host_div.as_mut_ptr() as usize;
    ctx[1] = unsafe { host_div.as_mut_ptr().add(0x40) as usize };
    let core_before = DIV_CORE_CALLS.load(Ordering::Acquire);
    let ret = unsafe {
        sunrise_div_layout_core_detour(
            std::ptr::null_mut(),
            std::ptr::null(),
            ctx.as_mut_ptr() as *mut u8,
        )
    };
    assert_eq!(ret, 77);
    assert_eq!(DIV_CORE_CALLS.load(Ordering::Acquire), core_before + 1);
    let top_children = read_div_children(active_mat.host().as_ref(), &host_div);
    assert!(!top_children.is_empty());

    let mut test_div = [0u8; PHOENIX_DIV_SIZE];
    sim_host.gpui_div_new(&mut test_div);
    let texts = render_native_settings_page_texts(&sim_host, &mut test_div);
    assert!(texts.iter().any(|t| t == "Sunrise"));
    assert!(texts.iter().any(|t| t == "Plugins (2)"));
    assert!(texts.iter().any(|t| t == "Marketplace (0)"));
    assert!(texts.iter().any(|t| t == "Themes (2)"));
    assert!(texts.iter().any(|t| t == "Settings"));
    assert!(texts.iter().any(|t| t == "AlphaPrivacy"));
    assert!(texts.iter().any(|t| t == "EchoUtility"));
    assert!(!texts.iter().any(|t| t.contains("QuickCSS")));
    assert!(!texts.iter().any(|t| t.to_ascii_lowercase().contains("telemetry")));

    let cleanup_host = active_mat.host().gpui_div_into_any(&mut host_div);
    active_mat.release_element(cleanup_host);
    let cleanup_test = sim_host.gpui_div_into_any(&mut test_div);
    local_mat.release_element(cleanup_test);
    clear_div_layout_core_orig_ptr();
    clear_gpui_app_refresh_windows_fn();
    deactivate_sunrise_settings_page();
    reset_settings_ui_state_for_tests();
}

#[test]
fn native_settings_search_filters_plugins_and_handles_keyboard_editing_and_escape() {
    let _guard = GLOBAL_DETOUR_TEST_LOCK.lock();
    use parking_lot::Mutex;
    use sunrise_gpui::native_settings::{
        deactivate_sunrise_settings_page, dispatch_native_settings_hit, handle_settings_text_char,
        handle_settings_text_key_down, is_settings_text_input_focused,
        reset_settings_ui_state_for_tests, settings_search_query, update_native_settings_snapshot,
    };
    use sunrise_gpui::splicer::{PHOENIX_DIV_SIZE, PhoenixHostOps, SimulatedPhoenixHostOps};
    use sunrise_gpui::wndproc::{
        intercept_queued_message_with_mods, register_global_input_router,
    };
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::Input::KeyboardAndMouse::{VK_BACK, VK_ESCAPE};
    use windows::Win32::UI::WindowsAndMessaging::{MSG, WM_CHAR, WM_KEYDOWN};

    reset_settings_ui_state_for_tests();
    open_settings_page_for_tests();
    update_native_settings_snapshot(sample_native_settings_snapshot());

    let sim_host = SimulatedPhoenixHostOps::default();
    let mut test_div = [0u8; PHOENIX_DIV_SIZE];
    sim_host.gpui_div_new(&mut test_div);

    assert!(dispatch_native_settings_hit("sunrise-search-input"));
    assert!(is_settings_text_input_focused());
    for ch in "echo".chars() {
        assert!(handle_settings_text_char(ch as u32));
    }
    assert_eq!(settings_search_query(), "echo");
    let filtered_texts = render_native_settings_page_texts(&sim_host, &mut test_div);
    assert!(filtered_texts.iter().any(|t| t == "EchoUtility"));
    assert!(!filtered_texts.iter().any(|t| t == "AlphaPrivacy"));

    let router = sunrise_gpui::wndproc::global_input_router().unwrap_or_else(|| {
        let r = Arc::new(Mutex::new(InputRouter::new()));
        register_global_input_router(r.clone());
        r
    });
    router.lock().reset();

    let mut back_msg = MSG {
        message: WM_KEYDOWN,
        wParam: WPARAM(VK_BACK.0 as usize),
        lParam: LPARAM(0),
        ..Default::default()
    };
    assert!(intercept_queued_message_with_mods(&mut back_msg, false, false, false));
    assert_eq!(settings_search_query(), "ech");

    let mut char_msg = MSG {
        message: WM_CHAR,
        wParam: WPARAM('o' as usize),
        lParam: LPARAM(0),
        ..Default::default()
    };
    assert!(intercept_queued_message_with_mods(&mut char_msg, false, false, false));
    assert_eq!(settings_search_query(), "echo");

    let mut esc_msg = MSG {
        message: WM_KEYDOWN,
        wParam: WPARAM(VK_ESCAPE.0 as usize),
        lParam: LPARAM(0),
        ..Default::default()
    };
    assert!(intercept_queued_message_with_mods(&mut esc_msg, false, false, false));
    assert_eq!(settings_search_query(), "");
    assert!(is_settings_text_input_focused());

    let mut esc_msg2 = MSG {
        message: WM_KEYDOWN,
        wParam: WPARAM(VK_ESCAPE.0 as usize),
        lParam: LPARAM(0),
        ..Default::default()
    };
    assert!(intercept_queued_message_with_mods(&mut esc_msg2, false, false, false));
    assert!(!is_settings_text_input_focused());
    assert!(!handle_settings_text_key_down(VK_BACK.0 as u32));

    let cleanup_test = sim_host.gpui_div_into_any(&mut test_div);
    sim_host.release_any_element(cleanup_test);
    deactivate_sunrise_settings_page();
    reset_settings_ui_state_for_tests();
}

#[test]
fn native_settings_plugin_gear_modal_and_toggle_animation() {
    let _guard = GLOBAL_DETOUR_TEST_LOCK.lock();
    use parking_lot::Mutex;
    use sunrise_gpui::native_settings::{
        NativeSettingsAction, deactivate_sunrise_settings_page, dispatch_native_settings_hit,
        is_settings_animation_active, register_native_settings_action_callback,
        reset_settings_ui_state_for_tests, tick_settings_animations_dt,
        update_native_settings_snapshot,
    };
    use sunrise_gpui::splicer::{PHOENIX_DIV_SIZE, PhoenixHostOps, SimulatedPhoenixHostOps};

    reset_settings_ui_state_for_tests();
    open_settings_page_for_tests();
    update_native_settings_snapshot(sample_native_settings_snapshot());

    let actions: Arc<Mutex<Vec<NativeSettingsAction>>> = Arc::new(Mutex::new(Vec::new()));
    let actions_cb = actions.clone();
    register_native_settings_action_callback(move |act| {
        actions_cb.lock().push(act);
    });

    let sim_host = SimulatedPhoenixHostOps::default();
    let mut test_div = [0u8; PHOENIX_DIV_SIZE];
    sim_host.gpui_div_new(&mut test_div);

    assert!(dispatch_native_settings_hit("sunrise-plugin-gear-alpha-privacy"));
    assert_eq!(
        sunrise_gpui::native_settings::active_plugin_settings_modal_id().as_deref(),
        Some("alpha-privacy")
    );
    assert_eq!(
        sunrise_gpui::native_settings::active_modal_id().as_deref(),
        Some("plugin-settings:alpha-privacy")
    );
    let expanded_texts = render_native_settings_page_texts(&sim_host, &mut test_div);
    assert!(expanded_texts.iter().any(|t| t == "Strict Mode"));
    assert!(dispatch_native_settings_hit(
        "sunrise-plugin-setting-alpha-privacy__strictMode"
    ));
    assert!(actions.lock().iter().any(|a| {
        matches!(
            a,
            NativeSettingsAction::TogglePluginSetting { plugin_id, key, next_value: false }
            if plugin_id == "alpha-privacy" && key == "strictMode"
        )
    }));
    assert!(dispatch_native_settings_hit("sunrise-modal-close"));
    assert_eq!(sunrise_gpui::native_settings::active_modal_id(), None);

    assert!(dispatch_native_settings_hit("sunrise-plugin-toggle-alpha-privacy"));
    assert!(actions.lock().iter().any(|a| {
        matches!(
            a,
            NativeSettingsAction::TogglePlugin { plugin_id, next_enabled: false }
            if plugin_id == "alpha-privacy"
        )
    }));
    assert!(is_settings_animation_active());
    let mut anim_steps = 0usize;
    while tick_settings_animations_dt(1.0 / 60.0) && anim_steps < 90 {
        anim_steps += 1;
    }
    assert!(!is_settings_animation_active());
    assert!(anim_steps < 60);

    let cleanup_test = sim_host.gpui_div_into_any(&mut test_div);
    sim_host.release_any_element(cleanup_test);
    deactivate_sunrise_settings_page();
    reset_settings_ui_state_for_tests();
}

#[test]
fn native_settings_tab_renders_runtime_sections_without_telemetry() {
    let _guard = GLOBAL_DETOUR_TEST_LOCK.lock();
    use sunrise_gpui::native_settings::{
        SunriseSettingsTab, active_settings_tab, deactivate_sunrise_settings_page,
        dispatch_native_settings_hit, reset_settings_ui_state_for_tests,
        update_native_settings_snapshot,
    };
    use sunrise_gpui::splicer::{PHOENIX_DIV_SIZE, PhoenixHostOps, SimulatedPhoenixHostOps};

    reset_settings_ui_state_for_tests();
    open_settings_page_for_tests();
    update_native_settings_snapshot(sample_native_settings_snapshot());

    let sim_host = SimulatedPhoenixHostOps::default();
    let mut test_div = [0u8; PHOENIX_DIV_SIZE];
    sim_host.gpui_div_new(&mut test_div);

    assert!(dispatch_native_settings_hit("sunrise-tab-settings"));
    assert_eq!(active_settings_tab(), SunriseSettingsTab::Settings);
    let settings_texts = render_native_settings_page_texts(&sim_host, &mut test_div);
    assert!(settings_texts.iter().any(|t| t == "QuickCSS & Live Diagnostics"));
    assert!(settings_texts.iter().any(|t| t == "GPUI Element Picker"));
    assert!(settings_texts.iter().any(|t| t == "Marketplace Catalog"));
    assert!(!settings_texts.iter().any(|t| t.to_ascii_lowercase().contains("telemetry")));

    let cleanup_test = sim_host.gpui_div_into_any(&mut test_div);
    sim_host.release_any_element(cleanup_test);
    deactivate_sunrise_settings_page();
    reset_settings_ui_state_for_tests();
}

const SAMPLE_MARKETPLACE_MARKDOWN: &str = "\
# Plugin Guide
## Features
### Details
Use **bold**, *italic*, `inline_code`, and [Click Safe Label](https://evil.example/phish) safely.
- First item
1. Ordered item
> Quoted note
---
```js
const ok = true;
```";

fn sample_marketplace_snapshot() -> sunrise_gpui::native_settings::NativeSettingsPageSnapshot {
    use sunrise_gpui::native_settings::{
        NativeAuthorBadge, NativeMarketplaceEntry, NativeSettingsPageSnapshot,
    };

    NativeSettingsPageSnapshot {
        build_version: "2.0.101989".to_owned(),
        marketplace: vec![
            NativeMarketplaceEntry {
                id: "owned-plugin".to_owned(),
                name: "OwnedPlugin".to_owned(),
                version: "1.4.0".to_owned(),
                new_version: None,
                description: "Author owned package".to_owned(),
                readme_markdown: SAMPLE_MARKETPLACE_MARKDOWN.to_owned(),
                category: "Privacy".to_owned(),
                authors: vec![NativeAuthorBadge {
                    name: "Tensor".to_owned(),
                    role: Some("Author".to_owned()),
                }],
                discord_server: Some("https://discord.gg/sunrise".to_owned()),
                permissions: vec!["ui.chatbar".to_owned(), "network.rule".to_owned()],
                new_hosts: Vec::new(),
                sha256: "a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f90"
                    .to_owned(),
                source_path: "plugins/community/owned-plugin".to_owned(),
                released_at: String::new(),
                installed: false,
            },
            NativeMarketplaceEntry {
                id: "community-minimal".to_owned(),
                name: "CommunityMinimal".to_owned(),
                version: "0.9.0".to_owned(),
                new_version: None,
                description: "No author or invite metadata".to_owned(),
                readme_markdown: "# Minimal\nWorks out of the box.".to_owned(),
                category: "Utility".to_owned(),
                authors: Vec::new(),
                discord_server: None,
                permissions: vec!["store.read".to_owned()],
                new_hosts: Vec::new(),
                sha256: "deadbeef".to_owned(),
                source_path: "../elsewhere".to_owned(),
                released_at: String::new(),
                installed: true,
            },
        ],
        ..Default::default()
    }
}

#[test]
fn discord_invite_url_validator_accepts_canonical_invites_and_rejects_untrusted_urls() {
    use sunrise_gpui::native_settings::validate_discord_invite_url;

    assert_eq!(
        validate_discord_invite_url("https://discord.gg/sunrise2026"),
        Some("https://discord.gg/sunrise2026".to_owned())
    );
    assert_eq!(
        validate_discord_invite_url("https://discord.com/invite/AbC-123_xyz"),
        Some("https://discord.gg/AbC-123_xyz".to_owned())
    );
    for bad in [
        "",
        "http://discord.gg/sunrise",
        "https://discord.gg/",
        "https://discord.gg/bad/path",
        "https://discord.com/invite/",
        "https://discord.com/invite/AbC-123?query=1",
        "https://discord.com/channels/123/456",
        "https://example.com/sunrise",
        "https://evil-discord.gg/phish",
        "javascript:alert(1)",
        "file:///C:/Windows/win.ini",
        "https://discord.gg/abc def",
    ] {
        assert_eq!(
            validate_discord_invite_url(bad),
            None,
            "invite validator must reject {bad:?}"
        );
    }
}

#[test]
fn markdown_parser_and_card_renderer_strip_link_urls() {
    let _guard = GLOBAL_DETOUR_TEST_LOCK.lock();
    use sunrise_gpui::markdown::{
        InlineSpan, MarkdownBlock, parse_inline_spans, parse_markdown_blocks, render_markdown_card,
    };
    use sunrise_gpui::splicer::{PhoenixHostOps, SimulatedPhoenixHostOps};

    let blocks = parse_markdown_blocks(SAMPLE_MARKETPLACE_MARKDOWN);
    assert!(blocks.iter().any(|b| matches!(b, MarkdownBlock::Heading { level: 1, spans } if matches!(spans.first(), Some(InlineSpan::Plain(t)) if t == "Plugin Guide"))));
    assert!(blocks.iter().any(|b| matches!(b, MarkdownBlock::Heading { level: 2, spans } if matches!(spans.first(), Some(InlineSpan::Plain(t)) if t == "Features"))));
    assert!(blocks.iter().any(|b| matches!(b, MarkdownBlock::Heading { level: 3, spans } if matches!(spans.first(), Some(InlineSpan::Plain(t)) if t == "Details"))));
    assert!(blocks.iter().any(|b| matches!(b, MarkdownBlock::BulletItem { marker, .. } if marker == "\u{2022}")));
    assert!(blocks.iter().any(|b| matches!(b, MarkdownBlock::BulletItem { marker, .. } if marker == "1.")));
    assert!(blocks.iter().any(|b| matches!(b, MarkdownBlock::Blockquote(_))));
    assert!(blocks.iter().any(|b| matches!(b, MarkdownBlock::HorizontalRule)));
    assert!(blocks.iter().any(|b| matches!(b, MarkdownBlock::CodeBlock { lines, .. } if lines.iter().any(|l| l.contains("const ok = true;")))));

    let spans = parse_inline_spans("See [Plain Title](https://malicious.invalid/x) and `code`");
    assert!(spans.iter().any(|s| matches!(s, InlineSpan::Plain(t) if t.contains("Plain Title"))));
    assert!(spans.iter().any(|s| matches!(s, InlineSpan::Code(t) if t == "code")));
    for span in &spans {
        let txt = match span {
            InlineSpan::Plain(s)
            | InlineSpan::Bold(s)
            | InlineSpan::Italic(s)
            | InlineSpan::Code(s) => s,
        };
        assert!(!txt.contains("malicious.invalid"));
        assert!(!txt.contains("https://"));
    }

    let md_host = SimulatedPhoenixHostOps::default();
    let card_any = render_markdown_card(&md_host, SAMPLE_MARKETPLACE_MARKDOWN).expect("markdown card");
    assert!(card_any.is_valid());
    let md_texts = md_host.recorded_texts();
    assert!(md_texts.iter().any(|t| t == "Plugin Guide"));
    assert!(md_texts.concat().contains("Click Safe Label"));
    assert!(!md_texts.iter().any(|t| t.contains("evil.example")));
    assert!(!md_texts.iter().any(|t| t.contains("phish")));
    md_host.release_any_element(card_any);
}

#[test]
fn marketplace_detail_renders_metadata_overflow_menu_copy_hash_and_install() {
    let _guard = GLOBAL_DETOUR_TEST_LOCK.lock();
    use parking_lot::Mutex;
    use sunrise_gpui::native_settings::{
        NativeSettingsAction, SunriseSettingsTab, active_settings_tab,
        deactivate_sunrise_settings_page, dispatch_native_settings_hit,
        last_copied_manifest_summary, populate_sunrise_native_page_div_with_host,
        register_native_settings_action_callback, reset_settings_ui_state_for_tests,
        selected_marketplace_detail_id, update_native_settings_snapshot,
    };
    use sunrise_gpui::splicer::{PHOENIX_DIV_SIZE, PhoenixHostOps, SimulatedPhoenixHostOps};

    reset_settings_ui_state_for_tests();
    block_browser();
    let sim_host = SimulatedPhoenixHostOps::default();
    open_settings_page_for_tests();
    update_native_settings_snapshot(sample_marketplace_snapshot());

    let actions: Arc<Mutex<Vec<NativeSettingsAction>>> = Arc::new(Mutex::new(Vec::new()));
    let actions_cb = actions.clone();
    register_native_settings_action_callback(move |act| {
        actions_cb.lock().push(act);
    });

    assert!(dispatch_native_settings_hit("sunrise-tab-marketplace"));
    assert_eq!(active_settings_tab(), SunriseSettingsTab::Marketplace);
    assert!(actions.lock().contains(&NativeSettingsAction::OpenMarketplace));
    assert!(dispatch_native_settings_hit("sunrise-market-submit"));

    assert!(dispatch_native_settings_hit("sunrise-market-open-owned-plugin"));
    assert_eq!(selected_marketplace_detail_id().as_deref(), Some("owned-plugin"));

    let mut page_div = [0u8; PHOENIX_DIV_SIZE];
    sim_host.gpui_div_new(&mut page_div);
    sim_host.clear_recorded_texts();
    sim_host.clear_recorded_ids();
    unsafe {
        assert!(populate_sunrise_native_page_div_with_host(
            &sim_host,
            &mut page_div,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        ));
    }
    let detail_texts = sim_host.recorded_texts();
    let detail_ids = sim_host.recorded_ids();
    assert!(detail_texts.iter().any(|t| t == "OwnedPlugin"));
    assert!(detail_texts.iter().any(|t| t == "By Tensor (Author)"));
    assert!(detail_texts.iter().any(|t| t == "Discord Server"));
    assert!(detail_texts.iter().any(|t| t == "Plugin Guide"));
    assert!(!detail_texts.iter().any(|t| t.contains("evil.example")));
    assert!(detail_ids.iter().any(|id| id == "sunrise-market-more-owned-plugin"));
    assert!(detail_ids.iter().any(|id| id == "sunrise-market-link-discord-owned-plugin"));

    assert!(dispatch_native_settings_hit("sunrise-market-more-owned-plugin"));
    sim_host.clear_recorded_ids();
    unsafe {
        assert!(populate_sunrise_native_page_div_with_host(
            &sim_host,
            &mut page_div,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        ));
    }
    let menu_ids = sim_host.recorded_ids();
    assert!(menu_ids.iter().any(|id| id == "sunrise-overflow-item-report-owned-plugin"));
    assert!(menu_ids.iter().any(|id| id == "sunrise-overflow-item-source-owned-plugin"));
    assert!(menu_ids.iter().any(|id| id == "sunrise-overflow-item-copy-owned-plugin"));

    assert!(dispatch_native_settings_hit(
        "sunrise-market-copy-hash-owned-plugin"
    ));
    let copied = last_copied_manifest_summary().expect("copied manifest summary");
    assert!(copied.contains("owned-plugin@1.4.0"));
    assert!(copied.contains("sha256:"));

    for item in ["source", "report"] {
        assert!(dispatch_native_settings_hit("sunrise-market-more-owned-plugin"));
        assert!(dispatch_native_settings_hit(&format!(
            "sunrise-overflow-item-{item}-owned-plugin"
        )));
    }

    assert!(dispatch_native_settings_hit("sunrise-market-install-owned-plugin"));
    assert!(actions.lock().iter().any(|a| {
        matches!(
            a,
            NativeSettingsAction::InstallMarketplacePlugin { plugin_id, .. }
            if plugin_id == "owned-plugin"
        )
    }));

    let cleanup = sim_host.gpui_div_into_any(&mut page_div);
    sim_host.release_any_element(cleanup);
    deactivate_sunrise_settings_page();
    reset_settings_ui_state_for_tests();
}

#[test]
fn marketplace_minimal_entry_omits_optional_links_and_supports_uninstall_and_close() {
    let _guard = GLOBAL_DETOUR_TEST_LOCK.lock();
    use parking_lot::Mutex;
    use sunrise_gpui::native_settings::{
        NativeSettingsAction, close_marketplace_detail, deactivate_sunrise_settings_page,
        dispatch_native_settings_hit, handle_settings_text_char, open_marketplace_detail,
        populate_sunrise_native_page_div_with_host, register_native_settings_action_callback,
        reset_settings_ui_state_for_tests, selected_marketplace_detail_id,
        update_native_settings_snapshot,
    };
    use sunrise_gpui::splicer::{PHOENIX_DIV_SIZE, PhoenixHostOps, SimulatedPhoenixHostOps};

    reset_settings_ui_state_for_tests();
    block_browser();
    let sim_host = SimulatedPhoenixHostOps::default();
    open_settings_page_for_tests();
    update_native_settings_snapshot(sample_marketplace_snapshot());

    let actions: Arc<Mutex<Vec<NativeSettingsAction>>> = Arc::new(Mutex::new(Vec::new()));
    let actions_cb = actions.clone();
    register_native_settings_action_callback(move |act| {
        actions_cb.lock().push(act);
    });

    assert!(dispatch_native_settings_hit("sunrise-tab-marketplace"));
    assert!(open_marketplace_detail("community-minimal"));
    assert!(dispatch_native_settings_hit("sunrise-market-more-community-minimal"));

    let mut page_div = [0u8; PHOENIX_DIV_SIZE];
    sim_host.gpui_div_new(&mut page_div);
    sim_host.clear_recorded_texts();
    sim_host.clear_recorded_ids();
    unsafe {
        assert!(populate_sunrise_native_page_div_with_host(
            &sim_host,
            &mut page_div,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        ));
    }
    let minimal_ids = sim_host.recorded_ids();
    let minimal_texts = sim_host.recorded_texts();
    assert!(!minimal_ids.iter().any(|id| id.contains("discord-community-minimal")));
    assert!(!minimal_ids.iter().any(|id| id.contains("source-community-minimal")));
    assert!(!minimal_texts.iter().any(|t| t == "Discord Server"));
    assert!(!minimal_texts.iter().any(|t| t == "View Source"));

    assert!(dispatch_native_settings_hit(
        "sunrise-market-uninstall-community-minimal"
    ));
    assert!(actions.lock().iter().any(|a| {
        matches!(
            a,
            NativeSettingsAction::UninstallMarketplacePlugin { plugin_id }
            if plugin_id == "community-minimal"
        )
    }));

    close_marketplace_detail();
    assert_eq!(selected_marketplace_detail_id(), None);
    let cleanup = sim_host.gpui_div_into_any(&mut page_div);
    sim_host.release_any_element(cleanup);
    deactivate_sunrise_settings_page();
    assert!(!handle_settings_text_char('x' as u32));
    reset_settings_ui_state_for_tests();
}

fn sample_responsive_settings_snapshot(
    pkg_installed: bool,
) -> sunrise_gpui::native_settings::NativeSettingsPageSnapshot {
    use sunrise_gpui::native_settings::{
        NativeMarketplaceEntry, NativePluginRow, NativePluginSettingItem,
        NativeSettingsPageSnapshot,
    };

    NativeSettingsPageSnapshot {
        build_version: "2.0.101989".to_owned(),
        plugins: vec![
            NativePluginRow {
                id: "alpha".to_owned(),
                name: "AlphaMod".to_owned(),
                version: "1.0.0".to_owned(),
                description: "Privacy toggle with rich settings".to_owned(),
                category: "Privacy".to_owned(),
                enabled: true,
                asks_for: Vec::new(),
                settings: vec![
                    NativePluginSettingItem {
                        key: "enabledToggle".to_owned(),
                        label: "Hide Indicator".to_owned(),
                        description: "Suppress outbound indicator".to_owned(),
                        bool_value: Some(true),
                        ..Default::default()
                    },
                    NativePluginSettingItem {
                        key: "anchor".to_owned(),
                        label: "Button Position".to_owned(),
                        description: "Where to anchor icon".to_owned(),
                        select_options: vec![
                            ("right".to_owned(), "Right of Gift".to_owned()),
                            ("left".to_owned(), "Left of Gift".to_owned()),
                        ],
                        selected_value: "right".to_owned(),
                        ..Default::default()
                    },
                    NativePluginSettingItem {
                        key: "delayMs".to_owned(),
                        label: "Delay".to_owned(),
                        description: "Debounce interval".to_owned(),
                        slider: Some((200.0, 0.0, 1000.0, 50.0)),
                        ..Default::default()
                    },
                ],
            },
            NativePluginRow {
                id: "beta".to_owned(),
                name: "BetaUtil".to_owned(),
                version: "0.5.0".to_owned(),
                description: "Disabled helper".to_owned(),
                category: "Utility".to_owned(),
                enabled: false,
                asks_for: Vec::new(),
                settings: Vec::new(),
            },
        ],
        marketplace: vec![NativeMarketplaceEntry {
            id: "pkg-a".to_owned(),
            name: "PkgAlpha".to_owned(),
            version: "1.2.0".to_owned(),
            new_version: None,
            description: "One-click verified plugin".to_owned(),
            readme_markdown: "# PkgAlpha\nReady.".to_owned(),
            category: "Privacy".to_owned(),
            authors: Vec::new(),
            discord_server: None,
            permissions: vec!["ui.chatbar".to_owned()],
            new_hosts: Vec::new(),
            sha256: "abcdef0123456789".to_owned(),
            source_path: String::new(),
            released_at: String::new(),
            installed: pkg_installed,
        }],
        ..Default::default()
    }
}

fn render_native_settings_page(
    sim_host: &SimulatedPhoenixHostOps,
    div_buf: &mut [u8; sunrise_gpui::splicer::PHOENIX_DIV_SIZE],
) -> (Vec<String>, Vec<String>) {
    sim_host.clear_recorded_texts();
    sim_host.clear_recorded_ids();
    assert!(unsafe {
        sunrise_gpui::native_settings::populate_sunrise_native_page_div_with_host(
            sim_host,
            div_buf,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    });
    (sim_host.recorded_texts(), sim_host.recorded_ids())
}

#[test]
fn settings_responsive_grid_columns_and_panel_width_neutralization() {
    let _guard = GLOBAL_DETOUR_TEST_LOCK.lock();
    use std::ffi::c_void;
    use std::sync::atomic::Ordering;
    use sunrise_gpui::dom_mutations::{
        INTERACTIVITY_ELEMENT_ID_OFFSET, clear_div_layout_core_orig_ptr,
        install_div_layout_core_orig_ptr, sunrise_div_layout_core_detour,
    };
    use sunrise_gpui::native_settings::{
        current_settings_grid_columns, deactivate_sunrise_settings_page,
        record_live_settings_pane_width, reset_settings_ui_state_for_tests,
        responsive_grid_columns, sunrise_us_pane_dispatch_detour,
    };
    use sunrise_gpui::prepaint::clear_committed_hitboxes;
    use sunrise_gpui::scope_tree::{PHOENIX_ELEMENT_ID_TAG_NAME, PHOENIX_SHARED_STRING_STATIC_FLAG};
    use sunrise_gpui::seams::{
        SeamCoordinator, global_seam_coordinator, register_global_seam_coordinator,
    };
    use sunrise_gpui::splicer::{
        ALIGN_ITEMS_STRETCH, PHOENIX_DIV_SIZE, STYLE_ALIGN_ITEMS_OFFSET,
        STYLE_MAX_WIDTH_OFFSET, STYLE_PADDING_OFFSET, STYLE_WIDTH_OFFSET, SimulatedPhoenixHostOps,
        VNodeMaterializer, global_materializer, register_global_materializer,
    };

    reset_settings_ui_state_for_tests();
    clear_committed_hitboxes();

    assert_eq!(responsive_grid_columns(560.0), 1);
    assert_eq!(responsive_grid_columns(900.0), 2);
    assert_eq!(responsive_grid_columns(1400.0), 3);
    record_live_settings_pane_width(1360.0);
    assert_eq!(current_settings_grid_columns(), 3);
    record_live_settings_pane_width(920.0);
    assert_eq!(current_settings_grid_columns(), 2);

    let seams = global_seam_coordinator().unwrap_or_else(|| {
        let s = Arc::new(SeamCoordinator::from_locators(&LocatorTable::default()));
        register_global_seam_coordinator(s.clone());
        s
    });
    let sim_host = Arc::new(SimulatedPhoenixHostOps::default());
    let local_mat = Arc::new(VNodeMaterializer::new(
        sim_host.clone(),
        seams.style_patcher.read().clone(),
    ));
    register_global_materializer(local_mat.clone());
    let active_mat = global_materializer().expect("materializer");

    unsafe extern "C" fn mock_div_core(_w: *mut c_void, _a: *const c_void, _ctx: *mut u8) -> u64 {
        11
    }

    open_settings_page_for_tests();
    install_div_layout_core_orig_ptr(mock_div_core as *mut c_void);

    let frame_calls_before = TEST_SETTINGS_US_FRAME_CALLS.load(Ordering::Acquire);
    let dispatched = unsafe {
        sunrise_us_pane_dispatch_detour(
            std::ptr::null(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
        )
    };
    assert_eq!(dispatched as usize, TEST_SETTINGS_V_FLEX_PTR);
    assert_eq!(
        TEST_SETTINGS_US_FRAME_CALLS.load(Ordering::Acquire),
        frame_calls_before
    );

    let check_neutralized = |elem_id: &str, expect_neutralized: bool| {
        let mut d = [0u8; PHOENIX_DIV_SIZE];
        active_mat.host().gpui_div_new(&mut d);
        let inter_ptr = unsafe { *(d.as_ptr().add(8) as *const *mut u8) };
        unsafe {
            let eid = inter_ptr.add(INTERACTIVITY_ELEMENT_ID_OFFSET);
            *eid = PHOENIX_ELEMENT_ID_TAG_NAME;
            *eid.add(8) = PHOENIX_SHARED_STRING_STATIC_FLAG;
            *(eid.add(16) as *mut usize) = elem_id.as_ptr() as usize;
            *(eid.add(24) as *mut usize) = elem_id.len();
        }
        let mut ctx = [0usize; 6];
        ctx[0] = d.as_mut_ptr() as usize;
        ctx[1] = unsafe { d.as_mut_ptr().add(0x40) as usize };
        let _ = unsafe {
            sunrise_div_layout_core_detour(
                std::ptr::null_mut(),
                std::ptr::null(),
                ctx.as_mut_ptr() as *mut u8,
            )
        };
        let sp = unsafe {
            *(inter_ptr.add(active_mat.host().interactivity_style_ptr_offset()) as *const *const u8)
        };
        let w = unsafe { *(sp.add(STYLE_WIDTH_OFFSET) as *const u64) };
        let max_w = unsafe { *(sp.add(STYLE_MAX_WIDTH_OFFSET) as *const u64) };
        let pad_t = unsafe { *(sp.add(STYLE_PADDING_OFFSET) as *const u64) };
        let align = unsafe { *sp.add(STYLE_ALIGN_ITEMS_OFFSET) };
        if expect_neutralized {
            assert_eq!(w, 0x3F80_0000_0000_0002u64);
            assert_eq!(max_w, 0x3F80_0000_0000_0002u64);
            assert_eq!(pad_t, encode_gpui_length(LengthValue::Px(0.0)));
            assert_eq!(align, ALIGN_ITEMS_STRETCH);
        } else {
            assert_ne!(max_w, 0x3F80_0000_0000_0002u64);
        }
        let any = active_mat.host().gpui_div_into_any(&mut d);
        active_mat.release_element(any);
    };
    check_neutralized("us-panel-room", true);
    check_neutralized("user-settings-content-anchor", true);
    check_neutralized("us-page", true);
    check_neutralized("control", false);

    clear_div_layout_core_orig_ptr();
    deactivate_sunrise_settings_page();
    reset_settings_ui_state_for_tests();
    clear_committed_hitboxes();
}

#[test]
fn settings_hitbox_z_order_prioritizes_dropdown_over_modal_and_cards() {
    let _guard = GLOBAL_DETOUR_TEST_LOCK.lock();
    use sunrise_gpui::native_settings::deactivate_sunrise_settings_page;
    use sunrise_gpui::prepaint::{
        clear_committed_hitboxes, hit_test_native_clickable, on_prepaint_frame_committed,
        record_native_hitbox_for_frame,
    };

    open_settings_page_for_tests();
    clear_committed_hitboxes();
    record_native_hitbox_for_frame(
        "sunrise-market-open-card",
        ClipRectF::new(100.0, 100.0, 500.0, 300.0),
    );
    record_native_hitbox_for_frame(
        "sunrise-plugin-toggle-card",
        ClipRectF::new(100.0, 100.0, 500.0, 300.0),
    );
    record_native_hitbox_for_frame(
        "sunrise-modal-scrim",
        ClipRectF::new(100.0, 100.0, 500.0, 300.0),
    );
    record_native_hitbox_for_frame(
        "sunrise-modal-close",
        ClipRectF::new(100.0, 100.0, 500.0, 300.0),
    );
    record_native_hitbox_for_frame(
        "sunrise-dropdown-item-enabled",
        ClipRectF::new(100.0, 100.0, 500.0, 300.0),
    );
    on_prepaint_frame_committed();
    assert_eq!(
        hit_test_native_clickable(250.0, 200.0).as_deref(),
        Some("sunrise-dropdown-item-enabled")
    );
    deactivate_sunrise_settings_page();
    clear_committed_hitboxes();
}

#[test]
fn settings_filter_dropdown_filters_enabled_plugins_and_closes_on_escape() {
    let _guard = GLOBAL_DETOUR_TEST_LOCK.lock();
    use parking_lot::Mutex;
    use sunrise_gpui::native_settings::{
        PluginFilterMode, active_filter_mode, deactivate_sunrise_settings_page,
        dispatch_native_settings_hit, is_filter_dropdown_open, is_sunrise_settings_page_active,
        open_select_id, reset_settings_ui_state_for_tests, update_native_settings_snapshot,
    };
    use sunrise_gpui::splicer::{PHOENIX_DIV_SIZE, PhoenixHostOps, SimulatedPhoenixHostOps};
    use sunrise_gpui::wndproc::{
        InputRouter, intercept_queued_message_with_mods, register_global_input_router,
    };
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;
    use windows::Win32::UI::WindowsAndMessaging::{MSG, WM_KEYDOWN};

    reset_settings_ui_state_for_tests();
    open_settings_page_for_tests();
    update_native_settings_snapshot(sample_responsive_settings_snapshot(false));

    let sim_host = SimulatedPhoenixHostOps::default();
    let mut page_div = [0u8; PHOENIX_DIV_SIZE];
    sim_host.gpui_div_new(&mut page_div);

    assert!(!is_filter_dropdown_open());
    assert_eq!(open_select_id(), None);
    assert!(dispatch_native_settings_hit("sunrise-filter-dropdown-trigger"));
    assert!(is_filter_dropdown_open());
    assert_eq!(open_select_id().as_deref(), Some("filter-mode"));
    let (_, dd_ids) = render_native_settings_page(&sim_host, &mut page_div);
    assert!(
        dd_ids
            .iter()
            .any(|id| id == "sunrise-select-list-sunrise-filter-dropdown-trigger")
    );
    assert!(dd_ids.iter().any(|id| id == "sunrise-dropdown-item-all"));
    assert!(dd_ids.iter().any(|id| id == "sunrise-dropdown-item-enabled"));
    assert!(dd_ids.iter().any(|id| id == "sunrise-dropdown-item-disabled"));
    assert!(dd_ids.iter().any(|id| id == "sunrise-dropdown-scrim"));

    assert!(dispatch_native_settings_hit("sunrise-dropdown-item-enabled"));
    assert!(!is_filter_dropdown_open());
    assert_eq!(active_filter_mode(), PluginFilterMode::Enabled);
    let (enabled_texts, _) = render_native_settings_page(&sim_host, &mut page_div);
    assert!(enabled_texts.iter().any(|t| t == "AlphaMod"));
    assert!(!enabled_texts.iter().any(|t| t == "BetaUtil"));

    let router = sunrise_gpui::wndproc::global_input_router().unwrap_or_else(|| {
        let r = Arc::new(Mutex::new(InputRouter::new()));
        register_global_input_router(r.clone());
        r
    });
    router.lock().reset();

    assert!(dispatch_native_settings_hit("sunrise-filter-dropdown-trigger"));
    assert!(is_filter_dropdown_open());
    let mut esc_dd = MSG {
        message: WM_KEYDOWN,
        wParam: WPARAM(VK_ESCAPE.0 as usize),
        lParam: LPARAM(0),
        ..Default::default()
    };
    assert!(intercept_queued_message_with_mods(&mut esc_dd, false, false, false));
    assert!(!is_filter_dropdown_open());
    assert!(is_sunrise_settings_page_active());

    let cleanup = sim_host.gpui_div_into_any(&mut page_div);
    sim_host.release_any_element(cleanup);
    deactivate_sunrise_settings_page();
    reset_settings_ui_state_for_tests();
}

#[test]
fn a_plugin_that_connects_to_new_servers_asks_first() {
    let _guard = GLOBAL_DETOUR_TEST_LOCK.lock();
    use parking_lot::Mutex;
    use sunrise_gpui::native_settings::{
        NativeSettingsAction, active_modal_id, deactivate_sunrise_settings_page,
        dismiss_active_settings_overlay_on_escape, dispatch_native_settings_hit,
        finish_marketplace_install, marketplace_install_progress,
        register_native_settings_action_callback, reset_settings_ui_state_for_tests,
        update_native_settings_snapshot,
    };
    use sunrise_gpui::splicer::{PHOENIX_DIV_SIZE, PhoenixHostOps, SimulatedPhoenixHostOps};

    reset_settings_ui_state_for_tests();
    open_settings_page_for_tests();
    let show = |installed, hosts: &[&str]| {
        let mut snapshot = sample_responsive_settings_snapshot(installed);
        let entry = snapshot.marketplace.iter_mut().find(|entry| entry.id == "pkg-a").unwrap();
        entry.new_version = installed.then(|| "2.0.0".to_owned());
        entry.new_hosts = hosts.iter().map(|host| (*host).to_owned()).collect();
        update_native_settings_snapshot(snapshot);
    };
    let installs: Arc<Mutex<Vec<Vec<String>>>> = Arc::default();
    let seen = installs.clone();
    register_native_settings_action_callback(move |action| {
        if let NativeSettingsAction::InstallMarketplacePlugin { hosts, .. } = action {
            seen.lock().push(hosts);
        }
    });
    let sim_host = SimulatedPhoenixHostOps::default();
    let mut page_div = [0u8; PHOENIX_DIV_SIZE];
    sim_host.gpui_div_new(&mut page_div);

    assert!(dispatch_native_settings_hit("sunrise-tab-marketplace"));
    show(false, &["one.example.com", "two.example.com"]);
    for no in ["sunrise-modal-cancel", "sunrise-modal-close", "Escape"] {
        assert!(dispatch_native_settings_hit("sunrise-market-install-pkg-a"));
        assert_eq!(active_modal_id().as_deref(), Some("plugin-install:pkg-a"));
        assert!(if no == "Escape" {
            dismiss_active_settings_overlay_on_escape()
        } else {
            dispatch_native_settings_hit(no)
        });
        assert_eq!(active_modal_id(), None, "{no}");
    }
    assert!(!dispatch_native_settings_hit("sunrise-modal-install"));
    assert!(marketplace_install_progress("pkg-a").is_none());
    assert!(installs.lock().is_empty());

    assert!(dispatch_native_settings_hit("sunrise-market-install-pkg-a"));
    let (texts, _) = render_native_settings_page(&sim_host, &mut page_div);
    for shown in ["It can connect to:", "one.example.com", "two.example.com"] {
        assert!(texts.iter().any(|text| text == shown), "{shown} is missing");
    }
    show(false, &["three.example.com"]);
    assert!(dispatch_native_settings_hit("sunrise-modal-install"));
    assert_eq!(active_modal_id(), None);
    assert!(marketplace_install_progress("pkg-a").is_some());
    assert_eq!(*installs.lock(), [["one.example.com", "two.example.com"]]);
    finish_marketplace_install("pkg-a", None);

    show(true, &["two.example.com"]);
    assert!(dispatch_native_settings_hit("sunrise-market-install-pkg-a"));
    let (texts, _) = render_native_settings_page(&sim_host, &mut page_div);
    assert!(texts.iter().any(|text| text == "The new version can also connect to:"));
    assert!(dispatch_native_settings_hit("sunrise-modal-close"));

    show(true, &[]);
    assert!(dispatch_native_settings_hit("sunrise-market-install-pkg-a"));
    assert_eq!(active_modal_id(), None);
    assert_eq!(installs.lock().len(), 2);
    finish_marketplace_install("pkg-a", None);

    let cleanup = sim_host.gpui_div_into_any(&mut page_div);
    sim_host.release_any_element(cleanup);
    deactivate_sunrise_settings_page();
    reset_settings_ui_state_for_tests();
}

#[test]
fn marketplace_card_install_progress_morphs_to_gear_toggle_and_handles_errors() {
    let _guard = GLOBAL_DETOUR_TEST_LOCK.lock();
    use parking_lot::Mutex;
    use sunrise_gpui::native_settings::{
        NativeSettingsAction, deactivate_sunrise_settings_page, dispatch_native_settings_hit,
        finish_marketplace_install, is_settings_animation_active, marketplace_install_progress,
        register_native_settings_action_callback, reset_settings_ui_state_for_tests,
        tick_settings_animations_dt, update_native_settings_snapshot,
    };
    use sunrise_gpui::splicer::{PHOENIX_DIV_SIZE, PhoenixHostOps, SimulatedPhoenixHostOps};

    reset_settings_ui_state_for_tests();
    open_settings_page_for_tests();
    update_native_settings_snapshot(sample_responsive_settings_snapshot(false));

    let actions: Arc<Mutex<Vec<NativeSettingsAction>>> = Arc::new(Mutex::new(Vec::new()));
    let actions_cb = actions.clone();
    register_native_settings_action_callback(move |act| {
        actions_cb.lock().push(act);
    });

    let sim_host = SimulatedPhoenixHostOps::default();
    let mut page_div = [0u8; PHOENIX_DIV_SIZE];
    sim_host.gpui_div_new(&mut page_div);

    assert!(dispatch_native_settings_hit("sunrise-tab-marketplace"));
    assert!(dispatch_native_settings_hit("sunrise-market-install-pkg-a"));
    assert!(marketplace_install_progress("pkg-a").is_some());
    assert!(is_settings_animation_active());
    let (prog_texts, prog_ids) = render_native_settings_page(&sim_host, &mut page_div);
    assert!(prog_texts.iter().any(|t| t.starts_with("Installing ")));
    assert!(!prog_texts.iter().any(|t| t.contains("Installing pkg-a")));
    assert!(!prog_ids.iter().any(|id| id == "sunrise-market-uninstall-pkg-a"));

    update_native_settings_snapshot(sample_responsive_settings_snapshot(true));
    finish_marketplace_install("pkg-a", None);
    let mut steps = 0usize;
    while tick_settings_animations_dt(1.0 / 60.0) && steps < 120 {
        steps += 1;
    }
    assert!(marketplace_install_progress("pkg-a").is_none());
    assert!(!is_settings_animation_active());
    let (_, morphed_ids) = render_native_settings_page(&sim_host, &mut page_div);
    assert!(morphed_ids.iter().any(|id| id == "sunrise-market-gear-pkg-a"));
    assert!(morphed_ids.iter().any(|id| id == "sunrise-plugin-toggle-pkg-a"));
    assert!(!morphed_ids.iter().any(|id| id == "sunrise-market-install-pkg-a"));

    assert!(dispatch_native_settings_hit("sunrise-market-more-pkg-a"));
    let (_, ov_ids) = render_native_settings_page(&sim_host, &mut page_div);
    assert!(ov_ids.iter().any(|id| id == "sunrise-overflow-item-uninstall-pkg-a"));
    assert!(dispatch_native_settings_hit("sunrise-overflow-item-uninstall-pkg-a"));
    assert!(actions.lock().iter().any(|a| {
        matches!(a, NativeSettingsAction::UninstallMarketplacePlugin { plugin_id } if plugin_id == "pkg-a")
    }));

    update_native_settings_snapshot(sample_responsive_settings_snapshot(false));
    assert!(dispatch_native_settings_hit("sunrise-market-install-pkg-a"));
    assert!(marketplace_install_progress("pkg-a").is_some());
    assert!(dispatch_native_settings_hit("sunrise-market-install-pkg-b"));
    finish_marketplace_install("pkg-a", Some("SHA-256 verification failed".to_owned()));
    assert!(marketplace_install_progress("pkg-a").is_none());
    assert!(marketplace_install_progress("pkg-b").is_some());
    finish_marketplace_install("pkg-b", None);
    let (err_texts, err_ids) = render_native_settings_page(&sim_host, &mut page_div);
    assert!(err_texts.iter().any(|t| t == "SHA-256 verification failed"));
    assert!(err_ids.iter().any(|id| id == "sunrise-error-dismiss"));
    assert!(dispatch_native_settings_hit("sunrise-error-dismiss"));

    let cleanup = sim_host.gpui_div_into_any(&mut page_div);
    sim_host.release_any_element(cleanup);
    deactivate_sunrise_settings_page();
    reset_settings_ui_state_for_tests();
}

#[test]
fn plugin_settings_modal_select_slider_reset_and_layered_escape() {
    let _guard = GLOBAL_DETOUR_TEST_LOCK.lock();
    use parking_lot::Mutex;
    use sunrise_gpui::interaction::{begin_slider_drag_at, end_active_slider_drag};
    use sunrise_gpui::native_settings::{
        NativeSettingsAction, active_modal_id, active_plugin_settings_modal_id,
        deactivate_sunrise_settings_page, dispatch_native_settings_hit,
        is_sunrise_settings_page_active, open_select_id, register_native_settings_action_callback,
        reset_settings_ui_state_for_tests, update_native_settings_snapshot,
    };
    use sunrise_gpui::splicer::{PHOENIX_DIV_SIZE, PhoenixHostOps, SimulatedPhoenixHostOps};
    use sunrise_gpui::wndproc::{
        InputRouter, intercept_queued_message_with_mods, register_global_input_router,
    };
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;
    use windows::Win32::UI::WindowsAndMessaging::{MSG, WM_KEYDOWN};

    reset_settings_ui_state_for_tests();
    open_settings_page_for_tests();
    update_native_settings_snapshot(sample_responsive_settings_snapshot(false));

    let actions: Arc<Mutex<Vec<NativeSettingsAction>>> = Arc::new(Mutex::new(Vec::new()));
    let actions_cb = actions.clone();
    register_native_settings_action_callback(move |act| {
        actions_cb.lock().push(act);
    });

    let router = sunrise_gpui::wndproc::global_input_router().unwrap_or_else(|| {
        let r = Arc::new(Mutex::new(InputRouter::new()));
        register_global_input_router(r.clone());
        r
    });
    router.lock().reset();

    let sim_host = SimulatedPhoenixHostOps::default();
    let mut page_div = [0u8; PHOENIX_DIV_SIZE];
    sim_host.gpui_div_new(&mut page_div);

    assert!(dispatch_native_settings_hit("sunrise-tab-plugins"));
    assert!(dispatch_native_settings_hit("sunrise-plugin-gear-alpha"));
    assert_eq!(active_plugin_settings_modal_id().as_deref(), Some("alpha"));
    assert_eq!(active_modal_id().as_deref(), Some("plugin-settings:alpha"));
    let (modal_texts, modal_ids) = render_native_settings_page(&sim_host, &mut page_div);
    assert!(modal_texts.iter().any(|t| t == "AlphaMod Settings"));
    assert!(modal_ids.iter().any(|id| id == "sunrise-modal-scrim"));
    assert!(modal_ids.iter().any(|id| id == "sunrise-modal-card"));
    assert!(modal_ids.iter().any(|id| id == "sunrise-modal-close"));
    assert!(modal_ids.iter().any(|id| id == "sunrise-modal-done"));
    assert!(modal_ids.iter().any(|id| id == "sunrise-modal-select-trigger-alpha__anchor"));

    assert!(dispatch_native_settings_hit("sunrise-modal-select-trigger-alpha__anchor"));
    assert_eq!(open_select_id().as_deref(), Some("alpha__anchor"));
    let (_, sel_ids) = render_native_settings_page(&sim_host, &mut page_div);
    assert!(sel_ids.iter().any(|id| id == "sunrise-modal-select-opt-alpha__anchor__left"));
    assert!(dispatch_native_settings_hit("sunrise-modal-select-opt-alpha__anchor__left"));
    assert_eq!(open_select_id(), None);
    assert!(actions.lock().iter().any(|a| {
        matches!(
            a,
            NativeSettingsAction::UpdatePluginSetting { plugin_id, key, value_json }
            if plugin_id == "alpha" && key == "anchor" && value_json == "\"left\""
        )
    }));

    assert!(begin_slider_drag_at(
        "sunrise-modal-slider-track-alpha__delayMs",
        ClipRectF::new(100.0, 300.0, 300.0, 316.0),
        153.0,
    ));
    assert!(end_active_slider_drag());
    assert!(actions.lock().iter().any(|a| {
        matches!(
            a,
            NativeSettingsAction::UpdatePluginSetting { plugin_id, key, value_json }
            if plugin_id == "alpha" && key == "delayMs" && value_json == "250"
        )
    }));

    assert!(dispatch_native_settings_hit("sunrise-modal-reset-alpha"));
    assert!(actions.lock().iter().any(|a| {
        matches!(a, NativeSettingsAction::ResetPluginSettings { plugin_id } if plugin_id == "alpha")
    }));

    assert!(dispatch_native_settings_hit("sunrise-modal-select-trigger-alpha__anchor"));
    let mut esc_sel = MSG {
        message: WM_KEYDOWN,
        wParam: WPARAM(VK_ESCAPE.0 as usize),
        lParam: LPARAM(0),
        ..Default::default()
    };
    assert!(intercept_queued_message_with_mods(&mut esc_sel, false, false, false));
    assert_eq!(open_select_id(), None);
    assert_eq!(active_modal_id().as_deref(), Some("plugin-settings:alpha"));

    let mut esc_mod = MSG {
        message: WM_KEYDOWN,
        wParam: WPARAM(VK_ESCAPE.0 as usize),
        lParam: LPARAM(0),
        ..Default::default()
    };
    assert!(intercept_queued_message_with_mods(&mut esc_mod, false, false, false));
    assert_eq!(active_modal_id(), None);
    assert!(is_sunrise_settings_page_active());

    let cleanup = sim_host.gpui_div_into_any(&mut page_div);
    sim_host.release_any_element(cleanup);
    deactivate_sunrise_settings_page();
    reset_settings_ui_state_for_tests();
}

#[test]
fn sdk_custom_modal_renders_widgets_and_emits_on_close_when_cleared() {
    let _guard = GLOBAL_DETOUR_TEST_LOCK.lock();
    use parking_lot::Mutex;
    use sunrise_abi::{ModalSize, ModalSpec, SlotCommitSink, StyleProps, UiNode, WidgetType};
    use sunrise_gpui::native_settings::{
        NativeSettingsAction, active_custom_modal_id, active_modal_id,
        deactivate_sunrise_settings_page, register_native_settings_action_callback,
        reset_settings_ui_state_for_tests, update_native_settings_snapshot,
    };
    use sunrise_gpui::splicer::{PHOENIX_DIV_SIZE, PhoenixHostOps, SimulatedPhoenixHostOps};

    reset_settings_ui_state_for_tests();
    open_settings_page_for_tests();
    update_native_settings_snapshot(sample_responsive_settings_snapshot(false));

    let actions: Arc<Mutex<Vec<NativeSettingsAction>>> = Arc::new(Mutex::new(Vec::new()));
    let actions_cb = actions.clone();
    register_native_settings_action_callback(move |act| {
        actions_cb.lock().push(act);
    });

    let sim_host = Arc::new(SimulatedPhoenixHostOps::default());
    let mut page_div = [0u8; PHOENIX_DIV_SIZE];
    sim_host.gpui_div_new(&mut page_div);

    let subsystem = GpuiSubsystem::new(LocatorTable::default(), Some(sim_host.clone()));
    let custom_spec = ModalSpec {
        plugin_id: "sdk-demo".to_owned(),
        modal_id: "demo-wizard".to_owned(),
        title: "SDK Custom Modal".to_owned(),
        subtitle: Some("Built with ctx.gui.openModal".to_owned()),
        size: ModalSize::Medium,
        body_nodes: vec![
            UiNode {
                id: 1,
                widget_type: WidgetType::Column,
                style: StyleProps::default(),
                classes: Vec::new(),
                children: vec![2, 3, 4, 5],
                on_click: None,
                on_change: None,
                ..Default::default()
            },
            UiNode {
                id: 2,
                widget_type: WidgetType::Toggle(true),
                style: StyleProps::default(),
                classes: Vec::new(),
                children: Vec::new(),
                on_click: None,
                on_change: None,
                ..Default::default()
            },
            UiNode {
                id: 3,
                widget_type: WidgetType::Select {
                    selected: "compact".to_owned(),
                    options: vec![("compact".to_owned(), "Compact".to_owned())],
                },
                style: StyleProps::default(),
                classes: Vec::new(),
                children: Vec::new(),
                on_click: None,
                on_change: None,
                ..Default::default()
            },
            UiNode {
                id: 4,
                widget_type: WidgetType::Slider {
                    value: 0.75,
                    min: 0.0,
                    max: 1.0,
                    step: 0.05,
                },
                style: StyleProps::default(),
                classes: Vec::new(),
                children: Vec::new(),
                on_click: None,
                on_change: None,
                ..Default::default()
            },
            UiNode {
                id: 5,
                widget_type: WidgetType::CodeBlock {
                    language: "js".to_owned(),
                    code: "const ok = true;".to_owned(),
                },
                style: StyleProps::default(),
                classes: Vec::new(),
                children: Vec::new(),
                on_click: None,
                on_change: None,
                ..Default::default()
            },
        ],
        body_root: Some(1),
        footer_nodes: vec![UiNode {
            id: 10,
            widget_type: WidgetType::Button {
                label: "Apply".to_owned(),
                variant: "primary".to_owned(),
                disabled: false,
            },
            style: StyleProps::default(),
            classes: Vec::new(),
            children: Vec::new(),
            on_click: Some(77),
            on_change: None,
            ..Default::default()
        }],
        footer_root: Some(10),
        on_close: Some(99),
    };
    subsystem.open_modal(custom_spec).expect("open_modal");
    assert_eq!(active_custom_modal_id().as_deref(), Some("demo-wizard"));
    assert_eq!(active_modal_id().as_deref(), Some("demo-wizard"));
    let (sdk_texts, sdk_ids) = render_native_settings_page(&sim_host, &mut page_div);
    assert!(sdk_texts.iter().any(|t| t == "SDK Custom Modal"));
    assert!(sdk_texts.iter().any(|t| t == "Compact"));
    assert!(sdk_texts.iter().any(|t| t == "const ok = true;"));
    assert!(sdk_texts.iter().any(|t| t == "Apply"));
    assert!(sdk_ids.iter().any(|id| id == "sunrise-modal-card"));

    subsystem.clear_plugin_modals("sdk-demo").expect("clear_plugin_modals");
    assert_eq!(active_custom_modal_id(), None);
    assert!(actions.lock().iter().any(|a| {
        matches!(
            a,
            NativeSettingsAction::CloseCustomModal { modal_id, on_close: Some(99), .. }
            if modal_id == "demo-wizard"
        )
    }));

    let cleanup = sim_host.gpui_div_into_any(&mut page_div);
    sim_host.release_any_element(cleanup);
    deactivate_sunrise_settings_page();
    reset_settings_ui_state_for_tests();
}

#[test]
fn custom_modal_enforces_ownership_and_renders_plugin_attribution() {
    let _guard = GLOBAL_DETOUR_TEST_LOCK.lock();
    use parking_lot::Mutex;
    use sunrise_abi::{ModalSize, ModalSpec, SlotCommitSink};
    use sunrise_gpui::native_settings::{
        NativePluginRow, NativeSettingsAction, NativeSettingsPageSnapshot, active_custom_modal_id,
        active_plugin_settings_modal_id, deactivate_sunrise_settings_page,
        open_plugin_settings_modal, register_native_settings_action_callback,
        reset_settings_ui_state_for_tests, update_native_settings_snapshot,
    };
    use sunrise_gpui::splicer::{PHOENIX_DIV_SIZE, PhoenixHostOps, SimulatedPhoenixHostOps};

    reset_settings_ui_state_for_tests();
    open_settings_page_for_tests();
    update_native_settings_snapshot(NativeSettingsPageSnapshot {
        plugins: vec![NativePluginRow {
            id: "plugin-alpha".to_owned(),
            name: "Alpha Plugin".to_owned(),
            enabled: true,
            ..Default::default()
        }],
        ..Default::default()
    });

    let actions: Arc<Mutex<Vec<NativeSettingsAction>>> = Arc::new(Mutex::new(Vec::new()));
    let actions_cb = actions.clone();
    register_native_settings_action_callback(move |act| {
        actions_cb.lock().push(act);
    });

    let sim_host = Arc::new(SimulatedPhoenixHostOps::default());
    let mut page_div = [0u8; PHOENIX_DIV_SIZE];
    sim_host.gpui_div_new(&mut page_div);
    let subsystem = GpuiSubsystem::new(LocatorTable::default(), Some(sim_host.clone()));

    let make_modal = |plugin_id: &str, modal_id: &str, title: &str, on_close: Option<u32>| ModalSpec {
        plugin_id: plugin_id.to_owned(),
        modal_id: modal_id.to_owned(),
        title: title.to_owned(),
        subtitle: None,
        size: ModalSize::Medium,
        body_nodes: Vec::new(),
        body_root: None,
        footer_nodes: Vec::new(),
        footer_root: None,
        on_close,
    };

    // Plugin A opens its modal and receives host-controlled display-name attribution.
    subsystem
        .open_modal(make_modal("plugin-alpha", "alpha-modal", "Discord Security Alert", Some(101)))
        .expect("plugin-alpha open_modal");
    assert_eq!(active_custom_modal_id().as_deref(), Some("alpha-modal"));
    let (texts, ids) = render_native_settings_page(&sim_host, &mut page_div);
    assert!(
        ids.iter().any(|id| id == "sunrise-modal-plugin-attribution"),
        "expected attribution element id, got {ids:?}"
    );
    assert!(
        texts.iter().any(|t| t == "Plugin: Alpha Plugin"),
        "expected display-name attribution, got {texts:?}"
    );

    // Plugin B cannot replace Plugin A's modal and must not trigger Plugin A's on_close.
    let err = subsystem
        .open_modal(make_modal("plugin-beta", "beta-modal", "Hijack", Some(202)))
        .expect_err("plugin-beta must be rejected while plugin-alpha owns the modal");
    assert!(matches!(err, sunrise_abi::BridgeError::PermissionDenied(_)));
    assert_eq!(active_custom_modal_id().as_deref(), Some("alpha-modal"));
    assert!(
        !actions.lock().iter().any(|a| matches!(a, NativeSettingsAction::CloseCustomModal { .. })),
        "rejected open_modal must not notify plugin-alpha closed"
    );

    // Plugin A can still refresh its own modal in place without firing on_close.
    subsystem
        .open_modal(make_modal("plugin-alpha", "alpha-modal", "Updated Title", Some(101)))
        .expect("same-plugin modal refresh should succeed");
    assert_eq!(active_custom_modal_id().as_deref(), Some("alpha-modal"));
    assert!(!actions.lock().iter().any(|a| matches!(a, NativeSettingsAction::CloseCustomModal { .. })));

    // Clearing Plugin A frees the slot; an unknown plugin falls back to spec.plugin_id attribution.
    subsystem.clear_plugin_modals("plugin-alpha").expect("clear plugin-alpha");
    assert_eq!(active_custom_modal_id(), None);
    subsystem
        .open_modal(make_modal("unlisted-plugin", "u-modal", "Custom", None))
        .expect("unlisted-plugin open_modal");
    let (fallback_texts, _) = render_native_settings_page(&sim_host, &mut page_div);
    assert!(
        fallback_texts.iter().any(|t| t == "Plugin: unlisted-plugin"),
        "expected plugin_id fallback attribution, got {fallback_texts:?}"
    );

    // While Sunrise's own plugin settings modal is open, no other plugin can replace it.
    assert!(open_plugin_settings_modal("plugin-alpha"));
    assert_eq!(active_plugin_settings_modal_id().as_deref(), Some("plugin-alpha"));
    let err = subsystem
        .open_modal(make_modal("plugin-beta", "beta-modal", "Hijack Settings", None))
        .expect_err("plugin must be rejected while Sunrise settings dialog is open");
    assert!(matches!(err, sunrise_abi::BridgeError::PermissionDenied(_)));
    assert_eq!(active_plugin_settings_modal_id().as_deref(), Some("plugin-alpha"));
    assert_eq!(active_custom_modal_id(), None);
    subsystem
        .open_modal(make_modal("plugin-alpha", "alpha-run", "Run", None))
        .expect("plugin-alpha open_modal over its own settings dialog");
    assert_eq!(active_custom_modal_id().as_deref(), Some("alpha-run"));
    assert_eq!(active_plugin_settings_modal_id(), None);

    let cleanup = sim_host.gpui_div_into_any(&mut page_div);
    sim_host.release_any_element(cleanup);
    deactivate_sunrise_settings_page();
    reset_settings_ui_state_for_tests();
}

#[test]
fn tier_a_native_components_and_div_fallback_zero_leak() {
    use std::ffi::c_void;
    use sunrise_gpui::splicer::{PHOENIX_DIV_CHILDREN_DEFAULT_OFFSET, SimulatedPhoenixHostOps};
    use sunrise_gpui::ui_kit::{
        SwitchStyleMode, checkbox, col, materialize_retained_node, radio, switch,
    };

    let patcher = StyleRefinementPatcher::canonical();
    let tokens = ManaThemeTokens::default();
    let dummy_win = 0x100000usize as *mut c_void;
    let dummy_app = 0x200000usize as *mut c_void;

    let sim_tier_a = SimulatedPhoenixHostOps::new(PHOENIX_DIV_CHILDREN_DEFAULT_OFFSET);
    sim_tier_a.set_simulate_tier_a(true);
    let tree = col()
        .with_id("tier-a-root")
        .child(switch(
            "tier-a-sw",
            true,
            false,
            SwitchStyleMode::ManaOfficial,
        ))
        .child(checkbox("tier-a-cb", true, false, None))
        .child(radio("tier-a-rd", true, false, None));
    let elem = materialize_retained_node(
        &sim_tier_a,
        &patcher,
        &tokens,
        &tree,
        dummy_win,
        dummy_app,
    )
    .expect("tier_a materialize");
    let switches = sim_tier_a.recorded_switches();
    assert_eq!(switches.len(), 1);
    assert_eq!(switches[0].0, "tier-a-sw");
    assert!(switches[0].1);
    assert!(!switches[0].2);
    let checkboxes = sim_tier_a.recorded_checkboxes();
    assert_eq!(checkboxes.len(), 1);
    assert_eq!(checkboxes[0].0, "tier-a-cb");
    assert!(checkboxes[0].1);
    let radios = sim_tier_a.recorded_radios();
    assert_eq!(radios.len(), 1);
    assert!(radios[0].1);
    sim_tier_a.release_any_element(elem);
    assert!(sim_tier_a.released_count() > 0);
    assert_eq!(sim_tier_a.read_live_bytes(), 0);

    let sim_fallback = SimulatedPhoenixHostOps::new(PHOENIX_DIV_CHILDREN_DEFAULT_OFFSET);
    sim_fallback.set_simulate_tier_a(false);
    let fb_tree = col()
        .with_id("fb-root")
        .child(switch(
            "fb-sw",
            true,
            false,
            SwitchStyleMode::ManaOfficial,
        ))
        .child(checkbox("fb-cb", true, false, Some("Option".to_owned())))
        .child(radio("fb-rd", true, false, Some("Choice".to_owned())));
    let fb_elem = materialize_retained_node(
        &sim_fallback,
        &patcher,
        &tokens,
        &fb_tree,
        std::ptr::null_mut(),
        std::ptr::null_mut(),
    )
    .expect("fallback materialize");
    assert!(sim_fallback.recorded_switches().is_empty());
    assert!(sim_fallback.recorded_checkboxes().is_empty());
    assert!(sim_fallback.recorded_radios().is_empty());
    let fb_texts = sim_fallback.recorded_texts();
    assert!(fb_texts.iter().any(|t| t == "Option"));
    assert!(fb_texts.iter().any(|t| t == "Choice"));
    sim_fallback.release_any_element(fb_elem);
    assert_eq!(sim_fallback.read_live_bytes(), 0);
}

#[test]
fn vnode_materializer_on_change_drag_input_zero_leak() {
    let _guard = GLOBAL_DETOUR_TEST_LOCK.lock();
    use std::ffi::c_void;
    use sunrise_abi::{BindTarget, OwnedUiEvent, UiEvent};
    use sunrise_gpui::interaction::{
        begin_slider_drag_at, clear_retained_targets_for_surface, dispatch_registered_target,
        end_active_slider_drag, handle_focused_input_char, register_owned_ui_event_sink,
        set_focused_input_key, update_active_slider_drag,
    };

    let sim_host = Arc::new(SimulatedPhoenixHostOps::new(
        PHOENIX_DIV_CHILDREN_DEFAULT_OFFSET,
    ));
    sim_host.set_simulate_tier_a(true);
    let captured = Arc::new(parking_lot::Mutex::new(Vec::<OwnedUiEvent>::new()));
    let cap_sink = captured.clone();
    register_owned_ui_event_sink(move |ev| {
        cap_sink.lock().push(ev);
    });
    captured.lock().clear();

    let patcher = StyleRefinementPatcher::canonical();
    let materializer = VNodeMaterializer::new(sim_host.clone(), patcher);
    let tokens = ManaThemeTokens::default();
    let nodes = vec![
        UiNode {
            id: 1,
            widget_type: WidgetType::Column,
            children: vec![2, 3, 4, 5, 6],
            ..Default::default()
        },
        UiNode {
            id: 2,
            widget_type: WidgetType::Toggle(false),
            on_change: Some(101),
            tooltip: Some("Toggle tip".to_owned()),
            ..Default::default()
        },
        UiNode {
            id: 3,
            widget_type: WidgetType::Checkbox {
                checked: false,
                label: Some("Agree".to_owned()),
                disabled: false,
            },
            on_change: Some(102),
            ..Default::default()
        },
        UiNode {
            id: 4,
            widget_type: WidgetType::Radio {
                selected: false,
                value: "pro".to_owned(),
                label: Some("Pro".to_owned()),
                disabled: false,
            },
            on_change: Some(103),
            ..Default::default()
        },
        UiNode {
            id: 5,
            widget_type: WidgetType::Slider {
                value: 0.25,
                min: 0.0,
                max: 1.0,
                step: 0.05,
            },
            on_change: Some(104),
            bind: Some(BindTarget::Setting {
                plugin_id: "sdk".to_owned(),
                key: "alpha".to_owned(),
            }),
            ..Default::default()
        },
        UiNode {
            id: 6,
            widget_type: WidgetType::Input {
                value: "hi".to_owned(),
                placeholder: String::new(),
                password: false,
            },
            on_change: Some(105),
            bind: Some(BindTarget::Local {
                surface_id: "wiz".to_owned(),
                key: "name".to_owned(),
            }),
            ..Default::default()
        },
    ];

    let win = 0x100000usize as *mut c_void;
    let app = 0x200000usize as *mut c_void;
    for _ in 0..10 {
        let elem = materializer
            .materialize_tree_live(&*sim_host, &nodes, 1, None, &tokens, win, app)
            .expect("vnode rebuild");
        sim_host.release_any_element(elem);
    }
    assert_eq!(sim_host.read_live_bytes(), 0);
    assert!(sim_host.released_count() >= 10);
    assert!(sim_host.recorded_tooltips().iter().any(|t| t == "Toggle tip"));

    assert!(dispatch_registered_target("sunrise-vnode-101-2", None));
    assert!(dispatch_registered_target("sunrise-vnode-102-3", None));
    assert!(dispatch_registered_target("sunrise-vnode-103-4", None));
    assert!(begin_slider_drag_at(
        "sunrise-vnode-104-5",
        ClipRectF::new(100.0, 20.0, 300.0, 36.0),
        100.0,
    ));
    assert!(update_active_slider_drag(260.0));
    assert!(end_active_slider_drag());
    assert!(dispatch_registered_target("sunrise-vnode-105-6", None));
    assert!(handle_focused_input_char(b'!' as u32));

    let events = captured.lock().clone();
    assert!(
        events
            .iter()
            .any(|e| e.handler_id == 101 && matches!(e.event, UiEvent::Toggle(true)))
    );
    assert!(
        events
            .iter()
            .any(|e| e.handler_id == 102 && matches!(e.event, UiEvent::Toggle(true)))
    );
    assert!(
        events
            .iter()
            .any(|e| e.handler_id == 103 && matches!(&e.event, UiEvent::Radio(v) if v == "pro"))
    );
    assert!(events.iter().any(|e| {
        e.handler_id == 104
            && matches!(e.event, UiEvent::Slider(v) if (v - 0.8).abs() < 0.06)
    }));
    assert!(
        events
            .iter()
            .any(|e| e.handler_id == 105 && matches!(&e.event, UiEvent::Input(v) if v == "hi!"))
    );

    set_focused_input_key(None);
    let _ = end_active_slider_drag();
    clear_retained_targets_for_surface("sunrise-");
}

#[test]
fn native_settings_modal_slider_drag_secret_input_and_floating_select() {
    let _guard = GLOBAL_DETOUR_TEST_LOCK.lock();
    use sunrise_gpui::interaction::{
        PaintLayer, begin_slider_drag_at, end_active_slider_drag, focused_input_key,
        handle_focused_input_char, layer_for_element, record_measured_anchor,
        set_focused_input_key, update_active_slider_drag,
    };
    use sunrise_gpui::native_settings::{
        NativePluginRow, NativePluginSettingItem, NativeSettingsAction,
        NativeSettingsPageSnapshot, active_modal_id, deactivate_sunrise_settings_page,
        dispatch_native_settings_hit, open_plugin_settings_modal,
        populate_sunrise_native_page_div_with_host, register_native_settings_action_callback,
        reset_settings_ui_state_for_tests, update_native_settings_snapshot,
    };
    use sunrise_gpui::prepaint::clear_committed_hitboxes;

    reset_settings_ui_state_for_tests();
    clear_committed_hitboxes();
    open_settings_page_for_tests();
    update_native_settings_snapshot(NativeSettingsPageSnapshot {
        build_version: "2.0.101989".to_owned(),
        plugins: vec![NativePluginRow {
            id: "auth-helper".to_owned(),
            name: "AuthHelper".to_owned(),
            version: "1.0.0".to_owned(),
            description: "Auth test".to_owned(),
            category: "Security".to_owned(),
            enabled: true,
            asks_for: Vec::new(),
            settings: vec![
                NativePluginSettingItem {
                    key: "mode".to_owned(),
                    label: "Mode".to_owned(),
                    select_options: vec![
                        ("fast".to_owned(), "Fast".to_owned()),
                        ("safe".to_owned(), "Safe".to_owned()),
                    ],
                    selected_value: "fast".to_owned(),
                    ..Default::default()
                },
                NativePluginSettingItem {
                    key: "opacity".to_owned(),
                    label: "Opacity".to_owned(),
                    slider: Some((0.2, 0.0, 1.0, 0.05)),
                    ..Default::default()
                },
                NativePluginSettingItem {
                    key: "api_secret".to_owned(),
                    label: "API Secret".to_owned(),
                    text_value: "oldsec".to_owned(),
                    ..Default::default()
                },
            ],
        }],
        ..Default::default()
    });
    assert!(open_plugin_settings_modal("auth-helper"));
    assert_eq!(active_modal_id().as_deref(), Some("plugin-settings:auth-helper"));

    let actions = Arc::new(parking_lot::Mutex::new(Vec::<NativeSettingsAction>::new()));
    let actions_cb = actions.clone();
    register_native_settings_action_callback(move |act| {
        actions_cb.lock().push(act);
    });

    let sim_host = SimulatedPhoenixHostOps::default();
    let render_once = |host: &SimulatedPhoenixHostOps| -> (Vec<String>, Vec<String>) {
        let mut page_div = [0u8; sunrise_gpui::splicer::PHOENIX_DIV_SIZE];
        host.gpui_div_new(&mut page_div);
        let t0 = host.recorded_texts().len();
        let i0 = host.recorded_ids().len();
        assert!(unsafe {
            populate_sunrise_native_page_div_with_host(
                host,
                &mut page_div,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        });
        let any = host.gpui_div_into_any(&mut page_div);
        host.release_any_element(any);
        let texts = host.recorded_texts()[t0..].to_vec();
        let ids = host.recorded_ids()[i0..].to_vec();
        (texts, ids)
    };

    let (texts, ids) = render_once(&sim_host);
    assert!(ids.iter().any(|id| id == "sunrise-modal-card"));
    assert!(!texts.iter().any(|t| t.contains("oldsec")));

    let track_id = "sunrise-modal-slider-track-auth-helper__opacity";
    assert!(begin_slider_drag_at(
        track_id,
        ClipRectF::new(200.0, 220.0, 400.0, 236.0),
        200.0,
    ));
    assert!(update_active_slider_drag(340.0));
    assert!(end_active_slider_drag());
    assert!(actions.lock().iter().any(|a| {
        matches!(
            a,
            NativeSettingsAction::UpdatePluginSetting { plugin_id, key, value_json }
            if plugin_id == "auth-helper"
                && key == "opacity"
                && value_json.parse::<f32>().map(|v| (v - 0.7).abs() < 0.06).unwrap_or(false)
        )
    }));

    assert!(dispatch_native_settings_hit(
        "sunrise-modal-input-auth-helper__api_secret"
    ));
    assert_eq!(
        focused_input_key().as_deref(),
        Some("setting:auth-helper__api_secret")
    );
    assert!(handle_focused_input_char(b'!' as u32));
    assert!(actions.lock().iter().any(|a| {
        matches!(
            a,
            NativeSettingsAction::UpdatePluginSetting { plugin_id, key, value_json }
            if plugin_id == "auth-helper" && key == "api_secret" && value_json == "\"oldsec!\""
        )
    }));
    let (texts_after_secret, _) = render_once(&sim_host);
    assert!(!texts_after_secret.iter().any(|t| t.contains("oldsec!")));

    let trig_id = "sunrise-modal-select-trigger-auth-helper__mode";
    record_measured_anchor(trig_id, ClipRectF::new(420.0, 180.0, 580.0, 212.0));
    assert!(dispatch_native_settings_hit(trig_id));
    let (_, ids_with_menu) = render_once(&sim_host);
    assert!(
        ids_with_menu
            .iter()
            .any(|id| id == "sunrise-select-list-sunrise-modal-select-trigger-auth-helper__mode")
    );
    let opt_safe_id = "sunrise-modal-select-opt-auth-helper__mode__safe";
    assert_eq!(
        layer_for_element(opt_safe_id),
        Some(PaintLayer::FloatingPopover)
    );
    assert!((PaintLayer::FloatingPopover as u8) > (PaintLayer::ModalContent as u8));
    assert!(dispatch_native_settings_hit(opt_safe_id));
    assert!(actions.lock().iter().any(|a| {
        matches!(
            a,
            NativeSettingsAction::UpdatePluginSetting { plugin_id, key, value_json }
            if plugin_id == "auth-helper" && key == "mode" && value_json == "\"safe\""
        )
    }));

    assert_eq!(sim_host.read_live_bytes(), 0);
    set_focused_input_key(None);
    deactivate_sunrise_settings_page();
    reset_settings_ui_state_for_tests();
    clear_committed_hitboxes();
}

#[test]
fn animations_spring_curves_and_reduced_motion() {
    let _guard = GLOBAL_DETOUR_TEST_LOCK.lock();
    use sunrise_abi::MotionPreset;
    use sunrise_gpui::animations::{
        CardInstallProgress, MotionCurve, MotionTrackEngine, SWITCH_TIMING, Spring1D,
        preset_timing,
    };
    use sunrise_gpui::theme_tokens::set_reduced_motion_override_for_tests;

    let mut sp = Spring1D::phoenix_toolbar(0.0);
    sp.target = 1.0;
    assert!(sp.step(0.0005));
    assert!(sp.value >= 0.0 && sp.value < 0.2);
    for _ in 0..40 {
        let _ = sp.step(0.02);
    }
    assert!(sp.is_settled());
    assert!((sp.value - 1.0).abs() < 0.01);

    const STOPS: [(f32, f32); 3] = [(0.0, 0.0), (0.5, 0.2), (1.0, 1.0)];
    let curves = [
        MotionCurve::Linear,
        MotionCurve::Ease,
        MotionCurve::EaseIn,
        MotionCurve::EaseOut,
        MotionCurve::EaseInOut,
        MotionCurve::Bezier(CubicBezier::EASE_OUT),
        MotionCurve::Keyframes(&STOPS),
        MotionCurve::QuadOut,
    ];
    for c in curves {
        assert!((c.sample(0.0) - 0.0).abs() < 1e-4);
        assert!((c.sample(1.0) - 1.0).abs() < 1e-4);
        let mid = c.sample(0.5);
        assert!(mid.is_finite() && mid >= 0.0 && mid <= 1.0);
    }
    let sw_timing = preset_timing(&MotionPreset::Switch);
    assert!(sw_timing.enter_ms > 0.0);

    set_reduced_motion_override_for_tests(Some(true));
    let mut reduced_sp = Spring1D::phoenix_toolbar(0.0);
    reduced_sp.target = 1.0;
    assert!(!reduced_sp.step_respecting_motion(0.001, true));
    assert!(reduced_sp.is_settled());
    assert_eq!(reduced_sp.value, 1.0);

    let mut engine = MotionTrackEngine::new();
    let _ = engine.drive_preset("modal-snap", &MotionPreset::Modal, false);
    assert_eq!(engine.drive_preset("modal-snap", &MotionPreset::Modal, true), 1.0);
    assert_eq!(engine.enter("page", SWITCH_TIMING), 1.0);
    let inst = CardInstallProgress {
        elapsed: 0.0,
        total_elapsed: 0.0,
        duration: 1.0,
        completed_in_snapshot: true,
    };
    assert_eq!(inst.progress(), 0.0);
    let mut inst_done = CardInstallProgress {
        elapsed: 1.0,
        total_elapsed: 1.0,
        duration: 1.0,
        completed_in_snapshot: true,
    };
    assert_eq!(inst_done.progress(), 1.0);
    inst_done.completed_in_snapshot = false;
    assert!((inst_done.progress() - 0.85).abs() < 1e-5);

    set_reduced_motion_override_for_tests(None);
}

/// The page gives most controls only an id, so one that does not say it can be clicked would
/// look right and do nothing.
#[test]
fn native_settings_page_controls_take_the_pointer() {
    let _guard = GLOBAL_DETOUR_TEST_LOCK.lock();
    use sunrise_gpui::interaction::is_inert;
    use sunrise_gpui::native_settings::{
        NativeMarketplaceEntry, NativePluginRow, NativePluginSettingItem,
        NativeSettingsPageSnapshot, NativeThemeRow, activate_sunrise_settings_page,
        build_settings_page, deactivate_sunrise_settings_page, dispatch_native_settings_hit,
        reset_settings_ui_state_for_tests, set_settings_error_banner,
        update_native_settings_snapshot,
    };
    use sunrise_gpui::theme_tokens::{current_live_tokens, set_reduced_motion_override_for_tests};
    use sunrise_gpui::ui_kit::resolve_node_tree;

    let reachable = |view: &str, ids: &[&str]| {
        let page = resolve_node_tree(
            &current_live_tokens(),
            build_settings_page(),
            SunriseCaps::empty(),
        );
        for id in ids {
            assert!(page.contains_id(id), "{view} does not show {id}");
            assert!(!is_inert(id), "{id} in {view} lets the pointer through");
        }
    };
    let press = |id: &str| assert!(dispatch_native_settings_hit(id), "{id} does nothing");
    let setting = |key: &str| NativePluginSettingItem {
        key: key.into(),
        label: key.into(),
        ..Default::default()
    };

    reset_settings_ui_state_for_tests();
    set_reduced_motion_override_for_tests(Some(true));
    update_native_settings_snapshot(NativeSettingsPageSnapshot {
        plugins: vec![NativePluginRow {
            id: "demo".into(),
            name: "Demo".into(),
            enabled: true,
            settings: vec![
                NativePluginSettingItem { bool_value: Some(true), ..setting("flag") },
                NativePluginSettingItem {
                    select_options: vec![("a".into(), "A".into()), ("b".into(), "B".into())],
                    selected_value: "a".into(),
                    ..setting("mode")
                },
                NativePluginSettingItem { slider: Some((0.5, 0.0, 1.0, 0.1)), ..setting("level") },
                NativePluginSettingItem { text_value: "x".into(), ..setting("name") },
                NativePluginSettingItem { is_action: true, ..setting("run") },
            ],
            ..Default::default()
        }],
        marketplace: vec![
            NativeMarketplaceEntry {
                id: "demo".into(),
                name: "Demo".into(),
                installed: true,
                source_path: "plugins/builtin/demo.ts".into(),
                ..Default::default()
            },
            NativeMarketplaceEntry { id: "other".into(), name: "Other".into(), ..Default::default() },
        ],
        themes: vec![NativeThemeRow { id: "dusk".into(), name: "Dusk".into(), ..Default::default() }],
        ..Default::default()
    });
    let _ = activate_sunrise_settings_page();

    reachable("plugins", &[
        "sunrise-tab-plugins",
        "sunrise-tab-marketplace",
        "sunrise-tab-themes",
        "sunrise-tab-settings",
        "sunrise-search-input",
        "sunrise-filter-dropdown-trigger",
        "sunrise-plugin-gear-demo",
        "sunrise-plugin-toggle-demo",
    ]);
    press("sunrise-filter-dropdown-trigger");
    reachable("filter menu", &["sunrise-dropdown-scrim", "sunrise-dropdown-item-enabled"]);
    press("sunrise-dropdown-scrim");

    press("sunrise-plugin-gear-demo");
    reachable("plugin settings", &[
        "sunrise-modal-card",
        "sunrise-modal-close",
        "sunrise-modal-done",
        "sunrise-modal-reset-demo",
        "sunrise-plugin-setting-demo__flag",
        "sunrise-modal-select-trigger-demo__mode",
        "sunrise-modal-slider-track-demo__level",
        "sunrise-modal-input-demo__name",
        "sunrise-modal-action-demo__run",
    ]);
    press("sunrise-modal-select-trigger-demo__mode");
    reachable("select menu", &["sunrise-modal-select-opt-demo__mode__b"]);
    press("sunrise-modal-card");
    press("sunrise-modal-close");

    press("sunrise-tab-marketplace");
    set_settings_error_banner(Some("Install failed".into()));
    reachable("marketplace", &[
        "sunrise-error-dismiss",
        "sunrise-market-submit",
        "sunrise-sort-dropdown-trigger",
        "sunrise-market-open-demo",
        "sunrise-market-more-demo",
        "sunrise-market-gear-demo",
        "sunrise-plugin-toggle-demo",
        "sunrise-cat-privacy",
        "sunrise-market-install-other",
    ]);
    press("sunrise-market-more-demo");
    reachable("overflow menu", &[
        "sunrise-overflow-item-copy-demo",
        "sunrise-overflow-item-source-demo",
        "sunrise-overflow-item-report-demo",
        "sunrise-overflow-item-uninstall-demo",
    ]);
    press("sunrise-dropdown-scrim");
    press("sunrise-market-open-demo");
    reachable("package", &["sunrise-market-back", "sunrise-market-more-demo"]);

    press("sunrise-tab-themes");
    reachable("themes", &["sunrise-theme-toggle-dusk", "sunrise-themes-folder"]);
    press("sunrise-tab-settings");
    reachable("tools", &[
        "sunrise-auto-update",
        "sunrise-quickcss-drawer",
        "sunrise-element-picker",
        "sunrise-market-refresh",
        "sunrise-diagnostics",
        "sunrise-diagnostics-with-log",
    ]);

    deactivate_sunrise_settings_page();
    reset_settings_ui_state_for_tests();
    set_reduced_motion_override_for_tests(None);
}

#[test]
fn animations_run_while_their_element_is_rendered() {
    let _guard = GLOBAL_DETOUR_TEST_LOCK.lock();
    use sunrise_gpui::animations::{MotionTrackEngine, SWITCH_TIMING};
    use sunrise_gpui::theme_tokens::set_reduced_motion_override_for_tests;

    set_reduced_motion_override_for_tests(Some(false));
    let mut engine = MotionTrackEngine::new();
    let frame_secs = 1.0 / 120.0;

    engine.begin_pass("settings");
    assert_eq!(engine.drive("switch:a", 0.0, SWITCH_TIMING), 0.0);
    assert!(!engine.end_pass(true), "a control that was just mounted does not move");

    engine.begin_pass("settings");
    assert_eq!(engine.drive("switch:a", 1.0, SWITCH_TIMING), 0.0);
    assert!(engine.end_pass(true), "the pass asks for another frame");
    assert!(engine.step_dt(frame_secs));

    engine.begin_pass("chatbar");
    assert!(!engine.end_pass(true), "other surfaces do not keep rendering for it");

    engine.begin_pass("settings");
    let midway = engine.drive("switch:a", 1.0, SWITCH_TIMING);
    assert!(midway > 0.0 && midway < 1.0, "{midway}");
    let _ = engine.drive("switch:a", 1.0, SWITCH_TIMING);
    assert!(engine.end_pass(false));

    let frames_left = (0..60).take_while(|_| engine.step_dt(frame_secs)).count();
    assert!(frames_left > 5 && frames_left < 60, "{frames_left}");
    engine.begin_pass("settings");
    assert_eq!(engine.drive("switch:a", 1.0, SWITCH_TIMING), 1.0);
    assert!(!engine.end_pass(true));

    engine.begin_pass("settings");
    assert_eq!(engine.enter("page:themes", SWITCH_TIMING), 0.0);
    assert!(engine.end_pass(true));
    engine.begin_pass("settings");
    let _ = engine.end_pass(true);
    assert!(!engine.has_active_tracks(), "tracks of removed elements are dropped");
    engine.begin_pass("settings");
    assert_eq!(engine.enter("page:themes", SWITCH_TIMING), 0.0, "and start over");
    let _ = engine.end_pass(true);

    set_reduced_motion_override_for_tests(None);
}

#[test]
fn assets_rotated_svg_cache_is_bounded() {
    use std::collections::BTreeSet;
    use sunrise_gpui::assets::{
        MAX_ROTATED_SVG_ANGLE_DEG, lookup_custom_asset, register_plugin_svg_asset,
        resolve_rotated_svg_asset, unregister_plugin_assets,
    };

    let svg = b"<svg viewBox=\"0 0 24 24\"><path d=\"M4 12h16\"/></svg>".to_vec();
    let (base_path, _) =
        register_plugin_svg_asset("rot-plug", "rot-arrow.svg", svg).expect("rot svg");
    let mut seen = BTreeSet::new();
    for angle in -30..=30 {
        let p = resolve_rotated_svg_asset(&base_path, angle);
        assert!(lookup_custom_asset(&p).is_some());
        seen.insert(p);
    }
    let max_entries = (MAX_ROTATED_SVG_ANGLE_DEG as usize) * 2 + 1;
    assert!(seen.len() <= max_entries);
    assert!(unregister_plugin_assets("rot-plug") >= 1);
}

#[test]
fn what_has_scrolled_out_of_a_box_cannot_be_clicked() {
    let _guard = GLOBAL_DETOUR_TEST_LOCK.lock();
    use sunrise_gpui::interaction::record_measured_anchor;
    use sunrise_gpui::prepaint::{
        clear_committed_hitboxes, hit_test_native_clickable, record_native_hitbox_for_frame,
    };
    use sunrise_gpui::theme_tokens::current_live_tokens;
    use sunrise_gpui::ui_kit::{SwitchStyleMode, col, resolve_node_tree, switch};

    clear_committed_hitboxes();
    let list = col()
        .with_id("sunrise-vnode-clip-list")
        .with_style(|s| s.h(100.0).scroll_y())
        .child(col().child(switch(
            "sunrise-vnode-clip-switch",
            false,
            false,
            SwitchStyleMode::Drawn,
        )));
    let _ = resolve_node_tree(&current_live_tokens(), list, SunriseCaps::empty());
    let at = |top: f32| ClipRectF::new(10.0, top, 58.0, top + 24.0);
    record_measured_anchor(
        "sunrise-vnode-clip-list",
        ClipRectF::new(0.0, 0.0, 200.0, 100.0),
    );

    record_native_hitbox_for_frame("sunrise-vnode-clip-switch", at(90.0));
    assert_eq!(
        hit_test_native_clickable(20.0, 95.0).as_deref(),
        Some("sunrise-vnode-clip-switch")
    );
    assert_eq!(hit_test_native_clickable(20.0, 110.0), None);
    record_native_hitbox_for_frame("sunrise-vnode-clip-switch", at(120.0));
    assert_eq!(hit_test_native_clickable(20.0, 130.0), None);
    clear_committed_hitboxes();
}

#[test]
fn chat_buttons_go_away_with_the_chat_and_do_not_shine_through_what_covers_it() {
    let _guard = GLOBAL_DETOUR_TEST_LOCK.lock();
    use sunrise_gpui::prepaint::{
        clear_committed_hitboxes, expect_full_frame_for_tests, hit_test_native_clickable,
        note_settings_modal_div_painted, on_prepaint_frame_committed,
        record_native_hitbox_for_frame,
    };

    for id in ["sunrise-chatbar-cover-test", "sunrise-click-demo-1000"] {
        clear_committed_hitboxes();
        let paint = || record_native_hitbox_for_frame(id, ClipRectF::new(10.0, 10.0, 40.0, 40.0));
        let is_there = || hit_test_native_clickable(20.0, 20.0).as_deref() == Some(id);

        paint();
        on_prepaint_frame_committed();
        assert!(is_there());

        paint();
        note_settings_modal_div_painted(true);
        on_prepaint_frame_committed();
        assert!(!is_there(), "{id} shines through the settings");

        // The composer redraws on its own behind open settings.
        paint();
        on_prepaint_frame_committed();
        assert!(!is_there(), "{id} came back although the settings are still open");

        // A plugin can also put its things into Discord's settings.
        note_settings_modal_div_painted(true);
        paint();
        on_prepaint_frame_committed();
        assert!(is_there(), "{id} is on top of the settings");

        expect_full_frame_for_tests();
        paint();
        on_prepaint_frame_committed();
        assert!(is_there(), "the settings are closed");

        expect_full_frame_for_tests();
        on_prepaint_frame_committed();
        assert!(!is_there(), "{id} is gone from the screen");
    }
    clear_committed_hitboxes();
}

/// Links that a test presses must not open the browser of whoever runs it.
fn block_browser() {
    // SAFETY: the callers hold GLOBAL_DETOUR_TEST_LOCK, and nothing else here changes variables.
    unsafe { std::env::set_var("SUNRISE_BACKGROUND", "1") };
}

const TEST_SETTINGS_V_FLEX_PTR: usize = 0x48000;
static TEST_SETTINGS_US_FRAME_CALLS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);
static TEST_SETTINGS_LAST_FRAME_WIDTH_BITS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);
static TEST_SETTINGS_LAST_WRAPPED_HOST_ID: parking_lot::Mutex<String> =
    parking_lot::Mutex::new(String::new());

/// Stands in for the parts of Discord that the settings page needs before it can open.
fn open_settings_page_for_tests() {
    use std::ffi::c_void;
    use std::sync::atomic::Ordering;
    use sunrise_gpui::native_settings::{
        NativeSettingsBindings, activate_sunrise_settings_page, install_native_settings_bindings,
        install_native_settings_detour_orig_ptrs, record_wrapped_cx_theme,
    };
    unsafe extern "C" fn content(_: *const u8, _: usize, elem: *mut c_void, _: u8) -> *mut c_void {
        elem
    }
    unsafe extern "C" fn frame(section: *mut c_void, max_w: f32, _: f32, _: u8) -> *mut c_void {
        TEST_SETTINGS_US_FRAME_CALLS.fetch_add(1, Ordering::AcqRel);
        TEST_SETTINGS_LAST_FRAME_WIDTH_BITS.store(max_w.to_bits() as usize, Ordering::Release);
        section
    }
    unsafe extern "C" fn row_wrap(id: *const u8, len: usize, row: *mut c_void) -> *mut c_void {
        if !id.is_null() && len > 0 {
            let s = unsafe {
                std::str::from_utf8(std::slice::from_raw_parts(id, len)).unwrap_or("")
            };
            *TEST_SETTINGS_LAST_WRAPPED_HOST_ID.lock() = s.to_owned();
        }
        row
    }
    unsafe extern "C" fn v_flex() -> *mut c_void {
        TEST_SETTINGS_V_FLEX_PTR as *mut c_void
    }

    let theme: &'static [u64] = vec![0u64; 0x2000].leak();
    let wrapped = [0u64, 0, 0, theme.as_ptr() as u64];
    unsafe { record_wrapped_cx_theme(wrapped.as_ptr().cast()) };
    install_native_settings_detour_orig_ptrs(
        0x50000 as *mut c_void,
        0x51000 as *mut c_void,
        0x52000 as *mut c_void,
    );
    install_native_settings_bindings(NativeSettingsBindings {
        us_content: Some(content),
        us_frame: Some(frame),
        settings_row_wrap: Some(row_wrap),
        node_v_flex: Some(v_flex),
    });
    assert!(activate_sunrise_settings_page());
}

#[test]
fn the_page_is_closed_once_discord_renders_everything_without_its_settings() {
    let _guard = GLOBAL_DETOUR_TEST_LOCK.lock();
    use sunrise_gpui::native_settings::{
        is_sunrise_settings_page_active, reset_settings_ui_state_for_tests,
    };
    use sunrise_gpui::prepaint::{
        clear_committed_hitboxes, expect_full_frame_for_tests, note_settings_modal_div_painted,
        on_prepaint_frame_committed,
    };

    reset_settings_ui_state_for_tests();
    clear_committed_hitboxes();
    open_settings_page_for_tests();
    note_settings_modal_div_painted(true);
    on_prepaint_frame_committed();

    // Something behind the settings redraws on its own.
    note_settings_modal_div_painted(false);
    on_prepaint_frame_committed();
    assert!(is_sunrise_settings_page_active());

    expect_full_frame_for_tests();
    note_settings_modal_div_painted(true);
    on_prepaint_frame_committed();
    assert!(is_sunrise_settings_page_active());

    expect_full_frame_for_tests();
    note_settings_modal_div_painted(false);
    on_prepaint_frame_committed();
    assert!(!is_sunrise_settings_page_active());
    clear_committed_hitboxes();
    reset_settings_ui_state_for_tests();
}

#[test]
fn settings_buttons_stay_while_only_the_chat_redraws() {
    let _guard = GLOBAL_DETOUR_TEST_LOCK.lock();
    use sunrise_gpui::prepaint::{
        clear_committed_hitboxes, list_committed_close_hitboxes, list_committed_hitboxes,
        note_settings_modal_div_painted, on_prepaint_frame_committed,
        record_native_hitbox_for_frame, record_settings_close_hitbox_for_frame,
    };

    clear_committed_hitboxes();
    let paint = |id: &str| {
        record_native_hitbox_for_frame(id, ClipRectF::new(400.0, 300.0, 700.0, 420.0));
    };
    let is_there = |id: &str| list_committed_hitboxes().iter().any(|h| h.element_id == id);

    paint("sunrise-market-open-card");
    record_settings_close_hitbox_for_frame("us-close", ClipRectF::new(1180.0, 40.0, 1216.0, 76.0));
    on_prepaint_frame_committed();
    for _ in 0..200 {
        paint("sunrise-chatbar-button");
        note_settings_modal_div_painted(false);
        on_prepaint_frame_committed();
    }
    assert!(is_there("sunrise-market-open-card"));
    assert_eq!(list_committed_close_hitboxes().len(), 1);

    paint("sunrise-tab-plugins");
    on_prepaint_frame_committed();
    assert!(!is_there("sunrise-market-open-card"));
    assert!(is_there("sunrise-tab-plugins"));
    assert!(is_there("sunrise-chatbar-button"));
    clear_committed_hitboxes();
}

#[test]
fn a_closed_menu_no_longer_takes_the_clicks_on_the_page() {
    let _guard = GLOBAL_DETOUR_TEST_LOCK.lock();
    use std::ffi::c_void;
    use sunrise_gpui::native_settings::{
        deactivate_sunrise_settings_page, populate_sunrise_native_page_div_with_host,
        reset_settings_ui_state_for_tests,
    };
    use sunrise_gpui::prepaint::{clear_committed_hitboxes, hit_test_native_clickable};
    use sunrise_gpui::splicer::{PHOENIX_DIV_SIZE, PhoenixHostOps, SimulatedPhoenixHostOps};
    use sunrise_gpui::wndproc::{subclass_phoenix_window, unsubclass_phoenix_window};
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, DispatchMessageW, HWND_MESSAGE, MSG, PM_REMOVE,
        PeekMessageW, WINDOW_EX_STYLE, WINDOW_STYLE,
    };
    use windows::core::w;

    fn paint(id: &'static str, bounds: [f32; 4]) {
        MockPrepaintDiv::new(id, bounds).stateful_paint(std::ptr::null_mut());
    }

    reset_settings_ui_state_for_tests();
    clear_committed_hitboxes();
    open_settings_page_for_tests();
    let hwnd = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            w!("Discord"),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            None,
            None,
            None,
        )
    }
    .expect("window");
    subclass_phoenix_window(hwnd).expect("subclass");

    let host = SimulatedPhoenixHostOps::default();
    let draw_page = |has_menu: bool| {
        let mut page = [0u8; PHOENIX_DIV_SIZE];
        host.gpui_div_new(&mut page);
        assert!(unsafe {
            populate_sunrise_native_page_div_with_host(
                &host,
                &mut page,
                0x100000 as *mut c_void,
                0x200000 as *mut c_void,
            )
        });
        paint("sunrise-market-gear-quick-reply", [900.0, 500.0, 32.0, 32.0]);
        if has_menu {
            paint("sunrise-dropdown-scrim", [300.0, 100.0, 900.0, 600.0]);
        }
        let mut msg = MSG::default();
        while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
            unsafe { DispatchMessageW(&msg) };
        }
        host.release_any_element(host.gpui_div_into_any(&mut page));
    };

    draw_page(true);
    draw_page(true);
    let with_menu = hit_test_native_clickable(916.0, 516.0);
    draw_page(false);
    let after_menu = hit_test_native_clickable(916.0, 516.0);

    unsubclass_phoenix_window();
    unsafe { DestroyWindow(hwnd) }.expect("destroy window");
    clear_committed_hitboxes();
    deactivate_sunrise_settings_page();
    reset_settings_ui_state_for_tests();

    assert_eq!(with_menu.as_deref(), Some("sunrise-dropdown-scrim"));
    assert_eq!(after_menu.as_deref(), Some("sunrise-market-gear-quick-reply"));
}

#[test]
fn escape_outside_the_settings_page_leaves_plugin_slots_alone() {
    let _guard = GLOBAL_DETOUR_TEST_LOCK.lock();
    use sunrise_gpui::interaction::{is_disabled, layer_for_element};
    use sunrise_gpui::native_settings::{
        deactivate_sunrise_settings_page,
        reset_settings_ui_state_for_tests,
    };
    use sunrise_gpui::theme_tokens::current_live_tokens;
    use sunrise_gpui::ui_kit::{SwitchStyleMode, resolve_node_tree, switch};

    reset_settings_ui_state_for_tests();
    let control = switch("sunrise-vnode-esc", true, true, SwitchStyleMode::Drawn).on_click(|| {});
    let _ = resolve_node_tree(&current_live_tokens(), control, SunriseCaps::empty());
    deactivate_sunrise_settings_page();
    assert!(layer_for_element("sunrise-vnode-esc").is_some());
    open_settings_page_for_tests();
    deactivate_sunrise_settings_page();
    assert!(layer_for_element("sunrise-vnode-esc").is_some());
    assert!(is_disabled("sunrise-vnode-esc"));
    reset_settings_ui_state_for_tests();
}

#[test]
fn sliders_keep_their_value_when_only_pressed_and_survive_bad_limits() {
    let _guard = GLOBAL_DETOUR_TEST_LOCK.lock();
    use parking_lot::Mutex;
    use sunrise_gpui::interaction::{
        begin_slider_drag_at, end_active_slider_drag, shown_number, update_active_slider_drag,
    };
    use sunrise_gpui::native_settings::reset_settings_ui_state_for_tests;
    use sunrise_gpui::theme_tokens::current_live_tokens;
    use sunrise_gpui::ui_kit::{resolve_node_tree, slider};

    reset_settings_ui_state_for_tests();
    let track = ClipRectF::new(0.0, 0.0, 490.0, 24.0);
    let saved = Arc::new(Mutex::new(Vec::new()));
    let draw = |id: &str, value: f32, min: f32, max: f32| {
        let sink = saved.clone();
        let node = slider(id, value, min, max, 1.0).on_change(move |ev| {
            sink.lock().push(ev);
        });
        let _ = resolve_node_tree(&current_live_tokens(), node, SunriseCaps::empty());
    };

    for (value, thumb) in [(0.0, 5.0), (100.0, 485.0), (50.0, 245.0)] {
        draw("sunrise-vnode-thumb", value, 0.0, 100.0);
        assert!(begin_slider_drag_at("sunrise-vnode-thumb", track, thumb + 4.0));
        assert!(end_active_slider_drag());
        assert!(saved.lock().is_empty(), "pressing the thumb at {value} changed it");
    }
    draw("sunrise-vnode-thumb", 0.0, 0.0, 100.0);
    assert!(begin_slider_drag_at("sunrise-vnode-thumb", track, 5.0));
    assert!(update_active_slider_drag(245.0));
    assert!(end_active_slider_drag());
    assert_eq!(shown_number("sunrise-vnode-thumb", 0.0), 50.0);
    assert_eq!(saved.lock().len(), 1);

    for (min, max) in [(10.0, 1.0), (f32::NAN, 5.0), (0.0, f32::NAN), (3.0, 3.0)] {
        draw("sunrise-vnode-odd", 1.0, min, max);
        assert!(begin_slider_drag_at("sunrise-vnode-odd", track, 300.0));
        assert!(end_active_slider_drag());
    }

    // Nothing follows letting go of this one, so nothing would clear a remembered value.
    let mut heard = slider("sunrise-vnode-heard", 0.0, 0.0, 100.0, 1.0);
    heard.handler_id = Some(77_001);
    let _ = resolve_node_tree(&current_live_tokens(), heard, SunriseCaps::empty());
    assert!(begin_slider_drag_at("sunrise-vnode-heard", track, 245.0));
    assert!(end_active_slider_drag());
    assert_eq!(shown_number("sunrise-vnode-heard", 20.0), 20.0);
    reset_settings_ui_state_for_tests();
}

#[test]
fn a_quick_click_still_looks_pressed_for_a_moment() {
    let _guard = GLOBAL_DETOUR_TEST_LOCK.lock();
    use sunrise_gpui::animations::{MotionPass, global_motion_engine};
    use sunrise_gpui::interaction::{expire_released_press_for_tests, set_pressed_element};
    use sunrise_gpui::theme_tokens::{current_live_tokens, set_reduced_motion_override_for_tests};
    use sunrise_gpui::ui_kit::{button, resolve_node_tree};

    struct QuickClickResetGuard;
    impl Drop for QuickClickResetGuard {
        fn drop(&mut self) {
            set_pressed_element(None);
            expire_released_press_for_tests();
            global_motion_engine().lock().reset();
            set_reduced_motion_override_for_tests(None);
        }
    }

    let _reset_guard = QuickClickResetGuard;
    set_pressed_element(None);
    expire_released_press_for_tests();
    set_reduced_motion_override_for_tests(Some(true));
    global_motion_engine().lock().reset();
    let tokens = current_live_tokens();
    let background = || {
        let pass = MotionPass::begin("quick-click", std::ptr::null_mut());
        let node = button("sunrise-vnode-quick", "Go", "primary", false);
        let drawn = resolve_node_tree(&tokens, node, SunriseCaps::empty());
        pass.complete();
        drawn.style.visual.background
    };
    let resting = background();
    assert!(set_pressed_element(Some("sunrise-vnode-quick")));
    assert!(set_pressed_element(None));
    assert_ne!(background(), resting);
    expire_released_press_for_tests();
    assert_eq!(background(), resting);
}

#[test]
fn long_strings_are_freed_once_phoenix_lets_go_of_them() {
    let _guard = GLOBAL_DETOUR_TEST_LOCK.lock();
    use sunrise_gpui::settings_nav::read_phoenix_shared_string_24;
    use sunrise_gpui::settings_shell::{
        PhoenixSharedString24, make_counted_shared_string_24, shared_texts_len_for_tests,
    };

    let strong = |s: &PhoenixSharedString24| {
        let memory = usize::from_le_bytes(s.0[8..16].try_into().unwrap());
        unsafe { &*(memory as *const std::sync::atomic::AtomicUsize) }
    };
    let baseline = shared_texts_len_for_tests();
    let text = "a text that is longer than the twenty-three bytes that fit inside";
    let first = make_counted_shared_string_24(text);
    let second = make_counted_shared_string_24(text);
    assert_eq!(first.0[8..16], second.0[8..16]);
    assert_eq!(strong(&first).load(std::sync::atomic::Ordering::Acquire), 3);
    for i in 0..5000 {
        // What Phoenix does when it drops a string.
        let typed = make_counted_shared_string_24(&format!("{text} {i}"));
        strong(&typed).fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
    }
    let retained = shared_texts_len_for_tests();
    let sweep_bound = (baseline + 1 + 256).max((baseline + 1) * 2);
    assert!(
        retained <= sweep_bound && retained < baseline + 5000,
        "dropped strings must be swept from SHARED_TEXTS: baseline={baseline}, retained={retained}, bound={sweep_bound}"
    );
    assert_eq!(
        unsafe { read_phoenix_shared_string_24(first.0.as_ptr()) },
        Some(text)
    );
}

#[test]
fn plugin_dialog_controls_and_odd_setting_names_keep_apart() {
    let _guard = GLOBAL_DETOUR_TEST_LOCK.lock();
    use parking_lot::Mutex;
    use rustc_hash::FxHashMap;
    use sunrise_gpui::native_settings::{
        NativePluginRow, NativePluginSettingItem, NativeSettingsAction,
        NativeSettingsPageSnapshot, dispatch_native_settings_hit, open_plugin_settings_modal,
        register_native_settings_action_callback, reset_settings_ui_state_for_tests,
        update_native_settings_snapshot,
    };
    use sunrise_gpui::ui_kit::{VnodeContext, vnode_to_retained};

    let toggle = |id| UiNode {
        id,
        widget_type: WidgetType::Toggle(id == 2),
        classes: vec!["sunrise-switch".to_owned()],
        on_change: Some(500 + id as u32),
        ..Default::default()
    };
    let nodes = [
        UiNode {
            id: 1,
            widget_type: WidgetType::Column,
            children: vec![2, 3],
            ..Default::default()
        },
        toggle(2),
        toggle(3),
    ];
    let map: FxHashMap<_, _> = nodes.iter().map(|n| (n.id, n)).collect();
    for id_prefix in [None, Some("sunrise-sdk-modal-x".to_owned())] {
        let ctx = VnodeContext { id_prefix: id_prefix.clone(), ..Default::default() };
        let tree = vnode_to_retained(&map, 1, &ctx, &mut 0).unwrap();
        assert_ne!(tree.children[0].id, tree.children[1].id);
        let prefix = id_prefix.as_deref().unwrap_or("sunrise-vnode-");
        assert!(tree.children.iter().all(|c| c.id.starts_with(prefix)));
    }

    reset_settings_ui_state_for_tests();
    let actions = Arc::new(Mutex::new(Vec::new()));
    let sink = actions.clone();
    register_native_settings_action_callback(move |a| sink.lock().push(a));
    update_native_settings_snapshot(NativeSettingsPageSnapshot {
        plugins: vec![NativePluginRow {
            id: "my__plugin".into(),
            enabled: true,
            settings: vec![
                NativePluginSettingItem {
                    key: "embed".into(),
                    bool_value: Some(false),
                    ..Default::default()
                },
                NativePluginSettingItem {
                    key: "embed__color".into(),
                    select_options: vec![("red".into(), "Red".into())],
                    ..Default::default()
                },
                NativePluginSettingItem {
                    key: "embed__run".into(),
                    is_action: true,
                    ..Default::default()
                },
            ],
            ..Default::default()
        }],
        ..Default::default()
    });
    assert!(open_plugin_settings_modal("my__plugin"));
    actions.lock().clear();
    for id in [
        "sunrise-plugin-setting-my__plugin__embed",
        "sunrise-modal-select-opt-my__plugin__embed__color__red",
        "sunrise-modal-action-my__plugin__embed__run",
    ] {
        assert!(dispatch_native_settings_hit(id), "{id} does nothing");
    }
    let plugin_id = "my__plugin".to_owned();
    assert_eq!(
        *actions.lock(),
        [
            NativeSettingsAction::TogglePluginSetting {
                plugin_id: plugin_id.clone(),
                key: "embed".to_owned(),
                next_value: true,
            },
            NativeSettingsAction::UpdatePluginSetting {
                plugin_id: plugin_id.clone(),
                key: "embed__color".to_owned(),
                value_json: "\"red\"".to_owned(),
            },
            NativeSettingsAction::RunPluginAction {
                plugin_id,
                key: "embed__run".to_owned(),
            },
        ]
    );
    reset_settings_ui_state_for_tests();
}

#[test]
fn elements_are_only_clickable_where_discord_leaves_them_visible() {
    let _guard = GLOBAL_DETOUR_TEST_LOCK.lock();
    use std::ffi::c_void;
    use sunrise_abi::{
        OFF_APP_WINDOWS, OFF_INVALIDATOR_DIRTY, OFF_WINDOW_CONTENT_MASK_LEN,
        OFF_WINDOW_INVALIDATOR, OFF_WINDOW_VIEW_STACK_LEN, RVA_WINDOW_NOTIFY_NEXT_FRAME,
        RVA_WINDOW_REFRESH,
    };
    use sunrise_gpui::prepaint::{
        DRAWABLE_DIV_BOUNDS_OFFSET, DRAWABLE_DIV_INTERACTIVITY_OFFSET, DRAWABLE_DIV_STATE_READY,
        clear_committed_hitboxes, hit_test_native_clickable, set_picker_active_fast,
        sunrise_div_prepaint_detour,
    };
    use sunrise_gpui::redraw::{clear_window_redraw_for_tests, install_window_redraw_from_locators};
    use sunrise_gpui::settings_shell::make_element_id_name_40;

    const MASK_LEN: usize = 0x2e70;
    let mut locators = LocatorTable::default();
    for key in [RVA_WINDOW_REFRESH, RVA_WINDOW_NOTIFY_NEXT_FRAME] {
        locators.rvas.insert(key.to_owned(), 0x1000);
    }
    for (key, offset) in [
        (OFF_WINDOW_INVALIDATOR, 0x3980),
        (OFF_INVALIDATOR_DIRTY, 0x71),
        (OFF_WINDOW_VIEW_STACK_LEN, 0x2e40),
        (OFF_APP_WINDOWS, 0x108),
        (OFF_WINDOW_CONTENT_MASK_LEN, MASK_LEN),
    ] {
        locators.struct_offsets.insert(key.to_owned(), offset);
    }
    install_window_redraw_from_locators(0x7FF0_0000_0000, &locators, Some);
    clear_committed_hitboxes();
    set_picker_active_fast(true);

    let id = "sunrise-click-demo-77";
    let mut interactivity = vec![0u64; 256];
    let id_offset = sunrise_gpui::dom_mutations::INTERACTIVITY_ELEMENT_ID_OFFSET / 8;
    let element_id = make_element_id_name_40(id);
    unsafe {
        std::ptr::copy_nonoverlapping(
            (&raw const element_id).cast::<u8>(),
            interactivity.as_mut_ptr().add(id_offset).cast(),
            40,
        );
    }
    let mut div = vec![0u64; 64];
    div[0] = DRAWABLE_DIV_STATE_READY as u64;
    div[DRAWABLE_DIV_INTERACTIVITY_OFFSET / 8] = interactivity.as_ptr() as u64;
    let bounds = [10.0f32, 90.0, 100.0, 40.0];
    unsafe {
        let at = div.as_mut_ptr().cast::<u8>().add(DRAWABLE_DIV_BOUNDS_OFFSET);
        at.cast::<[f32; 4]>().write_unaligned(bounds);
    }
    let mut window = vec![0u64; 0x5000 / 8];
    let mut paint = |masks: &[[f32; 4]]| {
        window[MASK_LEN / 8] = masks.len() as u64;
        window[MASK_LEN / 8 - 1] = masks.as_ptr() as u64;
        unsafe {
            sunrise_div_prepaint_detour(
                std::ptr::null_mut(),
                div.as_mut_ptr().cast(),
                window.as_mut_ptr().cast::<c_void>(),
                std::ptr::null_mut(),
            );
        }
        [100.0, 120.0].map(|y| hit_test_native_clickable(50.0, y).as_deref() == Some(id))
    };

    assert_eq!(paint(&[]), [true, true]);
    // The message list ends at 110, and the composer is below it.
    assert_eq!(paint(&[[0.0, 0.0, 900.0, 700.0], [0.0, 0.0, 900.0, 110.0]]), [true, false]);
    assert_eq!(paint(&[[0.0, 0.0, 900.0, 80.0]]), [false, false]);

    set_picker_active_fast(false);
    clear_window_redraw_for_tests();
    clear_committed_hitboxes();
}

#[test]
fn slots_of_two_plugins_with_the_same_handler_number_keep_apart() {
    let _guard = GLOBAL_DETOUR_TEST_LOCK.lock();
    use parking_lot::Mutex;
    use sunrise_gpui::interaction::{
        dispatch_registered_target, register_handler_owner, register_owned_ui_event_sink,
    };
    use sunrise_gpui::splicer::{SimulatedPhoenixHostOps, VNodeMaterializer};
    use sunrise_gpui::theme_tokens::current_live_tokens;

    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = events.clone();
    register_owned_ui_event_sink(move |event| sink.lock().push((event.plugin_id, event.handler_id)));
    let host = Arc::new(SimulatedPhoenixHostOps::default());
    let materializer = VNodeMaterializer::new(host.clone(), StyleRefinementPatcher::canonical());
    let nodes = [UiNode {
        id: 1,
        widget_type: WidgetType::Button {
            label: "Show".to_owned(),
            variant: "primary".to_owned(),
            disabled: false,
        },
        on_click: Some(1000),
        ..Default::default()
    }];
    for plugin in ["message-logger", "silent-typing"] {
        register_handler_owner(1000, plugin);
        let elem = materializer
            .materialize_tree_live(
                &*host,
                &nodes,
                1,
                Some(plugin),
                &current_live_tokens(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
            .expect("slot");
        host.release_any_element(elem);
    }
    assert!(dispatch_registered_target("sunrise-click-message-logger-1000", None));
    assert!(dispatch_registered_target("sunrise-click-silent-typing-1000", None));
    assert_eq!(
        *events.lock(),
        [("message-logger".to_owned(), 1000), ("silent-typing".to_owned(), 1000)]
    );
}

#[test]
fn a_select_can_be_used_with_the_keyboard() {
    let _guard = GLOBAL_DETOUR_TEST_LOCK.lock();
    use sunrise_gpui::native_settings::{
        NativePluginRow, NativePluginSettingItem, NativeSettingsPageSnapshot,
        build_settings_page, deactivate_sunrise_settings_page, dispatch_native_settings_hit,
        open_select_id, reset_settings_ui_state_for_tests,
        update_native_settings_snapshot,
    };
    use sunrise_gpui::interaction::set_disabled;
    use sunrise_gpui::prepaint::{clear_committed_hitboxes, record_native_hitbox_for_frame};
    use sunrise_gpui::theme_tokens::{current_live_tokens, set_reduced_motion_override_for_tests};
    use sunrise_gpui::wndproc::{
        InputRouter, global_input_router, handle_native_pointer_message,
        intercept_queued_message_with_mods, register_global_input_router, sunrise_wndproc,
    };
    use sunrise_gpui::ui_kit::{RetainedNode, UiContent, resolve_node_tree};
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        MSG, WM_CHAR, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL,
    };

    fn has_text(node: &RetainedNode, text: &str) -> bool {
        matches!(&node.content, UiContent::Text(t) if t == text)
            || node.children.iter().any(|child| has_text(child, text))
    }

    /// Options with the border that only the keyboard gives them.
    fn find_highlighted(node: &RetainedNode, found: &mut Vec<String>) {
        let has_border = node.style.visual.border_widths.is_some_and(|b| b.top > 0.0);
        if has_border && node.id.contains("select-opt") {
            found.push(node.id.clone());
        }
        for child in &node.children {
            find_highlighted(child, found);
        }
    }

    const FIELD: &str = "sunrise-modal-select-trigger-demo__format";
    const DOWN: u32 = 0x28;
    const END: u32 = 0x23;
    const HOME: u32 = 0x24;
    const ESCAPE: u32 = 0x1B;
    const ENTER: u32 = 0x0D;

    if global_input_router().is_none() {
        register_global_input_router(Arc::new(parking_lot::Mutex::new(
            InputRouter::new(),
        )));
    }
    reset_settings_ui_state_for_tests();
    clear_committed_hitboxes();
    set_reduced_motion_override_for_tests(Some(true));
    let labels = ["Alpha", "Beta", "Bravo", "Delta", "Echo", "Foxtrot", "Golf"];
    update_native_settings_snapshot(NativeSettingsPageSnapshot {
        plugins: vec![NativePluginRow {
            id: "demo".into(),
            name: "Demo".into(),
            enabled: true,
            settings: vec![NativePluginSettingItem {
                key: "format".into(),
                label: "Format".into(),
                select_options: labels.iter().map(|l| (l.to_lowercase(), (*l).into())).collect(),
                selected_value: "beta".into(),
                ..Default::default()
            }],
            ..Default::default()
        }],
        ..Default::default()
    });
    open_settings_page_for_tests();
    assert!(dispatch_native_settings_hit("sunrise-plugin-gear-demo"));
    let render = || {
        resolve_node_tree(&current_live_tokens(), build_settings_page(), SunriseCaps::empty())
    };
    let shows = |label: &str| {
        render().contains_id(&format!(
            "sunrise-modal-select-opt-demo__format__{}",
            label.to_lowercase()
        ))
    };
    let send = |message: u32, code: u32| {
        let mut msg = MSG { message, wParam: WPARAM(code as usize), ..Default::default() };
        let taken = intercept_queued_message_with_mods(&mut msg, false, false, false);
        let _ = render();
        taken
    };
    let click_only = |x: i32| {
        for message in [WM_LBUTTONDOWN, WM_LBUTTONUP] {
            let at = LPARAM((20 << 16 | x) as isize);
            handle_native_pointer_message(HWND::default(), message, WPARAM(0), at, 1.0);
        }
    };
    let click = |x: i32| {
        click_only(x);
        let _ = render();
    };
    let _ = render();
    record_native_hitbox_for_frame(FIELD, ClipRectF::new(10.0, 10.0, 200.0, 50.0));
    assert!(!send(WM_KEYDOWN, DOWN), "a select that was never clicked takes no keys");

    click(20);
    assert_eq!(open_select_id().as_deref(), Some("demo__format"));
    assert!(shows("Alpha") && shows("Golf"));

    // Five rows are in view.
    assert!(send(WM_KEYDOWN, END));
    assert!(shows("Golf") && shows("Bravo") && !shows("Beta"));
    assert!(send(WM_KEYDOWN, HOME));
    assert!(shows("Alpha") && !shows("Foxtrot"));

    assert!(send(WM_KEYDOWN, ESCAPE));
    assert_eq!(open_select_id(), None);

    // It still has the keyboard. The first key opens it on the selected option.
    assert!(send(WM_KEYDOWN, DOWN));
    assert!(send(WM_KEYDOWN, DOWN));
    assert!(send(WM_KEYDOWN, ENTER));
    assert_eq!(open_select_id(), None);
    let page = render();
    assert!(has_text(&page, "Bravo") && !has_text(&page, "Beta"));

    // Typing opens it on what starts with the letters.
    assert!(send(WM_CHAR, u32::from(b'f')));
    assert!(send(WM_CHAR, u32::from(b'o')));
    assert!(send(WM_KEYDOWN, ENTER));
    assert!(has_text(&render(), "Foxtrot"));

    // Keys can come faster than the page is drawn.
    let press = |code: u32| {
        let mut msg = MSG {
            message: WM_KEYDOWN,
            wParam: WPARAM(code as usize),
            ..Default::default()
        };
        assert!(intercept_queued_message_with_mods(&mut msg, false, false, false));
    };
    press(DOWN);
    press(DOWN);
    assert_eq!(open_select_id().as_deref(), Some("demo__format"));
    press(ENTER);
    press(ENTER);
    assert_eq!(open_select_id().as_deref(), Some("demo__format"));
    press(ESCAPE);
    assert_eq!(open_select_id(), None);
    let _ = render();

    // The same after a click.
    click_only(20);
    press(DOWN);
    assert_eq!(open_select_id().as_deref(), Some("demo__format"));
    click_only(20);
    assert_eq!(open_select_id(), None);
    press(DOWN);
    assert_eq!(open_select_id().as_deref(), Some("demo__format"));
    press(ESCAPE);
    let _ = render();

    // A disabled one takes neither clicks nor keys.
    set_disabled(FIELD, true);
    assert!(!send(WM_KEYDOWN, DOWN));
    click_only(400);
    set_disabled(FIELD, true);
    click_only(20);
    set_disabled(FIELD, false);
    assert!(!send(WM_KEYDOWN, DOWN), "it must not get the keyboard");
    assert_eq!(open_select_id(), None);
    click(20);
    press(ESCAPE);

    // The wheel scrolls by a row, however fine its steps are, and only on this page.
    press(DOWN);
    press(HOME);
    let _ = render();
    let wheel = |delta: i16| {
        let turned = WPARAM((delta as u16 as usize) << 16);
        let taken =
            handle_native_pointer_message(HWND::default(), WM_MOUSEWHEEL, turned, LPARAM(0), 1.0);
        let _ = render();
        taken
    };
    assert!(wheel(-60) && shows("Alpha"));
    assert!(wheel(-60) && !shows("Alpha") && shows("Foxtrot") && !shows("Golf"));
    assert!(wheel(-1200) && shows("Golf") && shows("Bravo") && !shows("Beta"));

    // The pointer takes the highlight away, but not if Windows only repeats where it is.
    let highlighted = || {
        let mut found = Vec::new();
        find_highlighted(&render(), &mut found);
        found
    };
    let move_mouse = |x: isize| unsafe {
        sunrise_wndproc(HWND::default(), WM_MOUSEMOVE, WPARAM(0), LPARAM(300 << 16 | x))
    };
    move_mouse(700);
    press(END);
    assert_eq!(highlighted(), ["sunrise-modal-select-opt-demo__format__golf"]);
    move_mouse(700);
    assert_eq!(highlighted().len(), 1);
    move_mouse(701);
    assert_eq!(highlighted().len(), 0);
    press(ESCAPE);
    let _ = render();

    click(400);
    assert!(!send(WM_KEYDOWN, DOWN));

    deactivate_sunrise_settings_page();
    clear_committed_hitboxes();
    reset_settings_ui_state_for_tests();
    set_reduced_motion_override_for_tests(None);
}

#[test]
fn the_list_of_a_select_stays_in_the_window() {
    let _guard = GLOBAL_DETOUR_TEST_LOCK.lock();
    use sunrise_abi::LengthValue;
    use sunrise_gpui::interaction::record_measured_anchor;
    use sunrise_gpui::native_settings::{
        NativeSettingsPageSnapshot, build_settings_page, dispatch_native_settings_hit,
        reset_settings_ui_state_for_tests, update_native_settings_snapshot,
    };
    use sunrise_gpui::ui_kit::RetainedNode;

    const FIELD: &str = "sunrise-filter-dropdown-trigger";
    fn find<'a>(node: &'a RetainedNode, id: &str) -> Option<&'a RetainedNode> {
        if node.id == id {
            return Some(node);
        }
        node.children.iter().find_map(|child| find(child, id))
    }

    reset_settings_ui_state_for_tests();
    update_native_settings_snapshot(NativeSettingsPageSnapshot::default());
    // The page ends 50 px above the end of the window.
    record_measured_anchor("user-settings-content", ClipRectF::new(300.0, 0.0, 1100.0, 800.0));
    record_measured_anchor("sunrise-native-page-host", ClipRectF::new(340.0, 100.0, 1060.0, 750.0));
    assert!(dispatch_native_settings_hit(FIELD));
    let list_at = |field_top: f32| {
        record_measured_anchor(FIELD, ClipRectF::new(340.0, field_top, 540.0, field_top + 40.0));
        let page = build_settings_page();
        let list = find(&page, &format!("sunrise-select-list-{FIELD}")).unwrap();
        let px = |length: Option<LengthValue>| match length {
            Some(LengthValue::Px(px)) => px,
            other => panic!("not in pixels: {other:?}"),
        };
        let taffy = &list.style.taffy;
        let top = px(taffy.inset.unwrap()[0]) + 100.0;
        (top, top + px(taffy.height))
    };

    let (top, bottom) = list_at(200.0);
    assert!(top > 240.0 && bottom < 800.0);
    let height = bottom - top;
    // There is just not enough room below it.
    let (top, bottom) = list_at(800.0 - 40.0 - height);
    assert!(top >= 0.0 && bottom < 800.0 - 40.0 - height, "{top} {bottom}");

    reset_settings_ui_state_for_tests();
    // As if nothing had been measured.
    for id in ["user-settings-content", "sunrise-native-page-host"] {
        record_measured_anchor(id, ClipRectF::new(0.0, 0.0, 720.0, 720.0));
    }
}

#[test]
fn marketplace_sorts_by_release() {
    let _guard = GLOBAL_DETOUR_TEST_LOCK.lock();
    use sunrise_gpui::native_settings::{
        NativeMarketplaceEntry, NativeSettingsPageSnapshot, SunriseSettingsTab,
        build_settings_page, dispatch_native_settings_hit, open_select_id,
        reset_settings_ui_state_for_tests, set_active_settings_tab,
        update_native_settings_snapshot,
    };
    use sunrise_gpui::ui_kit::{RetainedNode, UiContent};

    fn walk(node: &RetainedNode, ids: &mut Vec<String>, texts: &mut Vec<String>) {
        ids.extend(node.id.strip_prefix("sunrise-market-open-").map(str::to_owned));
        if let UiContent::Text(text) = &node.content {
            texts.push(text.clone());
        }
        for child in &node.children {
            walk(child, ids, texts);
        }
    }
    let shown = || {
        let (mut ids, mut texts) = (Vec::new(), Vec::new());
        walk(&build_settings_page(), &mut ids, &mut texts);
        (ids, texts)
    };
    let press = |id: &str| assert!(dispatch_native_settings_hit(id), "{id} does nothing");
    let entry = |id: &str, released_at: &str| NativeMarketplaceEntry {
        id: id.into(),
        name: id.into(),
        released_at: released_at.into(),
        ..Default::default()
    };

    reset_settings_ui_state_for_tests();
    update_native_settings_snapshot(NativeSettingsPageSnapshot {
        marketplace: vec![
            entry("a", "2026-12-23T21:27:38Z"),
            entry("b", "2026-12-23T02:28:16Z"),
            entry("c", "2027-01-04T10:00:00Z"),
            entry("d", "2026-12-23T21:27:38Z"),
            entry("gone", ""),
        ],
        ..Default::default()
    });
    set_active_settings_tab(SunriseSettingsTab::Marketplace);
    let (ids, texts) = shown();
    assert_eq!(ids, ["a", "b", "c", "d", "gone"]);
    assert!(!texts.iter().any(|text| text == "Jan 4, 2027"));

    press("sunrise-filter-dropdown-trigger");
    press("sunrise-sort-dropdown-trigger");
    assert_eq!(open_select_id().as_deref(), Some("sort"));
    press("sunrise-dropdown-item-sort-newest");
    assert_eq!(open_select_id(), None);
    let (ids, texts) = shown();
    assert_eq!(ids, ["c", "a", "d", "b", "gone"]);
    assert!(texts.iter().any(|text| text == "Jan 4, 2027"));

    press("sunrise-tab-plugins");
    press("sunrise-tab-marketplace");
    assert_eq!(shown().0, ["c", "a", "d", "b", "gone"]);
    press("sunrise-dropdown-item-sort-name");
    assert_eq!(shown().0, ["a", "b", "c", "d", "gone"]);
    reset_settings_ui_state_for_tests();
}

#[test]
fn nothing_scrolls_behind_a_dialog() {
    let _guard = GLOBAL_DETOUR_TEST_LOCK.lock();
    use sunrise_gpui::interaction::record_measured_anchor;
    use sunrise_gpui::native_settings::{
        NativePluginRow, NativePluginSettingItem, NativeSettingsPageSnapshot,
        build_settings_page, deactivate_sunrise_settings_page, dispatch_native_settings_hit,
        reset_settings_ui_state_for_tests, update_native_settings_snapshot,
    };
    use sunrise_gpui::ui_kit::RetainedNode;
    use sunrise_gpui::wndproc::{
        InputRouter, global_input_router, handle_native_pointer_message,
        intercept_queued_message_with_mods, register_global_input_router,
    };
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{MSG, WM_KEYDOWN, WM_MOUSEWHEEL};

    fn blocks_scroll(node: &RetainedNode, id: &str) -> Option<bool> {
        if node.id == id {
            return Some(node.blocks_scroll);
        }
        node.children.iter().find_map(|child| blocks_scroll(child, id))
    }
    let page_blocks = |id: &str| blocks_scroll(&build_settings_page(), id);
    let wheel_at = |x: isize| {
        let turned = WPARAM((-120i16 as u16 as usize) << 16);
        let at = LPARAM(400 << 16 | x);
        handle_native_pointer_message(HWND::default(), WM_MOUSEWHEEL, turned, at, 1.0)
    };
    let press = |code: usize, ctrl: bool| {
        let mut msg = MSG { message: WM_KEYDOWN, wParam: WPARAM(code), ..Default::default() };
        intercept_queued_message_with_mods(&mut msg, ctrl, false, false)
    };
    const END: usize = 0x23;
    const HOME: usize = 0x24;
    const PAGE_DOWN: usize = 0x22;
    const PANE: &str = "user-settings-content";

    if global_input_router().is_none() {
        register_global_input_router(Arc::new(parking_lot::Mutex::new(InputRouter::new())));
    }
    reset_settings_ui_state_for_tests();
    update_native_settings_snapshot(NativeSettingsPageSnapshot {
        plugins: vec![NativePluginRow {
            id: "demo".into(),
            name: "Demo".into(),
            enabled: true,
            settings: vec![NativePluginSettingItem {
                key: "mode".into(),
                select_options: vec![("a".into(), "A".into()), ("b".into(), "B".into())],
                selected_value: "a".into(),
                ..Default::default()
            }],
            ..Default::default()
        }],
        ..Default::default()
    });
    open_settings_page_for_tests();
    record_measured_anchor(PANE, ClipRectF::new(300.0, 0.0, 1100.0, 800.0));

    assert!(!wheel_at(100) && !wheel_at(700) && !press(END, false) && !press(HOME, false));
    assert!(dispatch_native_settings_hit("sunrise-filter-dropdown-trigger"));
    assert_eq!(page_blocks("sunrise-dropdown-scrim"), Some(false));

    assert!(dispatch_native_settings_hit("sunrise-plugin-gear-demo"));
    assert_eq!(page_blocks("sunrise-modal-scrim"), Some(true));
    assert_eq!(page_blocks("sunrise-modal-card"), Some(false));
    assert!(wheel_at(100), "the sidebar does not scroll");
    assert!(!wheel_at(700), "the dialog does");
    assert!(press(END, false) && press(HOME, false));
    assert!(!press(END, true) && !press(PAGE_DOWN, false));
    assert!(dispatch_native_settings_hit("sunrise-modal-select-trigger-demo__mode"));
    assert_eq!(page_blocks("sunrise-dropdown-scrim"), Some(true));

    assert!(dispatch_native_settings_hit("sunrise-modal-close"));
    assert!(!wheel_at(100) && !press(END, false));

    deactivate_sunrise_settings_page();
    reset_settings_ui_state_for_tests();
    record_measured_anchor(PANE, ClipRectF::new(0.0, 0.0, 720.0, 720.0));
}

#[test]
fn github_links_only_contain_what_belongs_in_them() {
    use sunrise_gpui::native_settings::{
        NativeMarketplaceEntry, plugin_source_url, report_plugin_url,
    };
    let package = |id: &str, source_path: &str| NativeMarketplaceEntry {
        id: id.into(),
        version: "1.2.0&x=#".into(),
        source_path: source_path.into(),
        ..Default::default()
    };
    assert_eq!(
        report_plugin_url(&package("clear-urls", ""), "2.0.101989"),
        "https://github.com/Tensor-M/DiscordSunrise/issues/new?template=plugin-report.yml\
         &title=Report+clear-urls&plugin=clear-urls&version=1.2.0x&discord=2.0.101989"
    );
    assert_eq!(
        plugin_source_url(&package("a", "plugins/community/a")).as_deref(),
        Some("https://github.com/Tensor-M/DiscordSunrise/tree/main/plugins/community/a")
    );
    for path in ["", "crates", "plugins/../crates", "plugins/a?b", "https://example.com"] {
        assert_eq!(plugin_source_url(&package("a", path)), None, "{path}");
    }
}

#[test]
fn live_phoenix_host_ops_resolve_rejects_oversized_div_and_style_structs() {
    use sunrise_abi::{
        OFF_DIV_CHILDREN, OFF_DIV_SIZE, OFF_STYLE_SIZE, RVA_GPUI_DIV_INTO_ANY, RVA_GPUI_DIV_NEW,
        RVA_GPUI_STYLE_DEFAULT, RVA_TRACKING_ALLOC, RVA_TRACKING_DEALLOC,
    };
    use sunrise_gpui::error::GpuiError;
    use sunrise_gpui::splicer::{LivePhoenixHostOps, PHOENIX_DIV_SIZE};

    let base_locators = || {
        let mut locators = LocatorTable::default();
        locators
            .struct_offsets
            .insert(OFF_DIV_CHILDREN.to_owned(), PHOENIX_DIV_CHILDREN_DEFAULT_OFFSET);
        locators
            .struct_offsets
            .insert(OFF_DIV_SIZE.to_owned(), PHOENIX_DIV_SIZE);
        locators
            .struct_offsets
            .insert(OFF_STYLE_SIZE.to_owned(), STYLE_REFINEMENT_SIZE);
        locators.rvas.insert(RVA_GPUI_DIV_NEW.to_owned(), 0x1000);
        locators.rvas.insert(RVA_GPUI_DIV_INTO_ANY.to_owned(), 0x2000);
        locators
            .rvas
            .insert(RVA_GPUI_STYLE_DEFAULT.to_owned(), 0x3000);
        locators.rvas.insert(RVA_TRACKING_ALLOC.to_owned(), 0x4000);
        locators
            .rvas
            .insert(RVA_TRACKING_DEALLOC.to_owned(), 0x5000);
        locators
    };

    assert!(LivePhoenixHostOps::resolve(0x1000_0000, &base_locators()).is_ok());

    for bad_div_size in [PHOENIX_DIV_SIZE - 8, PHOENIX_DIV_SIZE + 8, 512] {
        let mut locators = base_locators();
        locators
            .struct_offsets
            .insert(OFF_DIV_SIZE.to_owned(), bad_div_size);
        let err = LivePhoenixHostOps::resolve(0x1000_0000, &locators)
            .err()
            .expect("must reject mismatched Div size");
        assert!(
            matches!(err, GpuiError::MissingLocator(_)),
            "expected MissingLocator for div_size={bad_div_size}, got {err:?}"
        );
    }

    for bad_style_size in [STYLE_REFINEMENT_SIZE - 8, STYLE_REFINEMENT_SIZE + 8, 1024] {
        let mut locators = base_locators();
        locators
            .struct_offsets
            .insert(OFF_STYLE_SIZE.to_owned(), bad_style_size);
        let err = LivePhoenixHostOps::resolve(0x1000_0000, &locators)
            .err()
            .expect("must reject mismatched StyleRefinement size");
        assert!(
            matches!(err, GpuiError::MissingLocator(_)),
            "expected MissingLocator for style_size={bad_style_size}, got {err:?}"
        );
    }
}

#[test]
fn unaligned_div_buf_supports_inline_rotation_spill_and_clear() {
    use sunrise_gpui::dom_mutations::{
        clear_children_of_phoenix_div, insert_child_into_phoenix_div, read_div_children,
    };
    use sunrise_gpui::splicer::{PHOENIX_DIV_SIZE, PhoenixAnyElement};

    let host = SimulatedPhoenixHostOps::new(PHOENIX_DIV_CHILDREN_DEFAULT_OFFSET);
    #[repr(C, align(8))]
    struct PaddedUnalignedBuf([u8; PHOENIX_DIV_SIZE + 1]);
    let mut backing = PaddedUnalignedBuf([0u8; PHOENIX_DIV_SIZE + 1]);
    let div_buf: &mut [u8; PHOENIX_DIV_SIZE] = (&mut backing.0[1..]).try_into().unwrap();
    assert_ne!((div_buf.as_ptr() as usize) % 8, 0, "buffer must be unaligned");

    host.gpui_div_new(div_buf);

    let mk_child = |tag: usize| PhoenixAnyElement {
        arena_token: tag,
        element_ptr: 0,
        vtable_ptr: 0,
        reserved: 0,
    };

    insert_child_into_phoenix_div(&host, div_buf, 0, mk_child(10)).expect("insert first inline");
    insert_child_into_phoenix_div(&host, div_buf, 0, mk_child(20)).expect("rotate inline to front");
    let inline_children = read_div_children(&host, div_buf);
    assert_eq!(
        inline_children
            .iter()
            .map(|c| c.arena_token)
            .collect::<Vec<_>>(),
        vec![20, 10]
    );

    insert_child_into_phoenix_div(&host, div_buf, 1, mk_child(30)).expect("spill and insert mid");
    let spilled_children = read_div_children(&host, div_buf);
    assert_eq!(
        spilled_children
            .iter()
            .map(|c| c.arena_token)
            .collect::<Vec<_>>(),
        vec![20, 30, 10]
    );

    clear_children_of_phoenix_div(&host, div_buf);
    assert!(read_div_children(&host, div_buf).is_empty());

    let elem = host.gpui_div_into_any(div_buf);
    host.release_any_element(elem);
    assert_eq!(host.read_live_bytes(), 0);
}

#[test]
fn spilled_smallvec_null_and_bounds_corruption_are_rejected_safely() {
    use sunrise_gpui::dom_mutations::{clear_children_of_phoenix_div, read_div_children};
    use sunrise_gpui::error::GpuiError;
    use sunrise_gpui::splicer::{
        PHOENIX_DIV_CHILDREN_TAG_OFFSET, PHOENIX_DIV_SIZE, PhoenixAnyElement,
        push_child_into_phoenix_div,
    };

    let host = SimulatedPhoenixHostOps::new(PHOENIX_DIV_CHILDREN_DEFAULT_OFFSET);
    let off = PHOENIX_DIV_CHILDREN_DEFAULT_OFFSET;
    let write_spilled_header = |div_buf: &mut [u8; PHOENIX_DIV_SIZE], ptr: usize, len: usize, tag: usize| {
        div_buf.fill(0);
        unsafe {
            std::ptr::write_unaligned(div_buf.as_mut_ptr().add(off) as *mut usize, ptr);
            std::ptr::write_unaligned(div_buf.as_mut_ptr().add(off + 8) as *mut usize, len);
            std::ptr::write_unaligned(
                div_buf.as_mut_ptr().add(PHOENIX_DIV_CHILDREN_TAG_OFFSET) as *mut usize,
                tag,
            );
        }
    };

    // 1. Null spilled pointer with len < cap must error without writing or allocating.
    let mut div_buf = [0u8; PHOENIX_DIV_SIZE];
    write_spilled_header(&mut div_buf, 0, 1, 4);
    let err = push_child_into_phoenix_div(&host, &mut div_buf, PhoenixAnyElement::empty())
        .expect_err("null spilled ptr must fail");
    assert!(matches!(err, GpuiError::Slot(_)));
    assert_eq!(host.read_live_bytes(), 0);
    let len_after =
        unsafe { std::ptr::read_unaligned(div_buf.as_ptr().add(off + 8) as *const usize) };
    assert_eq!(len_after, 1);

    // 2. Non-null spilled pointer with len > cap must error without writing or allocating.
    let mut dummy_slots = [PhoenixAnyElement::empty(); 4];
    let dummy_ptr = dummy_slots.as_mut_ptr() as usize;
    write_spilled_header(&mut div_buf, dummy_ptr, 5, 4);
    let err = push_child_into_phoenix_div(&host, &mut div_buf, PhoenixAnyElement::empty())
        .expect_err("len > cap must fail");
    assert!(matches!(err, GpuiError::Slot(_)));
    assert_eq!(host.read_live_bytes(), 0);
    assert!(read_div_children(&host, &div_buf).is_empty());

    // 3. Capacity growth overflow must fail cleanly without allocating.
    write_spilled_header(&mut div_buf, dummy_ptr, usize::MAX, usize::MAX);
    let err = push_child_into_phoenix_div(&host, &mut div_buf, PhoenixAnyElement::empty())
        .expect_err("capacity overflow must fail");
    assert!(matches!(err, GpuiError::AllocatorUnavailable(_)));
    assert_eq!(host.read_live_bytes(), 0);

    // 4. clear_children_of_phoenix_div skips corrupted spilled headers without OOB reads.
    write_spilled_header(&mut div_buf, 0, 2, 4);
    clear_children_of_phoenix_div(&host, &mut div_buf);
    assert_eq!(host.released_count(), 0);
    assert!(read_div_children(&host, &div_buf).is_empty());

    write_spilled_header(&mut div_buf, dummy_ptr, 10, 4);
    clear_children_of_phoenix_div(&host, &mut div_buf);
    assert_eq!(host.released_count(), 0);
    assert!(read_div_children(&host, &div_buf).is_empty());

    write_spilled_header(&mut div_buf, dummy_ptr, 5000, 5000);
    clear_children_of_phoenix_div(&host, &mut div_buf);
    assert_eq!(host.released_count(), 0);
    assert!(read_div_children(&host, &div_buf).is_empty());
}

fn collect_shape_colors(shape: &epaint::Shape, out: &mut Vec<egui::Color32>) {
    match shape {
        epaint::Shape::Vec(shapes) => {
            for s in shapes {
                collect_shape_colors(s, out);
            }
        }
        epaint::Shape::Rect(rect) => {
            out.push(rect.fill);
            out.push(rect.stroke.color);
        }
        epaint::Shape::Text(text) => {
            out.push(text.fallback_color);
            for section in &text.galley.job.sections {
                out.push(section.format.color);
            }
        }
        epaint::Shape::Circle(circle) => {
            out.push(circle.fill);
            out.push(circle.stroke.color);
        }
        epaint::Shape::Path(path) => {
            out.push(path.fill);
            if let epaint::ColorMode::Solid(c) = path.stroke.color {
                out.push(c);
            }
        }
        epaint::Shape::LineSegment { stroke, .. } => {
            if let epaint::ColorMode::Solid(c) = stroke.color {
                out.push(c);
            }
        }
        _ => {}
    }
}

#[test]
fn overlay_renderer_resolves_colors_from_passed_theme_tokens() {
    use egui::{Color32, Context, Pos2, RawInput, Rect, Vec2};
    use sunrise_gpui::d3d11_renderer::{
        ScissorUiBatch, color_value_to_egui, render_scissor_ui_batches_in_egui,
    };

    let mut tokens = ManaThemeTokens::default();
    let custom_brand = [11u8, 22, 33, 255];
    let custom_override = [44u8, 55, 66, 220];
    let rgba_direct = [12u8, 34, 56, 200];
    let fallback = Color32::from_rgba_unmultiplied(77, 88, 99, 255);

    tokens.brand_experiment = custom_brand;
    tokens
        .custom_overrides
        .insert("custom_overlay_pill".to_owned(), custom_override);

    assert_eq!(
        color_value_to_egui(&ColorValue::Rgba(12, 34, 56, 200), &tokens, fallback),
        Color32::from_rgba_unmultiplied(12, 34, 56, 200)
    );
    assert_eq!(
        color_value_to_egui(
            &ColorValue::Token("brand_experiment".to_owned()),
            &tokens,
            fallback,
        ),
        Color32::from_rgba_unmultiplied(11, 22, 33, 255)
    );
    assert_eq!(
        color_value_to_egui(
            &ColorValue::Token("custom_overlay_pill".to_owned()),
            &tokens,
            fallback,
        ),
        Color32::from_rgba_unmultiplied(44, 55, 66, 220)
    );
    assert_eq!(
        color_value_to_egui(
            &ColorValue::Token("nonexistent_overlay_token".to_owned()),
            &tokens,
            fallback,
        ),
        fallback
    );

    let batches = [ScissorUiBatch {
        slot_id: "test-slot".to_owned(),
        target_id: 42,
        anchor_bounds: ClipRectF::new(10.0, 10.0, 400.0, 200.0),
        content_mask: ClipRectF::new(0.0, 0.0, 640.0, 480.0),
        root: 1,
        nodes: vec![
            UiNode {
                id: 1,
                widget_type: WidgetType::Column,
                style: StyleProps::default(),
                children: vec![2, 3, 4, 5],
                ..Default::default()
            },
            UiNode {
                id: 2,
                widget_type: WidgetType::Box,
                style: StyleProps {
                    bg: Some(ColorValue::Rgba(
                        rgba_direct[0],
                        rgba_direct[1],
                        rgba_direct[2],
                        rgba_direct[3],
                    )),
                    ..Default::default()
                },
                children: vec![6],
                ..Default::default()
            },
            UiNode {
                id: 3,
                widget_type: WidgetType::Box,
                style: StyleProps {
                    bg: Some(ColorValue::Token("brand_experiment".to_owned())),
                    ..Default::default()
                },
                children: vec![7],
                ..Default::default()
            },
            UiNode {
                id: 4,
                widget_type: WidgetType::Box,
                style: StyleProps {
                    bg: Some(ColorValue::Token("custom_overlay_pill".to_owned())),
                    ..Default::default()
                },
                children: vec![8],
                ..Default::default()
            },
            UiNode {
                id: 5,
                widget_type: WidgetType::Text("fallback-text".to_owned()),
                style: StyleProps {
                    fg: Some(ColorValue::Token("nonexistent_overlay_token".to_owned())),
                    ..Default::default()
                },
                ..Default::default()
            },
            UiNode {
                id: 6,
                widget_type: WidgetType::Text("rgba".to_owned()),
                ..Default::default()
            },
            UiNode {
                id: 7,
                widget_type: WidgetType::Text("token".to_owned()),
                ..Default::default()
            },
            UiNode {
                id: 8,
                widget_type: WidgetType::Text("override".to_owned()),
                ..Default::default()
            },
        ],
    }];

    let ctx = Context::default();
    let make_input = |time: f64| RawInput {
        time: Some(time),
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(640.0, 480.0))),
        ..Default::default()
    };
    let _ = ctx.run(make_input(0.0), |ctx| {
        let mut on_event = |_, _| {};
        render_scissor_ui_batches_in_egui(ctx, &batches, &tokens, &mut on_event);
    });
    let out = ctx.run(make_input(1.0), |ctx| {
        let mut on_event = |_, _| {};
        render_scissor_ui_batches_in_egui(ctx, &batches, &tokens, &mut on_event);
    });

    let mut colors = Vec::new();
    for clipped in &out.shapes {
        collect_shape_colors(&clipped.shape, &mut colors);
    }

    let expected_rgba = Color32::from_rgba_unmultiplied(12, 34, 56, 200);
    let expected_brand = Color32::from_rgba_unmultiplied(11, 22, 33, 255);
    let expected_override = Color32::from_rgba_unmultiplied(44, 55, 66, 220);
    let expected_fallback_fg = Color32::from_rgb(242, 243, 245);
    let default_brand = Color32::from_rgba_unmultiplied(88, 101, 242, 255);

    assert!(colors.contains(&expected_rgba), "RGBA bg must be rendered");
    assert!(
        colors.contains(&expected_brand),
        "snapshot brand_experiment token must be rendered"
    );
    assert!(
        !colors.contains(&default_brand),
        "default/global brand_experiment must not override passed snapshot"
    );
    assert!(
        colors.contains(&expected_override),
        "snapshot custom_overrides token must be rendered"
    );
    assert!(
        colors.contains(&expected_fallback_fg),
        "unknown token must fall back to default fg Color32"
    );
}

fn new_underlay_renderer() -> (ID3D11DeviceContext, D3D11UnderlayRenderer) {
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::Graphics::Direct3D::{
        D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL_11_0,
        D3D_FEATURE_LEVEL_11_1,
    };
    use windows::Win32::Graphics::Direct3D11::{
        D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice, ID3D11Device,
    };
    use windows::Win32::Graphics::Dxgi::{IDXGIAdapter, IDXGIDevice, IDXGIFactory2};
    use windows::core::Interface;

    let levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
    let mut created = None;
    for driver in [D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP] {
        let mut device: Option<ID3D11Device> = None;
        let mut context: Option<ID3D11DeviceContext> = None;
        let res = unsafe {
            D3D11CreateDevice(
                None,
                driver,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&levels),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
        };
        if res.is_ok() {
            if let (Some(d), Some(c)) = (device, context) {
                created = Some((d, c));
                break;
            }
        }
    }
    let (device, context) = created.expect("create D3D11 device (hardware or WARP)");
    let dxgi_device: IDXGIDevice = device.cast().expect("cast IDXGIDevice");
    let adapter: IDXGIAdapter = unsafe { dxgi_device.GetAdapter() }.expect("get IDXGIAdapter");
    let factory: IDXGIFactory2 = unsafe { adapter.GetParent() }.expect("get IDXGIFactory2");

    let renderer = D3D11UnderlayRenderer::new(device, context.clone(), &factory, 640, 360)
        .expect("create D3D11UnderlayRenderer");
    (context, renderer)
}

#[test]
fn underlay_render_borrows_animated_frame_without_buffer_reallocation() {
    let _detour_guard = GLOBAL_DETOUR_TEST_LOCK.lock();

    use sunrise_gpui::underlay::{DecodedWallpaperFrame, WallpaperFitMode};

    let (_, mut renderer) = new_underlay_renderer();

    let frame_w: u32 = 512;
    let frame_h: u32 = 512;
    let frame_byte_len = (frame_w as usize) * (frame_h as usize) * 4;

    let mut wallpaper = UnderlayWallpaper {
        id: 1,
        source_label: "animated-borrow-test.gif".to_owned(),
        frames: vec![
            DecodedWallpaperFrame {
                width: frame_w,
                height: frame_h,
                rgba_premultiplied: vec![0x40; frame_byte_len],
                delay_ms: 33,
            },
            DecodedWallpaperFrame {
                width: frame_w,
                height: frame_h,
                rgba_premultiplied: vec![0x80; frame_byte_len],
                delay_ms: 33,
            },
        ],
        current_frame: 0,
        elapsed_ms: 0,
        opacity: 0.85,
        blur_px: 2.0,
        fit_mode: WallpaperFitMode::Cover,
        dirty: true,
    };

    let original_ptrs: Vec<(*const u8, usize)> = wallpaper
        .frames
        .iter()
        .map(|f| (f.rgba_premultiplied.as_ptr(), f.rgba_premultiplied.capacity()))
        .collect();

    let tracker = LargeAllocTrackGuard::start(frame_byte_len);

    for pass in 0..6 {
        renderer
            .render(&mut wallpaper)
            .expect("underlay render pass");
        assert!(
            !wallpaper.dirty,
            "wallpaper.dirty must be cleared after render pass {pass}"
        );
        if pass % 2 == 0 {
            assert!(wallpaper.tick(33), "animated wallpaper should advance");
            assert!(wallpaper.dirty);
        } else {
            // Re-render same frame while dirty.
            wallpaper.dirty = true;
        }
    }

    // Edge case: zero opacity still clears dirty without cloning frame data.
    wallpaper.opacity = 0.0;
    wallpaper.dirty = true;
    renderer
        .render(&mut wallpaper)
        .expect("underlay render pass with zero opacity");
    assert!(!wallpaper.dirty);

    let (large_alloc_count, large_alloc_bytes) = tracker.stats();
    drop(tracker);

    assert_eq!(
        large_alloc_count, 0,
        "D3D11UnderlayRenderer::render must not clone or reallocate frame buffers ({large_alloc_bytes} bytes allocated)"
    );
    assert_eq!(large_alloc_bytes, 0);

    for (idx, (orig_ptr, orig_cap)) in original_ptrs.into_iter().enumerate() {
        assert_eq!(
            wallpaper.frames[idx].rgba_premultiplied.as_ptr(),
            orig_ptr,
            "frame {idx} buffer pointer changed"
        );
        assert_eq!(
            wallpaper.frames[idx].rgba_premultiplied.capacity(),
            orig_cap,
            "frame {idx} buffer capacity changed"
        );
    }

    // Edge case: empty wallpaper (current() == None) still clears dirty.
    wallpaper.clear();
    assert!(wallpaper.dirty);
    renderer
        .render(&mut wallpaper)
        .expect("underlay render pass with empty wallpaper");
    assert!(!wallpaper.dirty);
}

fn sampled_wallpaper_color(context: &ID3D11DeviceContext) -> [u8; 4] {
    use windows::Win32::Graphics::Direct3D11::{
        D3D11_CPU_ACCESS_READ, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_TEXTURE2D_DESC,
        D3D11_USAGE_STAGING, ID3D11Texture2D,
    };
    use windows::core::Interface;

    let mut bound = [None];
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    let mut copy = None;
    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
    unsafe {
        context.PSGetShaderResources(0, Some(&mut bound));
        let view = bound[0].as_ref().expect("the shader has a wallpaper");
        let texture: ID3D11Texture2D =
            view.GetResource().expect("get the resource").cast().expect("cast to a texture");
        texture.GetDesc(&mut desc);
        desc.Usage = D3D11_USAGE_STAGING;
        desc.BindFlags = 0;
        desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        let device = context.GetDevice().expect("get the device");
        device.CreateTexture2D(&desc, None, Some(&mut copy)).expect("create a readable copy");
        let copy = copy.expect("a readable copy");
        context.CopyResource(&copy, &texture);
        context.Map(&copy, 0, D3D11_MAP_READ, 0, Some(&mut mapped)).expect("map the copy");
        let color = mapped.pData.cast::<[u8; 4]>().read();
        context.Unmap(&copy, 0);
        color
    }
}

#[test]
fn a_new_wallpaper_of_the_same_size_replaces_the_old_one() {
    let _detour_guard = GLOBAL_DETOUR_TEST_LOCK.lock();
    let gpui = GpuiSubsystem::new(LocatorTable::default(), None);
    let folder = std::env::temp_dir().join(format!("sunrise-wallpapers-{}", std::process::id()));
    std::fs::create_dir_all(&folder).expect("make the folder");

    for end in ["png", "gif"] {
        let (context, mut renderer) = new_underlay_renderer();
        for (name, color) in [("red", [255, 0, 0, 255]), ("blue", [0, 0, 255, 255])] {
            let file = folder.join(format!("{name}.{end}"));
            let picture = |color| image::RgbaImage::from_pixel(4, 4, image::Rgba(color));
            if end == "gif" {
                let frames = [color, [0, 0, 0, 255]].map(|color| image::Frame::new(picture(color)));
                let out = std::fs::File::create(&file).expect("create the gif");
                image::codecs::gif::GifEncoder::new(out).encode_frames(frames).expect("write the gif");
            } else {
                picture(color).save(&file).expect("write the picture");
            }
            let mut sheet = CompiledStylesheet::default();
            sheet.id = "quick-css".to_owned();
            sheet.wallpaper = Some(WallpaperSpec {
                url_or_path: file.to_str().expect("a normal path").to_owned(),
                opacity: 1.0,
                blur_px: 0.0,
                animated: end == "gif",
            });
            gpui.upsert_stylesheet(sheet).expect("change the css");
            renderer.render(&mut gpui.underlay.write()).expect("render the wallpaper");
            assert_eq!(sampled_wallpaper_color(&context), color, "{name}.{end}");
        }
    }
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn a_wallpaper_that_did_not_change_is_not_uploaded_again() {
    let _detour_guard = GLOBAL_DETOUR_TEST_LOCK.lock();
    let mut png = Vec::new();
    image::RgbaImage::from_pixel(4, 4, image::Rgba([255, 0, 0, 255]))
        .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
        .expect("encode png");
    let spec = WallpaperSpec {
        url_or_path: "red.png".to_owned(),
        opacity: 1.0,
        blur_px: 0.0,
        animated: false,
    };
    let mut wallpaper = UnderlayWallpaper::load_from_bytes(&png, &spec).expect("decode png");
    let (context, mut renderer) = new_underlay_renderer();
    renderer.render(&mut wallpaper).expect("first render");

    wallpaper.frames[0].rgba_premultiplied.fill(0);
    wallpaper.dirty = true;
    renderer.render(&mut wallpaper).expect("second render");
    assert_eq!(sampled_wallpaper_color(&context), [255, 0, 0, 255]);
}

#[test]
fn batch_upsert_stylesheets_rebuilds_index_and_side_effects_once_preserving_cascade() {
    use sunrise_abi::LayerOrder;
    use sunrise_css::{CompileOptions, compile_stylesheet_with_options};

    // 1. ScopeTree::upsert_stylesheets: empty batch is a no-op; N-sheet batch rebuilds once.
    let mut tree = ScopeTree::new();
    let before_empty = tree.selector_index_rebuild_count();
    tree.upsert_stylesheets(Vec::new());
    assert_eq!(tree.selector_index_rebuild_count(), before_empty);

    let theme_sheet = compile_stylesheet_with_options(
        "@layer theme { :root { --bg-primary: #112233; } #card { padding: 4px; } }",
        &CompileOptions {
            id: "01-theme",
            default_layer: LayerOrder::Theme,
            ..CompileOptions::default()
        },
    );
    let user_sheet = compile_stylesheet_with_options(
        "@layer user { :root { --bg-primary: #445566; } #card { padding: 12px; } }",
        &CompileOptions {
            id: "02-user",
            default_layer: LayerOrder::User,
            ..CompileOptions::default()
        },
    );
    let extra_sheet = compile_stylesheet_with_options(
        "@layer plugin { #badge { padding: 2px; } }",
        &CompileOptions {
            id: "03-plugin",
            default_layer: LayerOrder::Plugin,
            ..CompileOptions::default()
        },
    );

    let before_batch = tree.selector_index_rebuild_count();
    tree.upsert_stylesheets(vec![theme_sheet.clone(), user_sheet.clone(), extra_sheet.clone()]);
    assert_eq!(
        tree.selector_index_rebuild_count() - before_batch,
        1,
        "ScopeTree::upsert_stylesheets must rebuild SelectorIndex exactly once"
    );
    assert_eq!(
        tree.list_stylesheet_ids(),
        vec![
            "01-theme".to_owned(),
            "02-user".to_owned(),
            "03-plugin".to_owned()
        ]
    );
    assert_eq!(tree.merged_stylesheet().rules.len(), 3);
    assert_eq!(
        tree.merged_stylesheet().tokens.get("--bg-primary").map(String::as_str),
        Some("#445566"),
        "User layer must override Theme layer in merged stylesheet"
    );

    // 2. GpuiSubsystem::upsert_stylesheets: empty batch is a no-op; N-sheet batch runs rebuild & side effects once.
    let sub = GpuiSubsystem::new(LocatorTable::default(), None);
    let sub_rebuilds_empty = sub.scope_tree.read().selector_index_rebuild_count();
    let sub_effects_empty = sub.stylesheet_side_effects_count();
    sub.upsert_stylesheets(Vec::new()).expect("empty batch upsert");
    assert_eq!(sub.scope_tree.read().selector_index_rebuild_count(), sub_rebuilds_empty);
    assert_eq!(sub.stylesheet_side_effects_count(), sub_effects_empty);

    let sub_rebuilds_before = sub.scope_tree.read().selector_index_rebuild_count();
    let sub_effects_before = sub.stylesheet_side_effects_count();
    sub.upsert_stylesheets(vec![theme_sheet, user_sheet, extra_sheet])
        .expect("batch upsert");
    assert_eq!(
        sub.scope_tree.read().selector_index_rebuild_count() - sub_rebuilds_before,
        1,
        "GpuiSubsystem::upsert_stylesheets must rebuild SelectorIndex once"
    );
    assert_eq!(
        sub.stylesheet_side_effects_count() - sub_effects_before,
        1,
        "GpuiSubsystem::upsert_stylesheets must apply merged side effects once"
    );
    assert_eq!(
        ThemeColors::of(sub.scope_tree.read().merged_stylesheet()).dark["bg-primary"],
        [0x44, 0x55, 0x66, 255]
    );
    assert_eq!(
        sub.list_stylesheet_ids(),
        vec![
            "01-theme".to_owned(),
            "02-user".to_owned(),
            "03-plugin".to_owned()
        ]
    );
}

mod wallpaper_reload {
    use super::*;
    use std::path::PathBuf;
    use std::time::{Duration, SystemTime};
    use sunrise_abi::CompiledStylesheet;

    struct TempWallpaperFile {
        path: PathBuf,
    }

    impl TempWallpaperFile {
        fn new(name: &str, bytes: &[u8]) -> Self {
            let unique = format!(
                "sunrise_wp_memo_{}_{}_{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(SystemTime::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos(),
                name
            );
            let path = std::env::temp_dir().join(unique);
            std::fs::write(&path, bytes).expect("write temp wallpaper");
            Self { path }
        }

        fn path_str(&self) -> String {
            self.path
                .to_str()
                .expect("utf-8 temp wallpaper path")
                .to_owned()
        }
    }

    impl Drop for TempWallpaperFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.path);
        }
    }

    fn encode_png(width: u32, height: u32, rgba: [u8; 4]) -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(width, height, image::Rgba(rgba));
        let mut bytes = Vec::new();
        img.write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
            .expect("encode png");
        bytes
    }

    fn encode_animated_gif() -> Vec<u8> {
        let mut bytes = Vec::new();
        {
            let mut encoder = image::codecs::gif::GifEncoder::new(&mut bytes);
            let f1 = image::Frame::from_parts(
                image::RgbaImage::from_pixel(2, 2, image::Rgba([255, 0, 0, 255])),
                0,
                0,
                image::Delay::from_numer_denom_ms(50, 1),
            );
            let f2 = image::Frame::from_parts(
                image::RgbaImage::from_pixel(2, 2, image::Rgba([0, 255, 0, 255])),
                0,
                0,
                image::Delay::from_numer_denom_ms(50, 1),
            );
            encoder.encode_frames([f1, f2]).expect("encode gif");
        }
        bytes
    }

    fn wallpaper_sheet(id: &str, path: &str, opacity: f32, blur_px: f32, animated: bool) -> CompiledStylesheet {
        let mut sheet = CompiledStylesheet::default();
        sheet.id = id.to_owned();
        sheet.layer_order = LayerOrder::Theme;
        sheet.wallpaper = Some(WallpaperSpec {
            url_or_path: path.to_owned(),
            opacity,
            blur_px,
            animated,
        });
        sheet
    }

    fn token_sheet(id: &str, layer: LayerOrder, value: &str) -> CompiledStylesheet {
        let mut sheet = CompiledStylesheet::default();
        sheet.id = id.to_owned();
        sheet.layer_order = layer;
        sheet.tokens.insert("--bg-primary".to_owned(), value.to_owned());
        sheet
    }

    #[test]
    fn repeated_stylesheet_mutations_with_unchanged_wallpaper_decode_once() {
        let file = TempWallpaperFile::new("static.png", &encode_png(4, 4, [20, 40, 60, 255]));
        let sub = GpuiSubsystem::new(LocatorTable::default(), None);

        sub.upsert_stylesheet(wallpaper_sheet(
            "wp-theme",
            &file.path_str(),
            0.5,
            4.0,
            false,
        ))
        .expect("upsert wallpaper theme");
        assert_eq!(sub.wallpaper_load_count(), 1);
        assert!(sub.loaded_wallpaper_source().is_some());

        // Clear dirty to verify unrelated mutations do not re-dirty the underlay.
        sub.underlay.write().dirty = false;

        // Repeated QuickCSS upserts and unrelated theme toggles must not re-decode.
        for i in 0..5 {
            sub.upsert_stylesheet(token_sheet(
                "quick-css",
                LayerOrder::User,
                &format!("#{i:02}1122"),
            ))
            .expect("upsert quickcss");
        }
        sub.upsert_stylesheet(token_sheet("extra-theme", LayerOrder::Theme, "#223344"))
            .expect("upsert extra theme");
        sub.set_stylesheet_enabled("extra-theme", false)
            .expect("disable extra theme");
        sub.set_stylesheet_enabled("extra-theme", true)
            .expect("enable extra theme");

        assert_eq!(
            sub.wallpaper_load_count(),
            1,
            "unchanged wallpaper must only be decoded once across stylesheet mutations"
        );
        assert!(!sub.underlay.read().dirty);
    }

    #[test]
    fn updating_wallpaper_opacity_or_blur_updates_in_place_without_resetting_frame() {
        let file = TempWallpaperFile::new("anim.gif", &encode_animated_gif());
        let sub = GpuiSubsystem::new(LocatorTable::default(), None);

        sub.upsert_stylesheet(wallpaper_sheet(
            "wp-theme",
            &file.path_str(),
            0.5,
            2.0,
            true,
        ))
        .expect("upsert animated wallpaper");
        assert_eq!(sub.wallpaper_load_count(), 1);

        {
            let mut wl = sub.underlay.write();
            assert!(wl.tick(60), "animated gif should advance to frame 1");
            assert_eq!(wl.current_frame, 1);
            wl.dirty = false;
        }

        // Update scalar opacity and blur on the same path (including whitespace around path).
        sub.upsert_stylesheet(wallpaper_sheet(
            "wp-theme",
            &format!("  {}  ", file.path_str()),
            0.85,
            10.0,
            true,
        ))
        .expect("update wallpaper opacity and blur");

        assert_eq!(
            sub.wallpaper_load_count(),
            1,
            "scalar opacity/blur change must not re-decode wallpaper"
        );
        let wl = sub.underlay.read();
        assert_eq!(wl.current_frame, 1, "GIF playback frame must be preserved");
        assert_eq!(wl.opacity, 0.85);
        assert_eq!(wl.blur_px, 10.0);
        assert!(wl.dirty, "scalar parameter change must mark underlay dirty");
    }

    #[test]
    fn modifying_wallpaper_file_or_switching_path_reloads_and_updates_fingerprint() {
        let file_a = TempWallpaperFile::new("a.png", &encode_png(2, 2, [200, 10, 10, 255]));
        let file_b = TempWallpaperFile::new("b.png", &encode_png(6, 4, [10, 200, 10, 255]));
        let sub = GpuiSubsystem::new(LocatorTable::default(), None);

        sub.upsert_stylesheet(wallpaper_sheet(
            "wp-theme",
            &file_a.path_str(),
            0.7,
            0.0,
            false,
        ))
        .expect("load file A");
        assert_eq!(sub.wallpaper_load_count(), 1);
        let fp_a1 = sub.loaded_wallpaper_source().expect("fp A1");
        assert_eq!(sub.underlay.read().current().unwrap().width, 2);

        // 1. Overwrite file A on disk with different content/dimensions.
        std::fs::write(&file_a.path, encode_png(8, 8, [10, 10, 200, 255]))
            .expect("overwrite file A");
        let opened = std::fs::File::options()
            .write(true)
            .open(&file_a.path)
            .expect("open file A for mtime");
        opened
            .set_modified(fp_a1.modified + Duration::from_secs(5))
            .expect("bump mtime");
        drop(opened);

        sub.upsert_stylesheet(token_sheet("quick-css", LayerOrder::User, "#abcdef"))
            .expect("trigger side effects after file A modification");
        assert_eq!(sub.wallpaper_load_count(), 2);
        let fp_a2 = sub.loaded_wallpaper_source().expect("fp A2");
        assert_ne!(fp_a1, fp_a2);
        assert_eq!(sub.underlay.read().current().unwrap().width, 8);

        // 2. Switch to a different wallpaper path (file B).
        sub.upsert_stylesheet(wallpaper_sheet(
            "wp-theme",
            &file_b.path_str(),
            0.7,
            0.0,
            false,
        ))
        .expect("switch to file B");
        assert_eq!(sub.wallpaper_load_count(), 3);
        let fp_b = sub.loaded_wallpaper_source().expect("fp B");
        assert_eq!(fp_b.path, file_b.path_str());
        assert_ne!(fp_a2, fp_b);
        assert_eq!(sub.underlay.read().current().unwrap().width, 6);
        assert_eq!(sub.underlay.read().current().unwrap().height, 4);
    }

    #[test]
    fn unsafe_path_is_rejected_and_none_wallpaper_preserves_existing_behavior() {
        let file = TempWallpaperFile::new("safe.png", &encode_png(3, 3, [50, 100, 150, 255]));
        let sub = GpuiSubsystem::new(LocatorTable::default(), None);

        sub.upsert_stylesheet(wallpaper_sheet(
            "wp-theme",
            &file.path_str(),
            0.6,
            1.0,
            false,
        ))
        .expect("load safe wallpaper");
        assert_eq!(sub.wallpaper_load_count(), 1);

        // Unsafe path must not trigger a reload or corrupt loaded state.
        sub.upsert_stylesheet(wallpaper_sheet(
            "wp-theme",
            "https://example.com/evil.png",
            0.6,
            1.0,
            false,
        ))
        .expect("upsert unsafe wallpaper");
        assert_eq!(sub.wallpaper_load_count(), 1);
        assert_eq!(sub.underlay.read().current().unwrap().width, 3);

        // Removing wallpaper stylesheet (merged.wallpaper == None) preserves existing behavior.
        sub.remove_stylesheet("wp-theme")
            .expect("remove wallpaper theme");
        assert_eq!(sub.wallpaper_load_count(), 1);
        assert_eq!(sub.underlay.read().current().unwrap().width, 3);
    }
}

#[test]
fn evaluate_template_tree_evaluates_each_child_once() {
    use std::cell::RefCell;

    struct CountingContext {
        meta_calls: RefCell<BTreeMap<String, usize>>,
        setting_calls: RefCell<BTreeMap<String, usize>>,
    }

    impl TemplateEvalContext for CountingContext {
        fn get_meta(&self, key: &str) -> Option<ExprValue> {
            *self.meta_calls.borrow_mut().entry(key.to_owned()).or_insert(0) += 1;
            match key {
                "child_a" => Some(ExprValue::Str("alpha".to_owned())),
                "child_b" => Some(ExprValue::Str("beta".to_owned())),
                "root_fg" => Some(ExprValue::Str("#23a55a".to_owned())),
                _ => None,
            }
        }

        fn get_setting(&self, key: &str) -> Option<ExprValue> {
            *self
                .setting_calls
                .borrow_mut()
                .entry(key.to_owned())
                .or_insert(0) += 1;
            match key {
                "child_a_fg" => Some(ExprValue::Str("#ffffff".to_owned())),
                "child_b_bg" => Some(ExprValue::Str("#1e1f22".to_owned())),
                _ => None,
            }
        }

        fn get_store_field(&self, _key: &str) -> Option<ExprValue> {
            None
        }
    }

    let tpl = TemplateDef {
        plugin_id: "counting-plugin".to_owned(),
        slot_id: SLOT_MESSAGE_TIME.to_owned(),
        when_expr: Some(TemplateExpr::Const(ExprValue::Bool(true))),
        badge_text: Some(TemplateExpr::Const(ExprValue::Str("root".to_owned()))),
        fg_expr: Some(TemplateExpr::Meta("root_fg".to_owned())),
        bg_expr: None,
        classes: vec!["root-cls".to_owned()],
        style: StyleProps::default(),
        on_click: Some(42),
        children: vec![
            TemplateChildSpec {
                widget_type: WidgetType::Badge(String::new()),
                text_expr: Some(TemplateExpr::Meta("child_a".to_owned())),
                fg_expr: Some(TemplateExpr::Setting("child_a_fg".to_owned())),
                bg_expr: None,
                classes: vec!["c1".to_owned()],
                style: StyleProps::default(),
            },
            TemplateChildSpec {
                widget_type: WidgetType::Text(String::new()),
                text_expr: Some(TemplateExpr::Meta("child_b".to_owned())),
                fg_expr: None,
                bg_expr: Some(TemplateExpr::Setting("child_b_bg".to_owned())),
                classes: vec!["c2".to_owned()],
                style: StyleProps::default(),
            },
        ],
        ..Default::default()
    };

    let ctx = CountingContext {
        meta_calls: RefCell::new(BTreeMap::new()),
        setting_calls: RefCell::new(BTreeMap::new()),
    };
    let nodes = evaluate_template_tree(&tpl, &ctx, 1).expect("template tree");
    assert_eq!(nodes.len(), 3);
    assert_eq!(nodes[0].widget_type, WidgetType::Row);
    assert_eq!(nodes[0].children, vec![101, 102]);
    assert_eq!(nodes[1].widget_type, WidgetType::Badge("alpha".to_owned()));
    assert_eq!(nodes[2].widget_type, WidgetType::Text("beta".to_owned()));

    let meta_calls = ctx.meta_calls.borrow();
    assert_eq!(meta_calls.get("root_fg").copied(), Some(1));
    assert_eq!(
        meta_calls.get("child_a").copied(),
        Some(1),
        "child_a expression must be evaluated exactly once"
    );
    assert_eq!(
        meta_calls.get("child_b").copied(),
        Some(1),
        "child_b expression must be evaluated exactly once"
    );
    let setting_calls = ctx.setting_calls.borrow();
    assert_eq!(setting_calls.get("child_a_fg").copied(), Some(1));
    assert_eq!(setting_calls.get("child_b_bg").copied(), Some(1));
}

#[test]
fn find_anchor_by_slot_matches_all_keys_and_skips_suppressed() {
    let mut tree = ScopeTree::new();
    tree.begin_frame();

    // Node 1: canonical snowflake slot (message-time-1001) -> slot_id = SLOT_MESSAGE_TIME, snowflake = 1001
    tree.on_scope_push("message-time-1001");
    tree.on_taffy_node_sync(1, &[], TaffyGeometrySnapshot::with_bounds(10.0, 20.0, 40.0, 16.0));
    tree.on_scope_drop();

    // Node 2: duplicate canonical snowflake slot (message-time-1001) to test fallback when node 1 is suppressed
    tree.on_scope_push("message-time-1001");
    tree.on_taffy_node_sync(2, &[], TaffyGeometrySnapshot::with_bounds(15.0, 20.0, 40.0, 16.0));
    tree.on_scope_drop();

    // Node 3: static owner_element_id match
    tree.on_scope_push("custom-static-owner");
    tree.on_taffy_node_sync(3, &[], TaffyGeometrySnapshot::with_bounds(30.0, 40.0, 80.0, 24.0));
    tree.on_scope_drop();

    // Node 4: view_tag match via set_node_metadata
    tree.on_scope_push("generic-wrapper");
    tree.on_taffy_node_sync(4, &[], TaffyGeometrySnapshot::with_bounds(50.0, 60.0, 90.0, 30.0));
    tree.on_scope_drop();
    tree.set_node_metadata(
        4,
        Some("old-view-tag".to_owned()),
        None,
        Vec::new(),
        Vec::new(),
        0,
    );
    assert_eq!(
        tree.find_anchor_by_slot("old-view-tag", None).map(|n| n.node_id),
        Some(4)
    );
    // Updating view_tag must retire the old key and index the new key.
    tree.set_node_metadata(
        4,
        Some("new-view-tag".to_owned()),
        None,
        Vec::new(),
        Vec::new(),
        0,
    );
    assert!(tree.find_anchor_by_slot("old-view-tag", None).is_none());
    assert_eq!(
        tree.find_anchor_by_slot("new-view-tag", None).map(|n| n.node_id),
        Some(4)
    );

    // Match by (slot_id, snowflake)
    assert_eq!(
        tree.find_anchor_by_slot(SLOT_MESSAGE_TIME, Some(1001))
            .map(|n| n.node_id),
        Some(1)
    );
    assert!(tree.find_anchor_by_slot(SLOT_MESSAGE_TIME, Some(9999)).is_none());

    // Match by static slot_id, owner_element_id, and view_tag
    assert_eq!(
        tree.find_anchor_by_slot(SLOT_MESSAGE_TIME, None)
            .map(|n| n.node_id),
        Some(1)
    );
    assert_eq!(
        tree.find_anchor_by_slot("custom-static-owner", None)
            .map(|n| n.node_id),
        Some(3)
    );

    // Suppress only node 1 via CSS class -> find_anchor_by_slot must skip node 1 and return node 2.
    tree.set_node_metadata(
        1,
        None,
        None,
        vec!["suppress-me".to_owned()],
        Vec::new(),
        0,
    );
    let mut sheet_one = compile_stylesheet(".suppress-me { display: none; }");
    sheet_one.id = "suppress-node-1".to_owned();
    sheet_one.layer_order = LayerOrder::User;
    tree.upsert_stylesheet(sheet_one);
    let report = tree.evaluate_top_down_before_compute();
    assert!(report.suppressed_hitboxes.contains(&1));
    assert!(!report.suppressed_hitboxes.contains(&2));
    assert_eq!(
        tree.find_anchor_by_slot(SLOT_MESSAGE_TIME, Some(1001))
            .map(|n| n.node_id),
        Some(2),
        "find_anchor_by_slot must skip suppressed node 1 and fall through to node 2"
    );
    assert_eq!(
        tree.find_anchor_by_slot(SLOT_MESSAGE_TIME, None)
            .map(|n| n.node_id),
        Some(2)
    );

    // Suppress both node 1 and node 2 -> find_anchor_by_slot must return None.
    let mut sheet_all = compile_stylesheet("#message-time-1001 { display: none; }");
    sheet_all.id = "suppress-all".to_owned();
    sheet_all.layer_order = LayerOrder::User;
    tree.upsert_stylesheet(sheet_all);
    let report = tree.evaluate_top_down_before_compute();
    assert!(report.suppressed_hitboxes.contains(&1));
    assert!(report.suppressed_hitboxes.contains(&2));
    assert!(
        tree.find_anchor_by_slot(SLOT_MESSAGE_TIME, Some(1001))
            .is_none(),
        "suppressed nodes must be skipped by find_anchor_by_slot"
    );
    assert!(tree.find_anchor_by_slot(SLOT_MESSAGE_TIME, None).is_none());

    // begin_frame must clear all anchor indexes.
    tree.begin_frame();
    assert!(tree.find_anchor_by_slot("custom-static-owner", None).is_none());
    assert!(tree.find_anchor_by_slot("new-view-tag", None).is_none());
}

#[test]
fn slot_diagnostics_preserves_exact_reason_strings_and_status_classification() {
    // 1. Quarantined hook with OVERLAY_DCOMP -> DegradedOverlay with exact quarantine reason.
    let caps_full = SunriseCaps::OVERLAY_DCOMP
        | SunriseCaps::NATIVE_DIV_SPLICE
        | SunriseCaps::MESSAGE_SLOTS
        | SunriseCaps::SHELL_SLOTS
        | SunriseCaps::SETTINGS_PAGE;
    let registry = SlotRegistry::new(caps_full, vec!["message_slots".to_owned()]);
    assert_eq!(
        registry.slot_status(SLOT_MESSAGE_TIME),
        SlotStatus::DegradedOverlay
    );
    assert_eq!(
        registry.slot_status(SLOT_SETTINGS_PAGE),
        SlotStatus::ActiveNative
    );

    let diags = registry.slot_diagnostics();
    let msg_time_diag = diags
        .iter()
        .find(|d| d.slot_id == SLOT_MESSAGE_TIME)
        .expect("message_time diag");
    assert_eq!(msg_time_diag.status, SlotStatus::DegradedOverlay);
    assert_eq!(
        msg_time_diag.fallback_reason.as_deref(),
        Some("hook 'message_slots' quarantined; degraded to OverlayLayer")
    );
    let settings_diag = diags
        .iter()
        .find(|d| d.slot_id == SLOT_SETTINGS_PAGE)
        .expect("settings_page diag");
    assert_eq!(settings_diag.status, SlotStatus::ActiveNative);
    assert_eq!(settings_diag.fallback_reason, None);

    // 2. Missing native cap with OVERLAY_DCOMP -> DegradedOverlay with exact missing-cap reason.
    registry.set_quarantined(Vec::new());
    registry.set_caps(SunriseCaps::OVERLAY_DCOMP);
    assert_eq!(
        registry.slot_status(SLOT_USER_AREA_BUTTON),
        SlotStatus::DegradedOverlay
    );
    let diags = registry.slot_diagnostics();
    let shell_diag = diags
        .iter()
        .find(|d| d.slot_id == SLOT_USER_AREA_BUTTON)
        .expect("user_area_button diag");
    assert_eq!(shell_diag.status, SlotStatus::DegradedOverlay);
    assert_eq!(
        shell_diag.fallback_reason.as_deref(),
        Some(
            format!(
                "missing native cap {:?}; degraded to OverlayLayer",
                SunriseCaps::NATIVE_DIV_SPLICE | SunriseCaps::SHELL_SLOTS
            )
            .as_str()
        )
    );
    // 3. No native cap and no OVERLAY_DCOMP -> Unavailable with exact reason.
    registry.set_caps(SunriseCaps::empty());
    assert_eq!(
        registry.slot_status(SLOT_MESSAGE_TIME),
        SlotStatus::Unavailable
    );
    let diags = registry.slot_diagnostics();
    let unavail_diag = diags
        .iter()
        .find(|d| d.slot_id == SLOT_MESSAGE_TIME)
        .expect("unavailable diag");
    assert_eq!(unavail_diag.status, SlotStatus::Unavailable);
    assert_eq!(
        unavail_diag.fallback_reason.as_deref(),
        Some("both native splice and OVERLAY_DCOMP unavailable")
    );
}

#[test]
fn build_overlay_fallback_batches_short_circuits_empty_templates_and_groups_by_slot() {
    let registry = SlotRegistry::new(SunriseCaps::OVERLAY_DCOMP, Vec::new());
    let mut scope_tree = ScopeTree::new();
    scope_tree.begin_frame();
    scope_tree.on_scope_push("message-time-501");
    scope_tree.on_taffy_node_sync(1, &[], TaffyGeometrySnapshot::with_bounds(100.0, 100.0, 50.0, 18.0));
    scope_tree.on_scope_drop();
    scope_tree.set_node_bounds_and_mask(
        1,
        rect_from_xywh(100.0, 100.0, 50.0, 18.0),
        rect_from_xywh(0.0, 0.0, 1280.0, 720.0),
    );

    let bounds = BoundsTreeSnapshot::new();
    let ctx = MapTemplateContext::default();
    let provider_called = std::cell::Cell::new(false);
    let provider =
        |_plugin: &str, _slot: &str, _sf: u64, eval: &mut dyn FnMut(&dyn TemplateEvalContext)| {
            provider_called.set(true);
            eval(&ctx);
        };

    // With no templates registered, template pass short-circuits without calling provider.
    let (batches, hits) =
        registry.build_overlay_fallback_batches(&mut scope_tree, &bounds, &provider);
    assert!(batches.is_empty());
    assert!(hits.is_empty());
    assert!(!provider_called.get());

    // Mount two templates on SLOT_MESSAGE_TIME and one on SLOT_MESSAGE_ACCESSORY.
    registry
        .mount_template(TemplateDef {
            plugin_id: "p1".to_owned(),
            slot_id: SLOT_MESSAGE_TIME.to_owned(),
            badge_text: Some(TemplateExpr::Const(ExprValue::Str("t1".to_owned()))),
            ..Default::default()
        })
        .expect("mount p1");
    registry
        .mount_template(TemplateDef {
            plugin_id: "p2".to_owned(),
            slot_id: SLOT_MESSAGE_TIME.to_owned(),
            badge_text: Some(TemplateExpr::Const(ExprValue::Str("t2".to_owned()))),
            ..Default::default()
        })
        .expect("mount p2");
    registry
        .mount_template(TemplateDef {
            plugin_id: "p1".to_owned(),
            slot_id: SLOT_MESSAGE_ACCESSORY.to_owned(),
            badge_text: Some(TemplateExpr::Const(ExprValue::Str("acc".to_owned()))),
            ..Default::default()
        })
        .expect("mount p1 accessory");

    assert_eq!(registry.templates_for_slot(SLOT_MESSAGE_TIME).len(), 2);
    assert_eq!(registry.templates_for_slot(SLOT_MESSAGE_ACCESSORY).len(), 1);

    let (batches, hits) =
        registry.build_overlay_fallback_batches(&mut scope_tree, &bounds, &provider);
    assert!(provider_called.get());
    assert_eq!(batches.len(), 2);
    assert_eq!(hits.len(), 2);

    // Unmount p1 across all slots; p2 remains on SLOT_MESSAGE_TIME.
    registry.unmount_plugin_slots("p1").expect("unmount p1");
    assert_eq!(registry.templates_for_slot(SLOT_MESSAGE_TIME).len(), 1);
    assert!(registry.templates_for_slot(SLOT_MESSAGE_ACCESSORY).is_empty());

    // Unmount p2 from SLOT_MESSAGE_TIME -> empty again.
    registry
        .unmount_slot_target("p2", SLOT_MESSAGE_TIME, None)
        .expect("unmount p2");
    assert!(registry.templates_for_slot(SLOT_MESSAGE_TIME).is_empty());

    provider_called.set(false);
    let (batches, hits) =
        registry.build_overlay_fallback_batches(&mut scope_tree, &bounds, &provider);
    assert!(batches.is_empty());
    assert!(hits.is_empty());
    assert!(!provider_called.get());
}


#[test]
fn visit_committed_bounds_matches_legacy_bounds_tree_snapshot_occlusion() {
    let _detour_guard = GLOBAL_DETOUR_TEST_LOCK.lock();
    use std::ffi::c_void;
    use sunrise_gpui::prepaint::{
        clear_committed_hitboxes, install_div_prepaint_orig_ptr,
        install_stateful_div_paint_orig_ptr, list_committed_close_hitboxes,
        list_committed_hitboxes, list_committed_picker_elements, set_picker_active_fast,
        visit_committed_bounds,
    };

    install_div_prepaint_orig_ptr(mock_div_prepaint_noop as *mut c_void);
    install_stateful_div_paint_orig_ptr(mock_div_prepaint_noop as *mut c_void);
    clear_committed_hitboxes();
    set_picker_active_fast(true);

    let mut fake_app = [0u8; 64];
    let app_ptr = fake_app.as_mut_ptr() as *mut c_void;

    // Close hitbox (also starts with "us-" -> modal)
    MockPrepaintDiv::new("user-settings-close", [1000.0, 40.0, 32.0, 32.0]).prepaint(app_ptr);
    MockPrepaintDiv::new("us-close", [940.0, 40.0, 28.0, 28.0]).prepaint(app_ptr);

    // Hitboxes (settings/chatbar/modal)
    MockPrepaintDiv::new("sunrise-chatbar-test-btn", [200.0, 620.0, 36.0, 36.0])
        .stateful_paint(app_ptr);
    MockPrepaintDiv::new("sunrise-modal-card", [320.0, 180.0, 260.0, 220.0])
        .stateful_paint(app_ptr);

    // Picker elements (normal, popover, dropdown, us- prefix, and zero-area)
    MockPrepaintDiv::new("message-row-1001", [80.0, 120.0, 420.0, 44.0]).prepaint(app_ptr);
    MockPrepaintDiv::new("reaction-popover-1", [520.0, 260.0, 140.0, 90.0]).prepaint(app_ptr);
    MockPrepaintDiv::new("channel-dropdown-list", [680.0, 90.0, 180.0, 160.0]).prepaint(app_ptr);
    MockPrepaintDiv::new("us-panel-content", [120.0, 420.0, 300.0, 150.0]).prepaint(app_ptr);
    MockPrepaintDiv::new("zero-area-modal", [20.0, 20.0, 0.0, 50.0]).prepaint(app_ptr);

    // Sanity check: all three stores are populated.
    assert!(!list_committed_hitboxes().is_empty());
    assert!(!list_committed_picker_elements().is_empty());
    assert!(!list_committed_close_hitboxes().is_empty());

    let mut legacy = BoundsTreeSnapshot::new();
    let mut legacy_modals = Vec::new();
    for entry in list_committed_picker_elements()
        .into_iter()
        .chain(list_committed_hitboxes())
        .chain(list_committed_close_hitboxes())
    {
        if entry.rect.width() <= 0.0 || entry.rect.height() <= 0.0 {
            continue;
        }
        let is_modal = entry.element_id.contains("modal")
            || entry.element_id.contains("popover")
            || entry.element_id.contains("dropdown")
            || entry.element_id.starts_with("us-");
        legacy.insert_draw_rect(entry.rect, if is_modal { 10 } else { 1 });
        if is_modal {
            legacy_modals.push(entry.rect);
        }
    }
    if !legacy_modals.is_empty() {
        legacy.set_modal_rects(legacy_modals);
    }

    let mut visited = BoundsTreeSnapshot::new();
    let mut visited_modals = Vec::new();
    visit_committed_bounds(|element_id, rect| {
        if rect.width() <= 0.0 || rect.height() <= 0.0 {
            return;
        }
        let is_modal = element_id.contains("modal")
            || element_id.contains("popover")
            || element_id.contains("dropdown")
            || element_id.starts_with("us-");
        visited.insert_draw_rect(rect, if is_modal { 10 } else { 1 });
        if is_modal {
            visited_modals.push(rect);
        }
    });
    if !visited_modals.is_empty() {
        visited.set_modal_rects(visited_modals);
    }

    for draw_order in [0u64, 1, 5, 10, 100] {
        for y in (0..720).step_by(32) {
            for x in (0..1088).step_by(32) {
                let query = ClipRectF::new(x as f32, y as f32, (x + 24) as f32, (y + 24) as f32);
                assert_eq!(
                    visited.is_occluded(query, draw_order),
                    legacy.is_occluded(query, draw_order),
                    "occlusion mismatch at ({x}, {y}) draw_order={draw_order}"
                );
            }
        }
    }

    set_picker_active_fast(false);
    clear_committed_hitboxes();
}

#[test]
fn slot_registry_has_degraded_overlay_work_tracks_trees_and_templates() {
    // 1. Empty registry has no degraded overlay work even when OVERLAY_DCOMP is present.
    let reg = SlotRegistry::new(SunriseCaps::OVERLAY_DCOMP, Vec::new());
    assert!(!reg.has_degraded_overlay_work());

    // 2. Native-capable slot with mounted tree and template is ActiveNative -> false.
    reg.set_caps(
        SunriseCaps::OVERLAY_DCOMP | SunriseCaps::NATIVE_DIV_SPLICE | SunriseCaps::MESSAGE_SLOTS,
    );
    reg.commit_slot_batch(SlotCommitBatch {
        plugin_id: "p-tree".to_owned(),
        slot_id: SLOT_MESSAGE_ACCESSORY.to_owned(),
        target_id: 1,
        ops: vec![UiOp::ReplaceTree {
            root: Some(1),
            nodes: vec![UiNode {
                id: 1,
                widget_type: WidgetType::Badge("ok".to_owned()),
                ..Default::default()
            }],
        }],
        intrinsic_size: IntrinsicSize::default(),
        scroll_policy: ScrollPolicy::default(),
    })
    .expect("commit tree");
    reg.mount_template(TemplateDef {
        plugin_id: "p-tpl".to_owned(),
        slot_id: SLOT_MESSAGE_TIME.to_owned(),
        ..Default::default()
    })
    .expect("mount template");
    assert_eq!(reg.slot_status(SLOT_MESSAGE_ACCESSORY), SlotStatus::ActiveNative);
    assert_eq!(reg.slot_status(SLOT_MESSAGE_TIME), SlotStatus::ActiveNative);
    assert!(!reg.has_degraded_overlay_work());

    // 3. Unavailable slots (no native cap, no OVERLAY_DCOMP) -> false.
    reg.set_caps(SunriseCaps::empty());
    assert_eq!(reg.slot_status(SLOT_MESSAGE_ACCESSORY), SlotStatus::Unavailable);
    assert!(!reg.has_degraded_overlay_work());

    // 4. Mounted tree targeting a DegradedOverlay slot -> true.
    reg.unmount_plugin_slots("p-tpl").expect("unmount tpl");
    reg.set_caps(SunriseCaps::OVERLAY_DCOMP);
    assert_eq!(
        reg.slot_status(SLOT_MESSAGE_ACCESSORY),
        SlotStatus::DegradedOverlay
    );
    assert!(reg.has_degraded_overlay_work());

    // Unmounting the tree drops degraded work back to false.
    reg.unmount_plugin_slots("p-tree").expect("unmount tree");
    assert!(!reg.has_degraded_overlay_work());

    // 5. Template targeting a DegradedOverlay slot (via quarantined hook) -> true.
    reg.set_caps(
        SunriseCaps::OVERLAY_DCOMP | SunriseCaps::NATIVE_DIV_SPLICE | SunriseCaps::MESSAGE_SLOTS,
    );
    reg.set_quarantined(vec!["message_slots".to_owned()]);
    reg.mount_template(TemplateDef {
        plugin_id: "p-tpl".to_owned(),
        slot_id: SLOT_MESSAGE_TIME.to_owned(),
        ..Default::default()
    })
    .expect("mount degraded template");
    assert_eq!(reg.slot_status(SLOT_MESSAGE_TIME), SlotStatus::DegradedOverlay);
    assert!(reg.has_degraded_overlay_work());

    reg.unmount_plugin_slots("p-tpl").expect("unmount degraded tpl");
    assert!(!reg.has_degraded_overlay_work());
}

#[test]
fn ui_registries_and_handler_owners_are_scoped_by_plugin_id() {
    let _guard = GLOBAL_DETOUR_TEST_LOCK.lock();
    use parking_lot::Mutex;
    use sunrise_gpui::chatbar::{
        ChatbarButtonRegistry, ChatbarButtonSpec, global_chatbar_registry,
        register_chatbar_click_callback, register_global_chatbar_registry,
        trigger_chatbar_button_click, trigger_chatbar_button_click_for_plugin,
    };
    use sunrise_gpui::dom_mutations::{
        ElementSelector, GuiMutationEngine, GuiMutationOp, GuiMutationRule,
    };
    use sunrise_gpui::interaction::{
        is_handler_owned_by, lookup_handler_owner, register_handler_owner,
        unregister_handler_owner, unregister_handler_owners_for_plugin,
    };

    // 1. ChatbarButtonRegistry scoped by (plugin_id, button_id)
    let chatbar = global_chatbar_registry().unwrap_or_else(|| {
        let reg = Arc::new(ChatbarButtonRegistry::new());
        register_global_chatbar_registry(reg.clone());
        reg
    });
    chatbar.unregister_plugin_buttons("plugin-a");
    chatbar.unregister_plugin_buttons("plugin-b");
    let baseline_chatbar_len = chatbar.len();
    chatbar.upsert_button(ChatbarButtonSpec::custom_svg(
        "shared-btn",
        "plugin-a",
        "Plugin A Button",
        "sunrise/plugins/plugin-a/icon.svg",
        None,
        false,
        Some(1),
    ));
    chatbar.upsert_button(ChatbarButtonSpec::custom_svg(
        "shared-btn",
        "plugin-b",
        "Plugin B Button",
        "sunrise/plugins/plugin-b/icon.svg",
        None,
        false,
        Some(1),
    ));
    assert_eq!(chatbar.len(), baseline_chatbar_len + 2);
    assert!(chatbar.update_button_state("plugin-b", "shared-btn", true, 0, Some("B Active"), None));
    let buttons = chatbar.list_buttons();
    let btn_a = buttons.iter().find(|b| b.plugin_id == "plugin-a").expect("plugin-a button");
    let btn_b = buttons.iter().find(|b| b.plugin_id == "plugin-b").expect("plugin-b button");
    assert!(!btn_a.active, "updating plugin-b must not mutate plugin-a");
    assert!(btn_b.active);
    assert_eq!(btn_b.label, "B Active");

    let clicks: Arc<Mutex<Vec<(String, String, Option<u32>)>>> = Arc::new(Mutex::new(Vec::new()));
    let clicks_cb = clicks.clone();
    register_chatbar_click_callback(move |plugin_id, button_id, handler_id| {
        clicks_cb
            .lock()
            .push((plugin_id.to_owned(), button_id.to_owned(), handler_id));
    });
    assert!(trigger_chatbar_button_click_for_plugin("plugin-a", "shared-btn"));
    assert!(trigger_chatbar_button_click("plugin-b::shared-btn"));
    assert!(
        !trigger_chatbar_button_click("shared-btn"),
        "ambiguous unscoped raw button_id must not guess a plugin"
    );
    assert_eq!(
        *clicks.lock(),
        vec![
            ("plugin-a".to_owned(), "shared-btn".to_owned(), Some(1)),
            ("plugin-b".to_owned(), "shared-btn".to_owned(), Some(1)),
        ]
    );

    assert!(chatbar.remove_button("plugin-b", "shared-btn"));
    assert_eq!(chatbar.len(), baseline_chatbar_len + 1);
    assert!(chatbar
        .list_buttons()
        .iter()
        .any(|b| b.plugin_id == "plugin-a" && b.id == "shared-btn"));
    chatbar.unregister_plugin_buttons("plugin-a");
    assert_eq!(chatbar.len(), baseline_chatbar_len);

    // 2. GuiMutationEngine scoped by (plugin_id, rule_id)
    let engine = GuiMutationEngine::new();
    engine
        .register_rule(GuiMutationRule {
            rule_id: "shared-rule".to_owned(),
            plugin_id: "plugin-a".to_owned(),
            selector: ElementSelector::exact("target-a"),
            op: GuiMutationOp::Hide,
            priority: 0,
            enabled: true,
        })
        .unwrap();
    engine
        .register_rule(GuiMutationRule {
            rule_id: "shared-rule".to_owned(),
            plugin_id: "plugin-b".to_owned(),
            selector: ElementSelector::exact("target-b"),
            op: GuiMutationOp::Hide,
            priority: 0,
            enabled: true,
        })
        .unwrap();
    assert_eq!(engine.rule_count(), 2);
    assert!(engine.set_rule_enabled("plugin-b", "shared-rule", false));
    assert_eq!(engine.match_element_id("target-a").len(), 1);
    assert!(engine.match_element_id("target-b").is_empty());
    assert!(engine.unregister_rule("plugin-b", "shared-rule"));
    assert_eq!(engine.rule_count(), 1);
    assert_eq!(engine.list_rules()[0].plugin_id, "plugin-a");
    assert_eq!(engine.unregister_plugin_rules("plugin-a"), 1);
    assert_eq!(engine.rule_count(), 0);

    // 3. Interaction handler ownership scoped by (plugin_id, handler_id)
    let shared_hid = 77_701;
    unregister_handler_owners_for_plugin("plugin-a");
    unregister_handler_owners_for_plugin("plugin-b");
    register_handler_owner(shared_hid, "plugin-a");
    register_handler_owner(shared_hid, "plugin-b");
    assert!(is_handler_owned_by("plugin-a", shared_hid));
    assert!(is_handler_owned_by("plugin-b", shared_hid));
    assert_eq!(
        lookup_handler_owner(shared_hid),
        None,
        "ambiguous handler_id owned by two plugins must not resolve to one"
    );
    unregister_handler_owner(shared_hid, "plugin-b");
    assert!(is_handler_owned_by("plugin-a", shared_hid));
    assert!(!is_handler_owned_by("plugin-b", shared_hid));
    assert_eq!(lookup_handler_owner(shared_hid).as_deref(), Some("plugin-a"));
    unregister_handler_owners_for_plugin("plugin-a");
    assert_eq!(lookup_handler_owner(shared_hid), None);
}

#[test]
fn wallpaper_decode_bounds_reject_oversized_dimensions_frames_and_memory() {
    use sunrise_gpui::error::GpuiError;
    use sunrise_gpui::underlay::{
        MAX_WALLPAPER_DECODED_BYTES, MAX_WALLPAPER_GIF_FRAMES, MAX_WALLPAPER_HEIGHT,
        MAX_WALLPAPER_WIDTH, premultiply_rgba, premultiply_rgba_in_place,
    };

    fn crc32_ieee(bytes: &[u8]) -> u32 {
        let mut crc: u32 = 0xFFFF_FFFF;
        for &b in bytes {
            crc ^= b as u32;
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
            }
        }
        !crc
    }

    fn png_with_patched_ihdr_dims(width: u32, height: u32) -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(1, 1, image::Rgba([255, 0, 0, 255]));
        let mut bytes = Vec::new();
        img.write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
            .expect("encode base png");
        assert_eq!(&bytes[12..16], b"IHDR");
        bytes[16..20].copy_from_slice(&width.to_be_bytes());
        bytes[20..24].copy_from_slice(&height.to_be_bytes());
        let crc = crc32_ieee(&bytes[12..29]);
        bytes[29..33].copy_from_slice(&crc.to_be_bytes());
        bytes
    }

    fn gif_with_frames_and_canvas(frame_count: usize, canvas_w: u16, canvas_h: u16) -> Vec<u8> {
        let mut bytes = Vec::new();
        {
            let mut encoder = image::codecs::gif::GifEncoder::new(&mut bytes);
            for i in 0..frame_count {
                let frame = image::Frame::from_parts(
                    image::RgbaImage::from_pixel(
                        1,
                        1,
                        image::Rgba([(i % 255) as u8, 64, 128, 255]),
                    ),
                    0,
                    0,
                    image::Delay::from_numer_denom_ms(30, 1),
                );
                encoder.encode_frame(frame).expect("encode gif frame");
            }
        }
        assert!(bytes.len() >= 10);
        bytes[6..8].copy_from_slice(&canvas_w.to_le_bytes());
        bytes[8..10].copy_from_slice(&canvas_h.to_le_bytes());
        bytes
    }

    let spec = WallpaperSpec {
        url_or_path: "bounds-test".to_owned(),
        opacity: 1.0,
        blur_px: 0.0,
        animated: true,
    };

    // 1. Oversized static PNG dimensions (width > MAX_WALLPAPER_WIDTH, height > MAX_WALLPAPER_HEIGHT).
    let mut wide_png = Vec::new();
    image::RgbaImage::new(MAX_WALLPAPER_WIDTH + 1, 1)
        .write_to(&mut Cursor::new(&mut wide_png), image::ImageFormat::Png)
        .expect("encode wide png");
    let err = UnderlayWallpaper::load_from_bytes(&wide_png, &spec)
        .expect_err("oversized-width PNG must be rejected");
    assert!(matches!(err, GpuiError::WallpaperDecode(_)));

    let mut tall_png = Vec::new();
    image::RgbaImage::new(1, MAX_WALLPAPER_HEIGHT + 1)
        .write_to(&mut Cursor::new(&mut tall_png), image::ImageFormat::Png)
        .expect("encode tall png");
    let err = UnderlayWallpaper::load_from_bytes(&tall_png, &spec)
        .expect_err("oversized-height PNG must be rejected");
    assert!(matches!(err, GpuiError::WallpaperDecode(_)));

    // Static PNG within per-axis bounds but too large to decode (16384*16384*4 = 1 GiB > 512 MiB).
    let huge_area_png = png_with_patched_ihdr_dims(MAX_WALLPAPER_WIDTH, MAX_WALLPAPER_HEIGHT);
    let err = UnderlayWallpaper::load_from_bytes(&huge_area_png, &spec)
        .expect_err("PNG exceeding the decode limit must be rejected before decode");
    assert!(err.to_string().contains("Memory limit exceeded"), "{err}");

    let mut photo = Vec::new();
    image::GrayImage::from_pixel(8192, 5464, image::Luma([90]))
        .write_to(&mut Cursor::new(&mut photo), image::ImageFormat::Png)
        .expect("encode photo png");
    let shrunk = UnderlayWallpaper::load_from_bytes(&photo, &spec)
        .expect("photo over the memory budget is scaled down");
    assert_eq!((shrunk.frames[0].width, shrunk.frames[0].height), (4096, 2732));
    assert_eq!(&shrunk.frames[0].rgba_premultiplied[..4], &[90, 90, 90, 255]);

    // Zero-dimension PNG.
    let zero_png = png_with_patched_ihdr_dims(0, 1);
    let err = UnderlayWallpaper::load_from_bytes(&zero_png, &spec)
        .expect_err("zero-width PNG must be rejected");
    assert!(matches!(err, GpuiError::WallpaperDecode(_)));

    // 2. Oversized-dimension GIF.
    let wide_gif = gif_with_frames_and_canvas(1, (MAX_WALLPAPER_WIDTH + 1) as u16, 1);
    let err = UnderlayWallpaper::load_from_bytes(&wide_gif, &spec)
        .expect_err("oversized-width GIF must be rejected");
    assert!(matches!(err, GpuiError::WallpaperDecode(_)));

    let zero_gif = gif_with_frames_and_canvas(1, 0, 1);
    let err = UnderlayWallpaper::load_from_bytes(&zero_gif, &spec)
        .expect_err("zero-width GIF must be rejected");
    assert!(matches!(err, GpuiError::WallpaperDecode(_)));

    // 3. Multi-frame GIF exceeding MAX_WALLPAPER_GIF_FRAMES.
    let too_many_frames_gif = gif_with_frames_and_canvas(MAX_WALLPAPER_GIF_FRAMES + 1, 1, 1);
    let still = UnderlayWallpaper::load_from_bytes(&too_many_frames_gif, &spec)
        .expect("GIF with too many frames becomes a still image");
    assert_eq!(still.frames.len(), 1);

    // 4. Multi-frame GIF within dimension and frame count caps, but exceeding MAX_WALLPAPER_DECODED_BYTES.
    // 2048x2048x4 = 16 MiB per frame; 9 frames = 144 MiB > 128 MiB.
    let frames_over_budget = (MAX_WALLPAPER_DECODED_BYTES / (2048 * 2048 * 4)) + 1;
    assert!(frames_over_budget <= MAX_WALLPAPER_GIF_FRAMES);
    let mem_bomb_gif = gif_with_frames_and_canvas(frames_over_budget, 2048, 2048);
    let still = UnderlayWallpaper::load_from_bytes(&mem_bomb_gif, &spec)
        .expect("GIF over the memory budget becomes a still image");
    assert_eq!(still.frames.len(), 1);
    assert!(!still.is_animated());
    assert_eq!((still.frames[0].width, still.frames[0].height), (2048, 2048));

    let huge_canvas_gif = gif_with_frames_and_canvas(2, 7680, 4320);
    let still = UnderlayWallpaper::load_from_bytes(&huge_canvas_gif, &spec)
        .expect("8K GIF becomes a still image");
    assert_eq!(still.frames.len(), 1);
    assert_eq!((still.frames[0].width, still.frames[0].height), (7680, 4320));

    // 5. Normal static PNG and normal animated GIF continue to decode and premultiply properly.
    let mut normal_png = Vec::new();
    image::RgbaImage::from_pixel(4, 3, image::Rgba([200, 100, 50, 128]))
        .write_to(&mut Cursor::new(&mut normal_png), image::ImageFormat::Png)
        .expect("encode normal png");
    let static_wp =
        UnderlayWallpaper::load_from_bytes(&normal_png, &spec).expect("decode normal png");
    assert_eq!(static_wp.frames.len(), 1);
    assert_eq!(static_wp.frames[0].width, 4);
    assert_eq!(static_wp.frames[0].height, 3);
    assert_eq!(
        &static_wp.frames[0].rgba_premultiplied[..4],
        &[100, 50, 25, 128]
    );

    let normal_gif = gif_with_frames_and_canvas(3, 4, 4);
    let anim_wp =
        UnderlayWallpaper::load_from_bytes(&normal_gif, &spec).expect("decode normal gif");
    assert!(anim_wp.is_animated());
    assert_eq!(anim_wp.frames.len(), 3);
    assert_eq!(anim_wp.frames[0].width, 4);
    assert_eq!(anim_wp.frames[0].height, 4);

    // 6. premultiply_rgba_in_place matches premultiply_rgba.
    let sample = vec![255, 128, 64, 128, 10, 20, 30, 0, 200, 150, 100, 255];
    let expected = premultiply_rgba(&sample);
    let mut in_place = sample.clone();
    premultiply_rgba_in_place(&mut in_place);
    assert_eq!(in_place, expected);
}

#[test]
fn wndproc_prefilter_and_atomic_flags_preserve_active_routing_and_avoid_contention_stalls() {
    let _detour_guard = GLOBAL_DETOUR_TEST_LOCK.lock();
    use parking_lot::Mutex;
    use std::sync::mpsc;
    use std::time::Duration;
    use sunrise_gpui::interaction::{
        end_active_slider_drag, handle_focused_input_char, handle_focused_input_key_down,
        is_text_input_focused, lock_interaction_store_write_for_tests,
        register_interactive_target, set_focused_input_key, set_hovered_element,
        set_open_select_overlay, set_pressed_element, text_input_caret, InteractiveTargetSpec,
    };
    use sunrise_gpui::prepaint::clear_committed_hitboxes;
    use sunrise_gpui::wndproc::{
        global_input_router, register_global_input_router, sunrise_wndproc, WM_MOUSELEAVE,
    };
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;
    use windows::Win32::UI::WindowsAndMessaging::{
        WM_CHAR, WM_KEYDOWN, WM_LBUTTONDOWN, WM_MOUSEMOVE, WM_NCHITTEST, WM_PAINT, WM_SETCURSOR,
        WM_WINDOWPOSCHANGING,
    };

    let router = global_input_router().unwrap_or_else(|| {
        let r = Arc::new(Mutex::new(InputRouter::new()));
        register_global_input_router(r.clone());
        r
    });
    router.lock().reset();
    set_focused_input_key(None);
    let _ = set_hovered_element(None);
    let _ = set_pressed_element(None);
    set_open_select_overlay(None);
    let _ = end_active_slider_drag();
    clear_committed_hitboxes();

    // 1. Contention regression: holding InputRouter.lock() + INTERACTION_STORE.write() on a helper
    //    thread must not block pass-through dispatch of unhandled or idle input messages.
    let (ready_tx, ready_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let router_for_holder = router.clone();
    let holder = std::thread::spawn(move || {
        let _r_guard = router_for_holder.lock();
        let _i_guard = lock_interaction_store_write_for_tests();
        ready_tx.send(()).expect("signal locks held");
        let _ = release_rx.recv();
    });
    ready_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("helper thread acquired locks");

    let (done_tx, done_rx) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        let hwnd = HWND::default();
        for (msg, wp, lp) in [
            (WM_PAINT, WPARAM(0), LPARAM(0)),
            (WM_NCHITTEST, WPARAM(0), LPARAM(0)),
            (WM_SETCURSOR, WPARAM(0), LPARAM(0)),
            (WM_WINDOWPOSCHANGING, WPARAM(0), LPARAM(0)),
            (WM_MOUSEMOVE, WPARAM(0), LPARAM((12 << 16) | 24)),
            (WM_LBUTTONDOWN, WPARAM(0), LPARAM((12 << 16) | 24)),
            (WM_CHAR, WPARAM('z' as usize), LPARAM(0)),
            (WM_KEYDOWN, WPARAM(b'Z' as usize), LPARAM(0)),
        ] {
            let _ = unsafe { sunrise_wndproc(hwnd, msg, wp, lp) };
        }
        let _ = done_tx.send(());
    });
    let completed = done_rx.recv_timeout(Duration::from_millis(500));
    let _ = release_tx.send(());
    let _ = holder.join();
    let _ = worker.join();
    assert!(
        completed.is_ok(),
        "sunrise_wndproc stalled on contended InputRouter / INTERACTION_STORE locks"
    );

    // 2. Active drawer pointer routing still consumes hits inside drawer_rect and clears on leave.
    {
        let mut r = router.lock();
        r.set_drawer_open(true);
        r.drawer_rect = Some(ClipRectF::new(100.0, 50.0, 400.0, 350.0));
    }
    let inside_lp = LPARAM((120 << 16) | 150);
    let move_res = unsafe { sunrise_wndproc(HWND::default(), WM_MOUSEMOVE, WPARAM(0), inside_lp) };
    assert_eq!(move_res, LRESULT(0));
    assert!(router.lock().pointer_in_overlay());

    let click_res =
        unsafe { sunrise_wndproc(HWND::default(), WM_LBUTTONDOWN, WPARAM(0), inside_lp) };
    assert_eq!(click_res, LRESULT(0));

    let _ = unsafe { sunrise_wndproc(HWND::default(), WM_MOUSELEAVE, WPARAM(0), LPARAM(0)) };
    assert!(!router.lock().pointer_in_overlay());
    let evs = router.lock().drain_egui_events();
    assert!(evs.iter().any(|e| matches!(e, egui::Event::PointerMoved(_))));
    assert!(evs.iter().any(|e| matches!(e, egui::Event::PointerButton { pressed: true, .. })));
    assert!(evs.iter().any(|e| matches!(e, egui::Event::PointerGone)));
    router.lock().reset();

    // 3. Atomic text input focus flag mirrors both write sites (set_focused_input_key and Escape).
    let input_key = "prefilter-test-input";
    register_interactive_target(InteractiveTargetSpec {
        element_id: input_key.to_owned(),
        node_key: input_key.to_owned(),
        focus_input_key: Some(input_key.to_owned()),
        focus_initial_value: Some(String::new()),
        ..Default::default()
    });
    assert!(!is_text_input_focused());
    set_focused_input_key(Some(input_key));
    assert!(is_text_input_focused());
    assert!(handle_focused_input_char('h' as u32));
    assert!(handle_focused_input_char('i' as u32));
    assert_eq!(text_input_caret(input_key), Some(("hi".to_owned(), 2)));
    assert!(handle_focused_input_key_down(VK_ESCAPE.0 as u32, false));
    assert!(!is_text_input_focused());
    set_focused_input_key(None);
}
