use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use sunrise_abi::*;

#[test]
fn sunrise_caps_roundtrip_and_tiers() {
    let all = SunriseCaps::tier0() | SunriseCaps::tier1() | SunriseCaps::tier2();
    let json = serde_json::to_string(&all).unwrap();
    let parsed: SunriseCaps = serde_json::from_str(&json).unwrap();
    assert_eq!(all, parsed);
    assert!(all.contains(SunriseCaps::OVERLAY_DCOMP));
    assert!(all.contains(SunriseCaps::GATEWAY_DISPATCH));
    assert_eq!(all.names().len(), 14);
    for name in all.names() {
        assert_eq!(SunriseCaps::from_name(name), Some(SunriseCaps::from_name(name).unwrap()));
    }
    let components = SunriseCaps::tier_components();
    assert_eq!(components.names().len(), 20);
    let full = SunriseCaps::all_verified();
    assert_eq!(full, all | components);
    assert_eq!(full.names().len(), 34);
    assert!(full.contains(SunriseCaps::MANA_CHECKBOX));
    assert!(full.contains(SunriseCaps::MANA_PALETTE_TOKENS));
    assert_eq!(SunriseCaps::from_name("NONEXISTENT_CAP"), None);
}

#[test]
fn locator_table_and_style_map_validation() {
    let mut text_fields = BTreeMap::new();
    text_fields.insert("color".to_owned(), 136);
    text_fields.insert("font_size".to_owned(), 56);
    text_fields.insert("line_height".to_owned(), 88);
    let mut style_map = StyleOffsetMap {
        struct_size: 640,
        interactivity_style_ptr_offset: 0x448,
        fields: BTreeMap::new(),
        text_struct_size: 208,
        text_fields,
    };
    style_map.fields.insert("display".to_owned(), 631);
    style_map.fields.insert("overflow".to_owned(), 624);
    style_map.fields.insert("visibility".to_owned(), 626);
    style_map.fields.insert("position".to_owned(), 629);
    style_map.fields.insert("size".to_owned(), 488);
    style_map.fields.insert("margin".to_owned(), 536);

    assert!(style_map.validate_bounds());
    assert!(style_map.validate_text_bounds());
    assert!(style_map.validate_non_overlapping(&[
        ("size", 16),
        ("margin", 32),
        ("overflow", 2),
        ("visibility", 1),
        ("position", 1),
        ("display", 1),
    ]));
    assert!(style_map.validate_text_non_overlapping(&[
        ("font_size", 8),
        ("line_height", 8),
        ("color", 20),
    ]));
    assert!(!style_map.validate_non_overlapping(&[
        ("overflow", 4),
        ("visibility", 1),
    ]));

    assert_eq!(LOCATOR_SCHEMA_VERSION, 41);
    assert_eq!(CANONICAL_RVA_KEYS.len(), 176);
    assert_eq!(CANONICAL_OFFSET_KEYS.len(), 78);

    let mut table = LocatorTable {
        fingerprint: Some(BuildFingerprint {
            file_version: "2.0.101989".to_owned(),
            file_size: 569_340_856,
            image_size: 0x2200_0000,
            sampled_blake3: "deadbeef".to_owned(),
            schema_version: LOCATOR_SCHEMA_VERSION,
        }),
        resolved_caps: 0,
        quarantined_hooks: Vec::new(),
        hook_problems: BTreeMap::from([("chat_plan".to_owned(), "moved".to_owned())]),
        rvas: BTreeMap::new(),
        globals: BTreeMap::new(),
        struct_offsets: BTreeMap::new(),
        style_map,
    };
    table.enable_cap(SunriseCaps::GATEWAY_DISPATCH);
    table.quarantine("taffy_node_style");
    assert!(table.has_cap(SunriseCaps::GATEWAY_DISPATCH));
    assert!(table.is_quarantined("taffy_node_style"));
    assert_eq!(table.missing_rvas().len(), CANONICAL_RVA_KEYS.len());

    let encoded = serde_json::to_string(&table).unwrap();
    let decoded: LocatorTable = serde_json::from_str(&encoded).unwrap();
    assert_eq!(table, decoded);
}

#[test]
fn ui_nodes_templates_and_snowflake_parsing() {
    assert_eq!(
        parse_snowflake_element_id("message-time-123456789012345678"),
        Some((SLOT_MESSAGE_TIME, 123456789012345678))
    );
    assert_eq!(
        parse_snowflake_element_id("username-badges-42"),
        Some((SLOT_USERNAME_BADGES, 42))
    );
    assert_eq!(
        parse_snowflake_element_id("message-content-999"),
        Some((SLOT_MESSAGE_ACCESSORY, 999))
    );
    assert_eq!(
        parse_snowflake_element_id("member-row-77"),
        Some((SLOT_MEMBER_LIST_DECORATOR, 77))
    );
    assert_eq!(parse_snowflake_element_id("message-time-not-a-number"), None);

    let expr = TemplateExpr::Concat(vec![
        TemplateExpr::Const(ExprValue::Str("+".to_owned())),
        TemplateExpr::FormatDecimal {
            value: Box::new(TemplateExpr::Div(
                Box::new(TemplateExpr::Meta("latency_ms".to_owned())),
                Box::new(TemplateExpr::Const(ExprValue::Float(1000.0))),
            )),
            precision: 2,
            suffix: "s".to_owned(),
        },
    ]);
    let tpl = TemplateDef {
        plugin_id: "message-latency".to_owned(),
        slot_id: SLOT_MESSAGE_TIME.to_owned(),
        when_expr: Some(TemplateExpr::Gt(
            Box::new(TemplateExpr::Meta("latency_ms".to_owned())),
            Box::new(TemplateExpr::Const(ExprValue::Int(0))),
        )),
        badge_text: Some(expr),
        fg_expr: None,
        bg_expr: None,
        classes: vec!["latency-pill".to_owned()],
        style: StyleProps {
            font_size: Some(11.0),
            monospace: Some(true),
            motion: Some(MotionPreset::Snappy),
            ..Default::default()
        },
        on_click: Some(1),
        ..Default::default()
    };
    let json = serde_json::to_string(&tpl).unwrap();
    let round: TemplateDef = serde_json::from_str(&json).unwrap();
    assert_eq!(tpl, round);

    let op = UiOp::ReplaceTree {
        root: Some(1),
        nodes: vec![UiNode {
            id: 1,
            widget_type: WidgetType::Badge("ok".to_owned()),
            style: StyleProps {
                padding: Some(Edges::symmetric(2.0, 6.0)),
                bg: Some(ColorValue::Rgba(30, 40, 50, 255)),
                direction: Some(FlexDir::Row),
                ..Default::default()
            },
            classes: vec!["badge".to_owned()],
            on_click: None,
            on_change: None,
            children: Vec::new(),
            bind: Some(BindTarget::Setting {
                plugin_id: "demo".to_owned(),
                key: "enabled".to_owned(),
            }),
            ..Default::default()
        }],
    };
    let op_json = serde_json::to_string(&op).unwrap();
    let op_round: UiOp = serde_json::from_str(&op_json).unwrap();
    assert_eq!(op, op_round);

    let owned = OwnedUiEvent {
        plugin_id: "demo".to_owned(),
        handler_id: 7,
        surface_id: Some("modal:1".to_owned()),
        node_key: Some("toggle-key".to_owned()),
        event: UiEvent::Toggle(true),
    };
    let owned_json = serde_json::to_string(&owned).unwrap();
    let owned_round: OwnedUiEvent = serde_json::from_str(&owned_json).unwrap();
    assert_eq!(owned, owned_round);
}

#[test]
fn css_stylesheet_serde_with_arc_font_bytes() {
    let mut sheet = CompiledStylesheet {
        id: "test-theme".to_owned(),
        layer_order: LayerOrder::Theme,
        ..Default::default()
    };
    let sym = sheet.interner.intern("message-time-");
    assert_eq!(sheet.interner.resolve(sym), Some("message-time-"));
    sheet.fonts.push(FontFaceSpec {
        own_name: String::new(),
        family: "TestMono".to_owned(),
        ttf_bytes: Arc::from([1u8, 2, 3, 4]),
        weight: 400,
        italic: false,
    });
    sheet.rules.push(CompiledRule {
        id: 1,
        layer: LayerOrder::Theme,
        order_index: 0,
        selector: CompiledSelector {
            head: SelectorCompound {
                predicates: vec![SelectorPredicate::IdPrefix(sym)],
            },
            chain: Vec::new(),
            specificity: 100,
        },
        taffy: TaffyPatch {
            display: Some(DisplayValue::Flex),
            width: Some(LengthValue::Calc { percent: 100.0, px: -48.0 }),
            ..Default::default()
        },
        visual: VisualStylePatch {
            opacity: Some(0.9),
            ..Default::default()
        },
        effect: EffectPatch::default(),
    });
    let json = serde_json::to_string(&sheet).unwrap();
    let round: CompiledStylesheet = serde_json::from_str(&json).unwrap();
    assert_eq!(sheet, round);
}

#[test]
fn rest_header_scrubbing_and_sandbox_helpers() {
    let mut headers = BTreeMap::new();
    headers.insert("Authorization".to_owned(), "secret-token".to_owned());
    headers.insert("Cookie".to_owned(), "sid=abc".to_owned());
    headers.insert("Content-Type".to_owned(), "application/json".to_owned());
    let req = RestRequest {
        method: HttpMethod::Post,
        path: "/api/v10/channels/1/messages".to_owned(),
        headers,
        body: Some("{}".to_owned()),
    }
    .scrubbed();
    assert!(!req.headers.contains_key("Authorization"));
    assert!(!req.headers.contains_key("Cookie"));
    assert_eq!(req.headers.get("Content-Type").map(String::as_str), Some("application/json"));

    let args = build_sandbox_args(1280, 720);
    assert!(args.contains(&"--secrets".to_owned()));
    assert!(args.contains(&"file".to_owned()));
    assert!(args.contains(&"--multi-instance".to_owned()));
    assert!(args.contains(&"--no-tray".to_owned()));
    assert!(args.contains(&"--no-store".to_owned()));
    assert!(args.contains(&"--in-window-popups".to_owned()));

    let paths = SandboxPaths::from_root(r"C:\Temp\sb", "phoenix-2.0.101989");
    let env = paths.build_env();
    assert_eq!(env.get(SANDBOX_ENV_VAR).map(String::as_str), Some("1"));
    assert!(env.contains_key("LIBDISCORD_DATA_DIR"));
    assert!(env.contains_key("LIBDISCORD_ROAMING_DIR"));
    assert!(env.contains_key("DISCORD_USER_DATA_DIR"));
    assert!(env.contains_key("DISCORD_DESKTOP_LOG_DIR"));

    assert!(is_path_inside(
        Path::new(r"C:\Users\User\AppData\Local\Discord\phoenix-2.0.101989"),
        Path::new(r"c:/users/user/appdata/local/discord/"),
    ));
    assert!(!is_path_inside(
        Path::new(r"C:\Users\User\AppData\Local\DiscordSunrise\.sandbox"),
        Path::new(r"C:\Users\User\AppData\Local\Discord"),
    ));
    assert!(is_blocked_registry_subkey(r"Software\Microsoft\Windows\Windows Error Reporting\RuntimeExceptionHelperModules"));
    assert!(is_blocked_registry_subkey(r"SOFTWARE\Classes\Discord"));
    assert!(!is_blocked_registry_subkey(r"Software\DiscordSunrise"));
}

#[test]
fn sandbox_path_and_registry_canonicalization_blocks_bypasses() {
    let forbidden_root = Path::new(r"C:\Users\alice\AppData\Roaming\discord");
    let sandbox_root = Path::new(r"C:\sandbox");

    // Verified bypass cases: NT prefixes, .. traversal, repeated separators, double-backslash registry
    assert!(is_path_inside(
        Path::new(r"\\?\C:\Users\alice\AppData\Roaming\discord\Local Storage"),
        forbidden_root,
    ));
    assert!(is_path_inside(
        Path::new(r"C:\safe\..\Users\alice\AppData\Roaming\discord\Local Storage"),
        forbidden_root,
    ));
    assert!(!is_path_inside(
        Path::new(r"C:\sandbox\..\Users\alice\AppData\Roaming\discord"),
        sandbox_root,
    ));
    assert!(is_path_inside(
        Path::new(r"C:\\Users\alice\AppData\Roaming\discord\Local Storage"),
        forbidden_root,
    ));
    assert!(is_blocked_registry_subkey(r"SOFTWARE\\Classes\Discord"));

    // Additional NT/device prefixes and UNC paths
    assert!(is_path_inside(
        Path::new(r"\\.\C:\Users\alice\AppData\Roaming\discord\Local Storage"),
        forbidden_root,
    ));
    assert!(is_path_inside(
        Path::new(r"\??\C:\Users\alice\AppData\Roaming\discord\Local Storage"),
        forbidden_root,
    ));
    assert_eq!(
        sunrise_abi::sandbox::normalize_win_path(Path::new(
            r"\\?\UNC\server\share\dir\..\discord\Local Storage\"
        )),
        r"\\server\share\discord\local storage"
    );
    assert!(is_path_inside(
        Path::new(r"\\?\UNC\server\share\dir\..\discord\Local Storage"),
        Path::new(r"\\server\share\discord"),
    ));
    assert!(is_path_inside(
        Path::new(r"\\server\\share\\\discord\.\sub\..\Local Storage"),
        Path::new(r"\\server\share\discord"),
    ));
    // Clamping .. at drive and UNC roots
    assert_eq!(
        sunrise_abi::sandbox::normalize_win_path(Path::new(r"C:\..\..\Users\.\alice\")),
        r"c:\users\alice"
    );
    assert_eq!(
        sunrise_abi::sandbox::normalize_win_path(Path::new(r"\\server\share\..\..\foo")),
        r"\\server\share\foo"
    );

    // Registry subkey normalization and component boundary matching
    assert!(is_blocked_registry_subkey(r"SOFTWARE/\Classes\Discord"));
    assert!(is_blocked_registry_subkey(r"\SOFTWARE\\Classes\Discord\"));
    assert!(is_blocked_registry_subkey(
        r"Software\Microsoft\Windows\\Windows Error Reporting//RuntimeExceptionHelperModules"
    ));
    assert!(is_blocked_registry_subkey(r"///Windows Error Reporting///"));
    assert!(!is_blocked_registry_subkey(r"Software\ClassesExtra\Discord"));
    assert!(!is_blocked_registry_subkey(r"Software\MyWindows Error Reporting"));
    assert!(!is_blocked_registry_subkey(""));
}

#[test]
fn boot_state_pod_layout_and_atomic_fault_recording() {
    let mut state = BootState::new(4242, 1_000_000);
    state.set_active_hook(3, "gateway_dispatch_single");
    let mut buf = state.to_bytes();
    assert_eq!(buf.len(), BOOT_STATE_SIZE);

    unsafe {
        BootState::record_fault_atomic(buf.as_mut_ptr(), 0xC000_0005, 0x1400_1234, 0x1234);
        BootState::set_heartbeat_atomic(buf.as_mut_ptr(), 1_001_500);
    }

    let mut parsed = BootState::from_bytes(&buf).unwrap();
    assert_eq!(parsed.boot_phase(), BootPhase::Crashed);
    assert_eq!(parsed.fault_hook_id, 3);
    assert_eq!(parsed.fault_code, 0xC000_0005);
    assert_eq!(parsed.fault_rva, 0x1234);
    assert_eq!(parsed.fault_hook_str(), "gateway_dispatch_single");
    assert_eq!(parsed.last_heartbeat_ms, 1_001_500);

    assert!(parsed.quarantine_active_hook());
    assert!(parsed.is_hook_quarantined("gateway_dispatch_single"));
    assert_eq!(parsed.quarantined_mask, 1u64 << 2);
    assert_eq!(parsed.quarantined_list(), vec!["gateway_dispatch_single".to_owned()]);

    assert_eq!(BootStage::NormalBoot.next_on_failure(1), BootStage::PartialSafeMode);
    assert_eq!(BootStage::NormalBoot.next_on_failure(2), BootStage::MinimalMode);
    assert_eq!(BootStage::NormalBoot.next_on_failure(4), BootStage::VanillaFallback);
}

#[test]
fn endpoint_rules_and_chatbar_anchor_serde() {
    let chatbar_json = r#"{
        "button_id": "custom-toggle",
        "plugin_id": "demo-plugin",
        "anchor": "left-of-gift",
        "tooltip": "Toggle Demo",
        "svg_asset_path": "sunrise/icons/demo/off.svg",
        "active_svg_asset_path": "sunrise/icons/demo/on.svg",
        "active": true,
        "handler_id": 7
    }"#;
    let parsed: ChatbarButtonSpec = serde_json::from_str(chatbar_json).unwrap();
    assert_eq!(parsed.anchor, ChatbarAnchor::LeftOfGift);
    assert_eq!(parsed.icon_id, 0);
    assert_eq!(
        parsed.active_svg_asset_path.as_deref(),
        Some("sunrise/icons/demo/on.svg")
    );

    let legacy_json = r#"{
        "button_id": "right-btn",
        "anchor": "right-of-emoji",
        "active_icon": "sunrise/icons/demo/alt.svg"
    }"#;
    let parsed_right: ChatbarButtonSpec = serde_json::from_str(legacy_json).unwrap();
    assert_eq!(parsed_right.anchor, ChatbarAnchor::RightOfEmoji);
    assert_eq!(
        parsed_right.active_svg_asset_path.as_deref(),
        Some("sunrise/icons/demo/alt.svg")
    );

    let rule_json = r#"{
        "id": "rule-1",
        "plugin_id": "net-mod",
        "method": "POST",
        "path_pattern": "/channels/*/typing",
        "action": "drop"
    }"#;
    let rule: EndpointRuleSpec = serde_json::from_str(rule_json).unwrap();
    assert_eq!(rule.rule_id, "rule-1");
    assert_eq!(rule.action, EndpointRuleAction::Drop);
    assert!(rule.matches("post", "/channels/123456789/typing"));
    assert!(rule.matches("POST", "/api/v9/channels/123456789/typing?foo=1"));
    assert!(!rule.matches("GET", "/channels/123456789/typing"));
    assert!(!rule.matches("POST", "/channels/123/456/typing"));
    assert!(matches_endpoint_path_pattern(
        "/channels/**/messages",
        "/api/v10/channels/12/34/messages"
    ));
    assert!(matches_endpoint_path_pattern("/**", "/users/@me"));
}

#[test]
fn shortcuts_are_parsed_and_the_ones_others_need_are_refused() {
    let parse = |text: &str| text.parse::<Shortcut>();
    let shortcut = |ctrl, shift, alt, key: u32| Shortcut {
        ctrl,
        shift,
        alt,
        key,
    };
    for text in ["ctrl-shift-q", "Shift+Ctrl+Q", "control - shift - q"] {
        assert_eq!(parse(text), Ok(shortcut(true, true, false, 0x51)), "{text}");
    }
    assert_eq!(parse("alt-7"), Ok(shortcut(false, false, true, 0x37)));
    assert_eq!(parse("ctrl-f"), Ok(shortcut(true, false, false, 0x46)));
    assert_eq!(parse("ctrl-f1"), Ok(shortcut(true, false, false, 0x70)));
    assert_eq!(parse("ctrl-alt-f24"), Ok(shortcut(true, false, true, 0x87)));
    assert_eq!(parse("ctrl-up"), Ok(shortcut(true, false, false, 0x26)));
    assert_eq!(parse("Ctrl+Down"), Ok(shortcut(true, false, false, 0x28)));

    for text in ["", "ctrl", "ctrl-", "ctrl-f0", "ctrl-f25", "ctrl-\u{e9}", "ctrl-qq", "win-q", "q-ctrl"] {
        assert_eq!(parse(text), Err(ShortcutError::UnknownKey), "{text}");
    }
    for text in ["q", "shift-q", "f5"] {
        assert_eq!(parse(text), Err(ShortcutError::NoModifier), "{text}");
    }
    for text in ["ctrl-shift-s", "ctrl-shift-i", "ctrl-c", "ctrl-v", "alt-f4", "alt-shift-f4"] {
        assert!(matches!(parse(text), Err(ShortcutError::Taken(_))), "{text}");
    }
    for text in ["ctrl-shift-f4", "ctrl-shift-c", "ctrl-alt-s"] {
        assert!(parse(text).is_ok(), "{text}");
    }
}

#[test]
fn sensitive_and_forbidden_plugin_header_classification_and_scrubbing() {
    for name in [
        "Authorization",
        " authorization ",
        "\tAuthorization\r\n",
        "Cookie",
        "Set-Cookie",
        "Set-Cookie2",
        "Proxy-Authorization",
        "X-Discord-MFA-Authorization",
        "X-Super-Properties",
        "X-Discord-Properties",
        "X-Fingerprint",
        "X-Installation-Id",
        "X-Debug-Options",
        "X-Context-Properties",
        " x-discord-mfa-authorization ",
    ] {
        assert!(is_sensitive_header(name), "expected sensitive: {name:?}");
    }
    for name in ["Content-Type", "Accept", "X-Audit-Log-Reason", "User-Agent"] {
        assert!(!is_sensitive_header(name), "expected non-sensitive: {name:?}");
    }

    for name in [
        "Host",
        " host ",
        "Content-Length",
        "Transfer-Encoding",
        "Connection",
        "Upgrade",
        "TE",
        "Keep-Alive",
        "Proxy-Connection",
        "Trailer",
    ] {
        assert!(is_forbidden_plugin_header(name), "expected forbidden: {name:?}");
    }
    for name in ["Content-Type", "Accept", "X-Audit-Log-Reason", "X-Custom"] {
        assert!(!is_forbidden_plugin_header(name), "expected allowed: {name:?}");
    }

    let sensitive_headers = BTreeMap::from([
        ("Authorization".to_owned(), "secret".to_owned()),
        (" authorization ".to_owned(), "padded".to_owned()),
        ("Cookie".to_owned(), "sid=1".to_owned()),
        ("Set-Cookie".to_owned(), "sid=2".to_owned()),
        ("Set-Cookie2".to_owned(), "sid=3".to_owned()),
        ("Proxy-Authorization".to_owned(), "Basic abc".to_owned()),
        ("X-Discord-MFA-Authorization".to_owned(), "mfa-token".to_owned()),
        ("X-Super-Properties".to_owned(), "super".to_owned()),
        ("X-Discord-Properties".to_owned(), "props".to_owned()),
        ("X-Fingerprint".to_owned(), "fp".to_owned()),
        ("X-Installation-Id".to_owned(), "install".to_owned()),
        ("X-Debug-Options".to_owned(), "dbg".to_owned()),
        ("X-Context-Properties".to_owned(), "ctx".to_owned()),
        ("Content-Type".to_owned(), "application/json".to_owned()),
        ("Accept".to_owned(), "application/json".to_owned()),
        ("X-Audit-Log-Reason".to_owned(), "moderation".to_owned()),
    ]);

    let req = RestRequest {
        method: HttpMethod::Post,
        path: "/api/v10/channels/1/messages".to_owned(),
        headers: sensitive_headers.clone(),
        body: Some("{}".to_owned()),
    }
    .scrubbed();
    assert_eq!(req.headers.len(), 3);
    assert_eq!(req.headers.get("Content-Type").map(String::as_str), Some("application/json"));
    assert_eq!(req.headers.get("Accept").map(String::as_str), Some("application/json"));
    assert_eq!(req.headers.get("X-Audit-Log-Reason").map(String::as_str), Some("moderation"));

    let resp = RestResponse {
        status: 200,
        headers: sensitive_headers,
        body: "{}".to_owned(),
    }
    .scrubbed();
    assert_eq!(resp.headers.len(), 3);
    assert_eq!(resp.headers.get("Content-Type").map(String::as_str), Some("application/json"));
    assert_eq!(resp.headers.get("Accept").map(String::as_str), Some("application/json"));
    assert_eq!(resp.headers.get("X-Audit-Log-Reason").map(String::as_str), Some("moderation"));
}

#[test]
fn sensitive_rest_path_detection_covers_auth_mfa_and_fail_closed_variants() {
    let sensitive = [
        "/api/v9/auth/login",
        "/api/v10/auth/login",
        "/api/v10/auth/mfa/totp",
        "/api/auth/login",
        "/auth/login",
        "/auth",
        "auth",
        "auth/",
        "/api/v9/oauth2/authorize",
        "/api/v10/oauth2/token",
        "/api/v9/users/@me/mfa",
        "/api/v9/users/@me/mfa/codes",
        "/api/v10/users/@me/mfa/totp/enable",
        "/api/v9/users/@me/tokens",
        "/api/v9/users/@me/billing/payment-sources",
        "/api/v9/users/@me/connections",
        "/api/v9/users/@me/sessions",
        "/api/v9/users/@me/phone",
        "/api/v9/users/@me/email",
        "/api/v9/users/@me/delete",
        "/api/v9/users/@me/disable",
        "/api/v9/users/@me/harvest",
        "/api/v9/users/@me/remote-auth",
        "/api/v9/remote-auth/login",
        "/remote-auth/",
        "/api/v9/mfa/finish",
        "/api/v9/phone-verifications/verify",
        "/api/v9/billing/orders/1",
        "/api/v9/connections/steam/authorize",
        "/api/v9/users/@me",
        "/api/v9/users/@me?with_analytics_token=true",
        // Case variants
        "/API/V9/AUTH/LOGIN",
        "/Api/V10/Users/@Me/MFA/Codes",
        "/API/OAuth2/Authorize",
        // Query strings and fragments
        "/api/v9/auth/login?undelete=false",
        "/api/v9/users/@me/mfa/codes#section",
        // Duplicate and trailing slashes
        "//api/v9//auth/login/",
        "///auth///mfa/totp",
        // Traversal, percent-encoded separators, and malformed paths (fail closed)
        "/api/v9/channels/../auth/login",
        "/api/v9/channels/%2e%2e/auth/login",
        "/api/v9/channels/%2E%2E/auth/login",
        "/api/v9/auth%2flogin",
        "/api/v9/auth%2Flogin",
        "/api/v9/./channels/123",
        "/api/v9/users/%40me/mfa/codes",
        "/api/v9/channels\\123",
        "https://discord.com/api/v9/channels/123",
        "",
        "   ",
        "?only=query",
        // Percent-encoded route segments (single-encoded)
        "/api/v10/%61uth/login",
        "/api/v10/%41UTH/login",
        "/api/v10/users/%40%6de",
        "/api/v10/users/@me/%74okens",
        "/%61pi/v10/auth/login",
        "/api/%7610/auth/login",
        "/api/v10/users/%40me/%6dfa/codes",
        // Double-encoded paths (fail closed)
        "/api/v10/channels/%252e%252e/auth/login",
        "/api/v10/%2561uth/login",
        // Malformed percent escapes, invalid UTF-8, and decoded control/separator bytes (fail closed)
        "/api/v10/channels/%",
        "/api/v10/channels/%2",
        "/api/v10/channels/%ZZ",
        "/api/v10/channels/%FF/messages",
        "/api/v10/channels/123%00",
        "/api/v10/channels/123%0a",
        "/api/v10/channels/123%5c456",
        "/api/v10/channels/%2e/messages",
        "/api/v10/channels/.%2e/auth/login",
        "/api/v10/channels/..;/auth/login",
    ];
    for path in sensitive {
        assert!(is_sensitive_rest_path(path), "expected sensitive: {path}");
    }

    let benign = [
        "/api/v9/channels/123456",
        "/api/v10/channels/123456/messages",
        "/api/v9/channels/123456/typing",
        "/api/v9/guilds/123456/channels",
        "/api/v9/users/@me/guilds",
        "/api/v9/users/@me/channels",
        "/api/v9/users/@me/relationships",
        "/api/v9/users/123456/profile",
        "/api/v9/invites/abc123",
        "/api/v9/channels/123/messages/456/reactions/%F0%9F%91%8D/@me",
        "/api/v9/channels/123/messages/search?content=a%2fb&q=..",
        "/channels/123456/messages",
    ];
    for path in benign {
        assert!(!is_sensitive_rest_path(path), "expected benign: {path}");
    }
}

#[test]
fn endpoint_rule_spec_validation_enforces_required_fields_and_length_bounds() {
    let valid_boundary = EndpointRuleSpec {
        rule_id: "r".repeat(MAX_ENDPOINT_RULE_ID_LEN),
        plugin_id: "plugin-a".to_owned(),
        method: "M".repeat(MAX_ENDPOINT_METHOD_LEN),
        path_pattern: format!("/{}", "p".repeat(MAX_ENDPOINT_PATH_PATTERN_LEN - 1)),
        action: EndpointRuleAction::Drop,
    };
    assert!(validate_endpoint_rule_spec(&valid_boundary).is_ok());

    let invalid_cases = [
        EndpointRuleSpec {
            rule_id: "   ".to_owned(),
            ..valid_boundary.clone()
        },
        EndpointRuleSpec {
            rule_id: "r".repeat(MAX_ENDPOINT_RULE_ID_LEN + 1),
            ..valid_boundary.clone()
        },
        EndpointRuleSpec {
            rule_id: "bad\nid".to_owned(),
            ..valid_boundary.clone()
        },
        EndpointRuleSpec {
            method: "".to_owned(),
            ..valid_boundary.clone()
        },
        EndpointRuleSpec {
            method: "M".repeat(MAX_ENDPOINT_METHOD_LEN + 1),
            ..valid_boundary.clone()
        },
        EndpointRuleSpec {
            method: "POST\r".to_owned(),
            ..valid_boundary.clone()
        },
        EndpointRuleSpec {
            path_pattern: "\t ".to_owned(),
            ..valid_boundary.clone()
        },
        EndpointRuleSpec {
            path_pattern: format!("/{}", "a".repeat(MAX_ENDPOINT_PATH_PATTERN_LEN)),
            ..valid_boundary.clone()
        },
        EndpointRuleSpec {
            path_pattern: "/channels/\0/typing".to_owned(),
            ..valid_boundary.clone()
        },
    ];

    for spec in &invalid_cases {
        assert!(
            validate_endpoint_rule_spec(spec).is_err(),
            "expected validation error for {spec:?}"
        );
    }
}
