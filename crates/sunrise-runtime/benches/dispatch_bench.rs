use std::collections::BTreeMap;
use std::hint::black_box;
use std::sync::Arc;
use std::time::Instant;
use sunrise_abi::{
    BridgeError, CommandDef, CompiledStylesheet, EndpointRuleSpec, GatewayEvent, HttpMethod,
    KeybindDef, ModalSpec, NoticeRequest, PluginManifest, PluginPermission, PluginSettingDef,
    RestRequest, RestResponse, ShadowStoreReader, SlotCommitBatch, SlotStatus, Snowflake,
    TemplateDef,
};
use sunrise_abi::ui::{
    ChatbarButtonSpec, ContextMenuItemSpec, GuiMutationRule, PluginSettingsSectionSpec,
    TitleBarButtonSpec,
};
use sunrise_runtime::{IpcRpcClient, RuntimeConfig, SunriseRuntime};

#[derive(Default)]
struct BenchBridge;

impl ShadowStoreReader for BenchBridge {
    fn get_user(&self, _: Snowflake) -> Option<sunrise_abi::UserRecord> { None }
    fn get_guild(&self, _: Snowflake) -> Option<sunrise_abi::GuildRecord> { None }
    fn get_channel(&self, _: Snowflake) -> Option<sunrise_abi::ChannelRecord> { None }
    fn get_member(&self, _: Snowflake, _: Snowflake) -> Option<sunrise_abi::MemberRecord> { None }
    fn get_message(&self, _: Snowflake) -> Option<sunrise_abi::MessageRecord> { None }
    fn get_voice_state(&self, _: Snowflake) -> Option<sunrise_abi::VoiceStateRecord> { None }
    fn get_presence(&self, _: Snowflake) -> Option<sunrise_abi::PresenceRecord> { None }
    fn get_relationships(&self) -> Vec<sunrise_abi::RelationshipRecord> { Vec::new() }
    fn is_message_deleted(&self, _: Snowflake) -> bool { false }
    fn get_message_edits(&self, _: Snowflake) -> Vec<sunrise_abi::MessageEdit> { Vec::new() }
    fn current_user_id(&self) -> Option<Snowflake> { Some(42) }
    fn get_read_state(&self, _: Snowflake) -> Option<sunrise_abi::ReadStateRecord> { None }
    fn get_typing(&self, _: Snowflake) -> Vec<sunrise_abi::TypingRecord> { Vec::new() }
}

impl sunrise_abi::MetaStore for BenchBridge {
    fn get_meta(&self, _: &str, _: Snowflake, _: &str) -> Option<String> { None }
    fn set_meta(&self, _: &str, _: Snowflake, _: &str, _: &str) -> Result<(), BridgeError> { Ok(()) }
    fn remove_meta(&self, _: &str, _: Snowflake, _: &str) -> Result<(), BridgeError> { Ok(()) }
    fn snapshot_meta(&self, _: &str, _: Snowflake) -> BTreeMap<String, String> { BTreeMap::new() }
}

impl sunrise_abi::SlotCommitSink for BenchBridge {
    fn commit_slot_batch(&self, _: SlotCommitBatch) -> Result<(), BridgeError> { Ok(()) }
    fn mount_template(&self, _: TemplateDef) -> Result<(), BridgeError> { Ok(()) }
    fn unmount_plugin_slots(&self, _: &str) -> Result<(), BridgeError> { Ok(()) }
    fn unmount_slot_target(&self, _: &str, _: &str, _: Option<Snowflake>) -> Result<(), BridgeError> { Ok(()) }
    fn slot_status(&self, _: &str) -> SlotStatus { SlotStatus::ActiveNative }
    fn upsert_gui_mutation(&self, _: GuiMutationRule) -> Result<(), BridgeError> { Ok(()) }
    fn remove_gui_mutation(&self, _: &str, _: &str) -> Result<(), BridgeError> { Ok(()) }
    fn clear_plugin_gui_mutations(&self, _: &str) -> Result<(), BridgeError> { Ok(()) }
    fn register_svg_asset(&self, _: &str, _: &str, _: Vec<u8>) -> Result<(), BridgeError> { Ok(()) }
    fn unregister_plugin_svg_assets(&self, _: &str) -> Result<(), BridgeError> { Ok(()) }
    fn upsert_chatbar_button(&self, _: ChatbarButtonSpec) -> Result<(), BridgeError> { Ok(()) }
    fn remove_chatbar_button(&self, _: &str, _: &str) -> Result<(), BridgeError> { Ok(()) }
    fn clear_plugin_chatbar_buttons(&self, _: &str) -> Result<(), BridgeError> { Ok(()) }
    fn upsert_title_bar_button(&self, _: TitleBarButtonSpec) -> Result<(), BridgeError> { Ok(()) }
    fn remove_title_bar_button(&self, _: &str, _: &str) -> Result<(), BridgeError> { Ok(()) }
    fn clear_plugin_title_bar_buttons(&self, _: &str) -> Result<(), BridgeError> { Ok(()) }
    fn add_context_menu_item(&self, _: ContextMenuItemSpec) -> Result<(), BridgeError> { Ok(()) }
    fn clear_plugin_context_menu_items(&self, _: &str) -> Result<(), BridgeError> { Ok(()) }
    fn register_settings_section(&self, _: PluginSettingsSectionSpec) -> Result<(), BridgeError> { Ok(()) }
    fn clear_plugin_settings_sections(&self, _: &str) -> Result<(), BridgeError> { Ok(()) }
    fn register_settings_schema(&self, _: &str, _: Vec<PluginSettingDef>) -> Result<(), BridgeError> { Ok(()) }
    fn clear_settings_schema(&self, _: &str) -> Result<(), BridgeError> { Ok(()) }
    fn open_modal(&self, _: ModalSpec) -> Result<(), BridgeError> { Ok(()) }
    fn close_modal(&self, _: &str, _: Option<&str>) -> Result<(), BridgeError> { Ok(()) }
    fn clear_plugin_modals(&self, _: &str) -> Result<(), BridgeError> { Ok(()) }
    fn upsert_endpoint_rule(&self, _: EndpointRuleSpec) -> Result<(), BridgeError> { Ok(()) }
    fn remove_endpoint_rule(&self, _: &str, _: &str) -> Result<(), BridgeError> { Ok(()) }
    fn clear_plugin_endpoint_rules(&self, _: &str) -> Result<(), BridgeError> { Ok(()) }
}

impl sunrise_abi::StylesheetRegistry for BenchBridge {
    fn upsert_stylesheet(&self, _: CompiledStylesheet) -> Result<(), BridgeError> { Ok(()) }
    fn remove_stylesheet(&self, _: &str) -> Result<(), BridgeError> { Ok(()) }
    fn set_stylesheet_enabled(&self, _: &str, _: bool) -> Result<(), BridgeError> { Ok(()) }
    fn list_stylesheet_ids(&self) -> Vec<String> { Vec::new() }
}

impl sunrise_abi::StorageProvider for BenchBridge {
    fn kv_get(&self, _: &str, _: &str) -> Result<Option<String>, BridgeError> { Ok(None) }
    fn kv_set(&self, _: &str, _: &str, _: &str, _: Option<u64>) -> Result<(), BridgeError> { Ok(()) }
    fn kv_delete(&self, _: &str, _: &str) -> Result<(), BridgeError> { Ok(()) }
    fn kv_list_keys(&self, _: &str, _: &str) -> Result<Vec<String>, BridgeError> { Ok(Vec::new()) }
    fn kv_bytes_used(&self, _: &str) -> Result<u64, BridgeError> { Ok(0) }
    fn config_get(&self, _: &str) -> Result<Option<String>, BridgeError> { Ok(None) }
    fn config_set(&self, _: &str, _: &str) -> Result<(), BridgeError> { Ok(()) }
    fn secret_get(&self, _: &str, _: &str) -> Result<Option<String>, BridgeError> { Ok(None) }
    fn secret_set(&self, _: &str, _: &str, _: &str) -> Result<(), BridgeError> { Ok(()) }
    fn secret_delete(&self, _: &str, _: &str) -> Result<(), BridgeError> { Ok(()) }
}

impl sunrise_abi::RestDispatcher for BenchBridge {
    fn dispatch_rest(&self, _: &str, _: RestRequest) -> Result<RestResponse, BridgeError> {
        Ok(RestResponse {
            status: 200,
            headers: BTreeMap::new(),
            body: String::new(),
        })
    }
}

impl sunrise_abi::ActionKeybindRegistry for BenchBridge {
    fn register_keybind(&self, _: KeybindDef) -> Result<(), BridgeError> { Ok(()) }
    fn unregister_plugin_keybinds(&self, _: &str) -> Result<(), BridgeError> { Ok(()) }
    fn register_command(&self, _: CommandDef) -> Result<(), BridgeError> { Ok(()) }
    fn unregister_plugin_commands(&self, _: &str) -> Result<(), BridgeError> { Ok(()) }
    fn list_commands(&self) -> Vec<CommandDef> { Vec::new() }
}

impl sunrise_abi::MessageBox for BenchBridge {
    fn move_reply(&self, _: sunrise_abi::ReplyMove) -> Result<(), BridgeError> { Ok(()) }
}

impl sunrise_abi::AccountActions for BenchBridge {
    fn run_account_action(&self, _: sunrise_abi::AccountAction) -> Result<(), BridgeError> { Ok(()) }
    fn shows_activity(&self) -> Option<bool> { None }
    fn mark_all_read(&self, _: sunrise_abi::MarkAllRead) -> Result<(), BridgeError> { Ok(()) }
}

impl sunrise_abi::RowDecorator for BenchBridge {}
impl sunrise_abi::PresenceFeed for BenchBridge {}
impl sunrise_abi::LoadedMessages for BenchBridge {
    fn loaded_messages(&self, _: Option<Snowflake>) -> Result<Vec<Arc<str>>, BridgeError> { Ok(Vec::new()) }
    fn loaded_message(&self, _: Snowflake) -> Option<Arc<str>> { None }
    fn keep_message(&self, _: &str, _: Snowflake) -> bool { false }
    fn forget_messages(&self, _: &str, _: Option<Snowflake>) {}
}
impl sunrise_abi::MediaControl for BenchBridge {
    fn watch_media(&self, _: sunrise_abi::MediaApp, _: &str, _: u32) -> Result<(), BridgeError> { Ok(()) }
    fn unwatch_media(&self, _: u32) {}
    fn media_heard(&self, _: u32) {}
    fn media_state(&self, _: sunrise_abi::MediaApp) -> Option<sunrise_abi::MediaState> { None }
    fn control_media(&self, _: sunrise_abi::MediaApp, _: sunrise_abi::MediaCommand) -> Result<(), BridgeError> { Ok(()) }
}
impl sunrise_abi::VoiceVolume for BenchBridge {
    fn voice_volume(&self, _: sunrise_abi::VoiceSource) -> Result<Option<f32>, BridgeError> { Ok(None) }
    fn set_voice_volume(&self, _: sunrise_abi::VoiceSource, _: f32) -> Result<(), BridgeError> { Ok(()) }
    fn raise_volume_limit(&self, _: &str, _: u32, _: sunrise_abi::VolumeLimit) -> Result<u32, BridgeError> { Ok(1) }
    fn volume_boosts(&self) -> sunrise_abi::VoiceBoosts {
        sunrise_abi::VoiceBoosts {
            people: BTreeMap::new(),
            streams: BTreeMap::new(),
        }
    }
    fn restore_volume_limit(&self, _: u32) {}
}
impl sunrise_abi::SyntheticGatewayInjector for BenchBridge {
    fn enqueue_synthetic_dispatch(&self, _: sunrise_abi::SyntheticReplayRequest) -> Result<(), BridgeError> { Ok(()) }
}
impl sunrise_abi::PluginNotifier for BenchBridge {
    fn log_plugin(&self, _: &str, _: &str, _: &str) {}
    fn show_notice(&self, _: NoticeRequest) {}
}

fn manifest(id: &str, permissions: PluginPermission, subscribed_events: Vec<String>) -> PluginManifest {
    PluginManifest {
        id: id.to_owned(),
        name: id.to_owned(),
        version: "1.0.0".to_owned(),
        description: "bench plugin".to_owned(),
        authors: vec!["bench".to_owned()],
        entry: "index.js".to_owned(),
        builtin: true,
        is_wasm: false,
        permissions,
        subscribed_events,
    }
}

fn bench(name: &str, iters: u32, mut f: impl FnMut()) {
    // Warmup
    for _ in 0..50 {
        f();
    }
    let start = Instant::now();
    for _ in 0..iters {
        f();
    }
    let elapsed = start.elapsed();
    let per_iter_ns = elapsed.as_nanos() as f64 / iters as f64;
    println!("{name:<48} {:>10.2} ns/iter ({iters} iters, total {:.2?})", per_iter_ns, elapsed);
}

fn main() {
    let bridge = Arc::new(BenchBridge);
    let (rpc, _) = IpcRpcClient::mock();
    let runtime = SunriseRuntime::new(RuntimeConfig::default(), bridge, Arc::new(rpc), None)
        .expect("runtime init");

    let perms = PluginPermission::GATEWAY_LISTEN
        | PluginPermission::GATEWAY_MUTATE
        | PluginPermission::REST_INTERCEPT;

    // Load 5 plugins mirroring built-in REST_INTERCEPT + GATEWAY_LISTEN plugins:
    // they register ctx.gateway.on("MESSAGE_CREATE", ...) and ctx.rest.onRequest(...)
    // and do not define onGatewayEvent, onRestRequest, or onRestResponse.
    for i in 0..5 {
        let id = format!("builtin-plugin-{i}");
        let src = r#"
            export default {
                start(ctx) {
                    ctx.gateway.on("MESSAGE_CREATE", () => null);
                    ctx.rest.onRequest(() => null);
                }
            };
        "#;
        runtime
            .load_js_plugin(manifest(&id, perms, vec!["*".to_owned()]), src, "index.js")
            .expect("load plugin");
    }

    let large_payload = serde_json::json!({
        "id": "1300000000000005000",
        "channel_id": "100000000000000001",
        "guild_id": "200000000000000002",
        "author": {
            "id": "42",
            "username": "tensor",
            "global_name": "Tensor",
            "avatar": "a_1234567890abcdef1234567890abcdef"
        },
        "content": "Hello world! ".repeat(40),
        "embeds": [],
        "attachments": []
    })
    .to_string();

    let unmatched_evt = GatewayEvent {
        name: "PRESENCE_UPDATE".to_owned(),
        domain_id: 0,
        payload_json: large_payload.clone(),
        seq: Some(100),
        synthetic: false,
    };

    let matched_evt = GatewayEvent {
        name: "MESSAGE_CREATE".to_owned(),
        domain_id: 0,
        payload_json: large_payload,
        seq: Some(101),
        synthetic: false,
    };

    let rest_req = RestRequest {
        method: HttpMethod::Post,
        path: "/api/v9/channels/100000000000000001/messages".to_owned(),
        headers: BTreeMap::from([
            ("content-type".to_owned(), "application/json".to_owned()),
            ("x-super-properties".to_owned(), "eyJvcyI6IldpbmRvd3MifQ==".to_owned()),
        ]),
        body: Some(serde_json::json!({ "content": "Hello from benchmark! ".repeat(20) }).to_string()),
    };

    let rest_resp = RestResponse {
        status: 200,
        headers: BTreeMap::from([("content-type".to_owned(), "application/json".to_owned())]),
        body: serde_json::json!({
            "id": "1300000000000005000",
            "content": "Response body ".repeat(40),
        })
        .to_string(),
    };

    println!("=== sunrise-runtime JsHost dispatch microbenchmark ===");
    bench("dispatch_gateway_event (unmatched, 5 plugins)", 2_000, || {
        black_box(runtime.dispatch_gateway_event(black_box(&unmatched_evt)).unwrap());
    });
    bench("dispatch_gateway_event (matched, 5 plugins)", 2_000, || {
        black_box(runtime.dispatch_gateway_event(black_box(&matched_evt)).unwrap());
    });
    bench("dispatch_rest_request (5 req-listener plugins)", 2_000, || {
        black_box(runtime.dispatch_rest_request(black_box(&rest_req)).unwrap());
    });
    bench("dispatch_rest_response (5 plugins, no resp hook)", 2_000, || {
        black_box(
            runtime
                .dispatch_rest_response(black_box(&rest_req), black_box(&rest_resp))
                .unwrap(),
        );
    });

    // Empty-listener fast-path baseline (0 plugins)
    let (empty_rpc, _) = IpcRpcClient::mock();
    let empty_rt = SunriseRuntime::new(
        RuntimeConfig::default(),
        Arc::new(BenchBridge),
        Arc::new(empty_rpc),
        None,
    )
    .expect("empty runtime");
    bench("dispatch_rest_request (0 plugins, fast-path baseline)", 1_000, || {
        black_box(empty_rt.dispatch_rest_request(black_box(&rest_req)).unwrap());
    });

    // SilentTyping loaded (real plugins/dist/silent-typing.js bundle)
    let dist_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../plugins/dist/silent-typing.js");
    if let Ok(st_src) = std::fs::read_to_string(&dist_path) {
        let (st_rpc, _) = IpcRpcClient::mock();
        let st_rt = SunriseRuntime::new(
            RuntimeConfig::default(),
            Arc::new(BenchBridge),
            Arc::new(st_rpc),
            None,
        )
        .expect("silent-typing runtime");
        let st_perms = PluginPermission::REST_INTERCEPT
            | PluginPermission::UI_SLOTS
            | PluginPermission::STORAGE_KV
            | PluginPermission::COMMANDS;
        st_rt
            .load_js_plugin(
                manifest("silent-typing", st_perms, vec![]),
                &st_src,
                "silent-typing.js",
            )
            .expect("load silent-typing");
        bench("dispatch_rest_request (SilentTyping loaded, 1000 non-typing)", 1_000, || {
            black_box(st_rt.dispatch_rest_request(black_box(&rest_req)).unwrap());
        });
    }

    // Plugin that registers and immediately disposes an SDK rest.onRequest listener
    let (disposed_rpc, _) = IpcRpcClient::mock();
    let disposed_rt = SunriseRuntime::new(
        RuntimeConfig::default(),
        Arc::new(BenchBridge),
        Arc::new(disposed_rpc),
        None,
    )
    .expect("disposed runtime");
    let disposed_src = r#"
        import { definePlugin } from "@sunrise/sdk";
        export default definePlugin({
            id: "disposed-rest",
            name: "DisposedRest",
            version: "1.0.0",
            description: "Registers and disposes rest.onRequest",
            authors: ["Bench"],
            permissions: ["REST_INTERCEPT"],
            start(ctx) {
                const off = ctx.rest.onRequest(() => null);
                off();
            },
        });
    "#;
    disposed_rt
        .load_js_plugin(
            manifest("disposed-rest", PluginPermission::REST_INTERCEPT, vec![]),
            disposed_src,
            "disposed-rest.js",
        )
        .expect("load disposed-rest");
    bench("dispatch_rest_request (disposed SDK rest.onRequest, 1000 reqs)", 1_000, || {
        black_box(disposed_rt.dispatch_rest_request(black_box(&rest_req)).unwrap());
    });
}
