use parking_lot::Mutex;
use rustc_hash::FxHashMap;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread::JoinHandle;
use std::time::Duration;
use sunrise_abi::{
    ColorValue, Edges, FlexDir, HostBridge, HttpMethod, IntrinsicSize, LayerOrder,
    PluginPermission, RestRequest, ScrollPolicy, SlotCommitBatch, StyleProps, TemplateDef,
    UiEvent, UiNode, UiOp, WidgetType,
};
use wasmtime::component::{Component, Linker};
use wasmtime::{Config, Engine, Store, StoreLimits, StoreLimitsBuilder};

use crate::commands::CommandRegistry;
use crate::error::RuntimeError;
use crate::permissions::PermissionBroker;
use crate::slot_evaluator::SlotEvaluator;
use crate::template_eval::parse_expr_value_json;

wasmtime::component::bindgen!({
    path: "../../wit/sunrise-plugin.wit",
    world: "sunrise-plugin",
});

pub const DEFAULT_WASM_MEMORY_RESERVATION: u64 = 64 * 1024 * 1024;
pub const DEFAULT_WASM_MEMORY_GUARD_SIZE: u64 = 64 * 1024;
pub const DEFAULT_WASM_STORE_MEMORY_LIMIT: usize = 32 * 1024 * 1024;
pub const DEFAULT_WASM_TABLE_ELEMENT_LIMIT: usize = 10_000;
pub const DEFAULT_EPOCH_TICK_MS: u64 = 10;
pub const DEFAULT_EPOCH_DEADLINE_TICKS: u64 = 5;

#[derive(Debug, Clone)]
pub struct WasmHostConfig {
    pub cache_dir: Option<PathBuf>,
    pub memory_reservation_bytes: u64,
    pub memory_guard_bytes: u64,
    pub store_memory_limit_bytes: usize,
    pub table_elements_limit: usize,
    pub epoch_tick_ms: u64,
    pub epoch_deadline_ticks: u64,
}

impl Default for WasmHostConfig {
    fn default() -> Self {
        Self {
            cache_dir: None,
            memory_reservation_bytes: DEFAULT_WASM_MEMORY_RESERVATION,
            memory_guard_bytes: DEFAULT_WASM_MEMORY_GUARD_SIZE,
            store_memory_limit_bytes: DEFAULT_WASM_STORE_MEMORY_LIMIT,
            table_elements_limit: DEFAULT_WASM_TABLE_ELEMENT_LIMIT,
            epoch_tick_ms: DEFAULT_EPOCH_TICK_MS,
            epoch_deadline_ticks: DEFAULT_EPOCH_DEADLINE_TICKS,
        }
    }
}

pub struct WasmPluginState {
    pub plugin_id: String,
    pub broker: PermissionBroker,
    pub bridge: Arc<dyn HostBridge>,
    pub slots: Arc<SlotEvaluator>,
    pub commands: Arc<CommandRegistry>,
    pub limits: StoreLimits,
}

impl sunrise::plugin::types::Host for WasmPluginState {}

impl sunrise::plugin::host::Host for WasmPluginState {
    fn log(&mut self, level: sunrise::plugin::types::LogLevel, message: String) {
        let lvl = match level {
            sunrise::plugin::types::LogLevel::Trace => "trace",
            sunrise::plugin::types::LogLevel::Debug => "debug",
            sunrise::plugin::types::LogLevel::Info => "info",
            sunrise::plugin::types::LogLevel::Warn => "warn",
            sunrise::plugin::types::LogLevel::Error => "error",
        };
        self.bridge.log_plugin(&self.plugin_id, lvl, &message);
    }

    fn current_user_id(&mut self) -> Option<u64> {
        if !self.broker.has(PluginPermission::STORE_READ) {
            return None;
        }
        self.bridge.current_user_id()
    }

    fn get_user(&mut self, id: u64) -> Option<sunrise::plugin::types::UserSnapshot> {
        if !self.broker.has(PluginPermission::STORE_READ) {
            return None;
        }
        self.bridge.get_user(id).map(|u| sunrise::plugin::types::UserSnapshot {
            id: u.id,
            username: u.username,
            global_name: u.global_name,
            avatar: u.avatar,
            bot: u.bot,
        })
    }

    fn get_guild(&mut self, id: u64) -> Option<sunrise::plugin::types::GuildSnapshot> {
        if !self.broker.has(PluginPermission::STORE_READ) {
            return None;
        }
        self.bridge.get_guild(id).map(|g| sunrise::plugin::types::GuildSnapshot {
            id: g.id,
            name: g.name,
            owner_id: g.owner_id,
            member_count: g.member_count,
            hydration: match g.hydration {
                sunrise_abi::HydrationLevel::Full => "full".to_owned(),
                sunrise_abi::HydrationLevel::Partial => "partial".to_owned(),
            },
        })
    }

    fn get_channel(&mut self, id: u64) -> Option<sunrise::plugin::types::ChannelSnapshot> {
        if !self.broker.has(PluginPermission::STORE_READ) {
            return None;
        }
        self.bridge.get_channel(id).map(|c| sunrise::plugin::types::ChannelSnapshot {
            id: c.id,
            guild_id: c.guild_id,
            channel_type: c.channel_type,
            name: c.name,
        })
    }

    fn get_message(&mut self, id: u64) -> Option<sunrise::plugin::types::MessageSnapshot> {
        if !self.broker.has(PluginPermission::STORE_READ) {
            return None;
        }
        self.bridge.get_message(id).map(|m| sunrise::plugin::types::MessageSnapshot {
            id: m.id,
            channel_id: m.channel_id,
            guild_id: m.guild_id,
            author_id: m.author_id,
            content: m.content,
            timestamp: m.timestamp,
            edited_timestamp: m.edited_timestamp,
            deleted: m.deleted,
        })
    }

    fn get_member_json(&mut self, guild_id: u64, user_id: u64) -> Option<String> {
        if !self.broker.has(PluginPermission::STORE_READ) {
            return None;
        }
        self.bridge
            .get_member(guild_id, user_id)
            .and_then(|m| serde_json::to_string(&m).ok())
    }

    fn get_voice_state_json(&mut self, user_id: u64) -> Option<String> {
        if !self.broker.has(PluginPermission::STORE_READ) {
            return None;
        }
        self.bridge
            .get_voice_state(user_id)
            .and_then(|v| serde_json::to_string(&v).ok())
    }

    fn get_presence_json(&mut self, user_id: u64) -> Option<String> {
        if !self.broker.has(PluginPermission::STORE_READ) {
            return None;
        }
        self.bridge
            .get_presence(user_id)
            .and_then(|p| serde_json::to_string(&p).ok())
    }

    fn get_relationships_json(&mut self) -> String {
        if !self.broker.has(PluginPermission::STORE_READ) {
            return "[]".to_owned();
        }
        serde_json::to_string(&self.bridge.get_relationships()).unwrap_or_else(|_| "[]".to_owned())
    }

    fn is_message_deleted(&mut self, id: u64) -> bool {
        if !self.broker.has(PluginPermission::STORE_READ) {
            return false;
        }
        self.bridge.is_message_deleted(id)
    }

    fn get_message_edits_json(&mut self, id: u64) -> String {
        if !self.broker.has(PluginPermission::STORE_READ) {
            return "[]".to_owned();
        }
        serde_json::to_string(&self.bridge.get_message_edits(id)).unwrap_or_else(|_| "[]".to_owned())
    }

    fn set_meta(&mut self, scope: String, key: String, value_json: String) -> Result<(), String> {
        let eff_scope = if scope.is_empty() { &self.plugin_id } else { &scope };
        self.bridge
            .set_meta(eff_scope, 0, &key, &value_json)
            .map_err(|e| e.to_string())?;
        self.slots
            .meta_store()
            .set_meta_value(eff_scope, 0, &key, parse_expr_value_json(&value_json));
        Ok(())
    }

    fn get_meta(&mut self, scope: String, key: String) -> Option<String> {
        let eff_scope = if scope.is_empty() { &self.plugin_id } else { &scope };
        self.bridge.get_meta(eff_scope, 0, &key)
    }

    fn commit_ui_ops(
        &mut self,
        slot_id: String,
        target_id: u64,
        ops: Vec<sunrise::plugin::types::UiOp>,
        size: sunrise::plugin::types::IntrinsicSize,
        policy: sunrise::plugin::types::ScrollPolicy,
    ) -> Result<(), String> {
        self.broker
            .require(PluginPermission::UI_SLOTS, "commit-ui-ops")
            .map_err(|e| e.to_string())?;
        let batch = SlotCommitBatch {
            plugin_id: self.plugin_id.clone(),
            slot_id,
            target_id,
            ops: ops.into_iter().map(convert_wit_ui_op).collect(),
            intrinsic_size: IntrinsicSize {
                width: size.width,
                height: size.height,
                min_height: size.min_height,
            },
            scroll_policy: match policy {
                sunrise::plugin::types::ScrollPolicy::Reserve => ScrollPolicy::Reserve,
                sunrise::plugin::types::ScrollPolicy::AnchorBelow => ScrollPolicy::AnchorBelow,
            },
        };
        self.slots
            .commit_ops(batch.clone())
            .map_err(|e| e.to_string())?;
        self.bridge
            .commit_slot_batch(batch)
            .map_err(|e| e.to_string())
    }

    fn mount_template(
        &mut self,
        template: sunrise::plugin::types::TemplateDef,
    ) -> Result<(), String> {
        self.broker
            .require(PluginPermission::UI_SLOTS, "mount-template")
            .map_err(|e| e.to_string())?;
        let when_expr = template
            .when_expr_json
            .as_deref()
            .map(serde_json::from_str)
            .transpose()
            .map_err(|e| e.to_string())?;
        let badge_text = template
            .badge_text_json
            .as_deref()
            .map(serde_json::from_str)
            .transpose()
            .map_err(|e| e.to_string())?;
        let fg_expr = template
            .fg_expr_json
            .as_deref()
            .map(serde_json::from_str)
            .transpose()
            .map_err(|e| e.to_string())?;
        let bg_expr = template
            .bg_expr_json
            .as_deref()
            .map(serde_json::from_str)
            .transpose()
            .map_err(|e| e.to_string())?;
        let def = TemplateDef {
            plugin_id: if template.plugin_id.is_empty() {
                self.plugin_id.clone()
            } else {
                template.plugin_id
            },
            slot_id: template.slot_id,
            when_expr,
            badge_text,
            fg_expr,
            bg_expr,
            classes: template.classes,
            style: convert_wit_style(template.style),
            on_click: template.on_click,
        };
        self.slots
            .mount_template(def.clone())
            .map_err(|e| e.to_string())?;
        self.bridge.mount_template(def).map_err(|e| e.to_string())
    }

    fn unmount_slot(&mut self, slot_id: String) -> Result<(), String> {
        self.broker
            .require(PluginPermission::UI_SLOTS, "unmount-slot")
            .map_err(|e| e.to_string())?;
        self.slots.unmount_plugin_slot(&self.plugin_id, &slot_id);
        Ok(())
    }

    fn upsert_stylesheet(
        &mut self,
        style_id: String,
        source: String,
        layer: u8,
    ) -> Result<(), String> {
        self.broker
            .require(PluginPermission::STYLESHEETS, "upsert-stylesheet")
            .map_err(|e| e.to_string())?;
        let layer_order = match layer {
            0 => LayerOrder::Theme,
            2 => LayerOrder::User,
            _ => LayerOrder::Plugin,
        };
        let sheet = sunrise_css::compile_stylesheet_with_options(
            &source,
            &sunrise_css::CompileOptions {
                id: &style_id,
                default_layer: layer_order,
                load_fonts: false,
                ..sunrise_css::CompileOptions::default()
            },
        );
        self.bridge
            .upsert_stylesheet(sheet)
            .map_err(|e| e.to_string())
    }

    fn remove_stylesheet(&mut self, style_id: String) -> Result<(), String> {
        self.broker
            .require(PluginPermission::STYLESHEETS, "remove-stylesheet")
            .map_err(|e| e.to_string())?;
        self.bridge
            .remove_stylesheet(&style_id)
            .map_err(|e| e.to_string())
    }

    fn kv_get(&mut self, key: String) -> Option<String> {
        if !self.broker.has(PluginPermission::STORAGE_KV) {
            return None;
        }
        self.bridge.kv_get(&self.plugin_id, &key).ok().flatten()
    }

    fn kv_set(&mut self, key: String, value_json: String) -> Result<(), String> {
        self.broker
            .require(PluginPermission::STORAGE_KV, "kv-set")
            .map_err(|e| e.to_string())?;
        self.bridge
            .kv_set(&self.plugin_id, &key, &value_json, None)
            .map_err(|e| e.to_string())
    }

    fn kv_delete(&mut self, key: String) -> Result<(), String> {
        self.broker
            .require(PluginPermission::STORAGE_KV, "kv-delete")
            .map_err(|e| e.to_string())?;
        self.bridge
            .kv_delete(&self.plugin_id, &key)
            .map_err(|e| e.to_string())
    }

    fn send_rest(
        &mut self,
        req: sunrise::plugin::types::RestRequest,
    ) -> Result<sunrise::plugin::types::RestResponse, String> {
        let method = HttpMethod::parse(&req.method).ok_or_else(|| format!("bad method {}", req.method))?;
        let mut headers = BTreeMap::new();
        for pair in req.headers {
            headers.insert(pair.name, pair.value);
        }
        let abi_req = RestRequest {
            method,
            path: req.path,
            headers,
            body: req.body,
        };
        let checked = self
            .broker
            .check_rest_request(&abi_req)
            .map_err(|e| e.to_string())?;
        let resp = self
            .bridge
            .dispatch_rest(&self.plugin_id, checked)
            .map_err(|e| e.to_string())?
            .scrubbed();
        Ok(sunrise::plugin::types::RestResponse {
            status: resp.status,
            headers: resp
                .headers
                .into_iter()
                .map(|(name, value)| sunrise::plugin::types::HeaderPair { name, value })
                .collect(),
            body: resp.body,
        })
    }

    fn enqueue_synthetic_gateway(
        &mut self,
        event_name: String,
        payload_json: String,
    ) -> Result<(), String> {
        self.broker
            .require(PluginPermission::GATEWAY_REPLAY, "enqueue-synthetic-gateway")
            .map_err(|e| e.to_string())?;
        self.bridge
            .enqueue_synthetic_dispatch(sunrise_abi::SyntheticReplayRequest {
                event_name,
                payload_json,
                source_plugin: self.plugin_id.clone(),
            })
            .map_err(|e| e.to_string())
    }

    fn register_command(
        &mut self,
        cmd: sunrise::plugin::types::CommandDef,
    ) -> Result<(), String> {
        self.broker
            .require(PluginPermission::COMMANDS, "register-command")
            .map_err(|e| e.to_string())?;
        let options = cmd
            .options
            .into_iter()
            .map(|o| sunrise_abi::CommandOption {
                name: o.name,
                description: o.description,
                option_type: match o.option_type.to_ascii_lowercase().as_str() {
                    "integer" => sunrise_abi::CommandOptionType::Integer,
                    "boolean" => sunrise_abi::CommandOptionType::Boolean,
                    "user" => sunrise_abi::CommandOptionType::User,
                    "channel" => sunrise_abi::CommandOptionType::Channel,
                    "role" => sunrise_abi::CommandOptionType::Role,
                    "number" => sunrise_abi::CommandOptionType::Number,
                    _ => sunrise_abi::CommandOptionType::String,
                },
                required: o.required,
            })
            .collect();
        let abi_cmd = sunrise_abi::CommandDef {
            plugin_id: self.plugin_id.clone(),
            name: cmd.name,
            description: cmd.description,
            options,
        };
        self.bridge
            .register_command(abi_cmd)
            .map_err(|e| e.to_string())
    }
}

enum LoadedWasmPlugin {
    Component {
        store: Store<WasmPluginState>,
        bindings: SunrisePlugin,
        epoch_deadline_ticks: u64,
    },
    Core {
        store: Store<StoreLimits>,
        instance: wasmtime::Instance,
        epoch_deadline_ticks: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WasmArtifactFormat {
    Component,
    Core,
}

pub fn detect_wasm_format(wasm_bytes: &[u8]) -> Result<WasmArtifactFormat, RuntimeError> {
    if wasm_bytes.len() < 8 || &wasm_bytes[0..4] != b"\0asm" {
        return Err(RuntimeError::Wasm("invalid wasm magic header".to_owned()));
    }
    match &wasm_bytes[4..8] {
        [0x0d, 0x00, 0x01, 0x00] => Ok(WasmArtifactFormat::Component),
        [0x01, 0x00, 0x00, 0x00] => Ok(WasmArtifactFormat::Core),
        ver => Err(RuntimeError::Wasm(format!(
            "unsupported wasm binary version: {ver:02x?}"
        ))),
    }
}

#[derive(Debug, Clone, serde::Deserialize)]
struct CorePluginInfoJson {
    id: String,
    name: String,
    version: String,
    description: String,
}

struct EngineBundle {
    engine: Engine,
    linker: Linker<WasmPluginState>,
    stop_ticker: Arc<AtomicBool>,
    ticker_handle: Option<JoinHandle<()>>,
}

impl Drop for EngineBundle {
    fn drop(&mut self) {
        self.stop_ticker.store(true, Ordering::Release);
        if let Some(handle) = self.ticker_handle.take() {
            let _ = handle.join();
        }
    }
}

pub struct WasmHost {
    config: WasmHostConfig,
    bridge: Arc<dyn HostBridge>,
    slots: Arc<SlotEvaluator>,
    commands: Arc<CommandRegistry>,
    engine: OnceLock<EngineBundle>,
    init_lock: Mutex<()>,
    plugins: Mutex<FxHashMap<String, LoadedWasmPlugin>>,
    cache_hits: std::sync::atomic::AtomicU64,
    cache_misses: std::sync::atomic::AtomicU64,
}

impl WasmHost {
    pub fn new(
        config: WasmHostConfig,
        bridge: Arc<dyn HostBridge>,
        slots: Arc<SlotEvaluator>,
        commands: Arc<CommandRegistry>,
    ) -> Self {
        Self {
            config,
            bridge,
            slots,
            commands,
            engine: OnceLock::new(),
            init_lock: Mutex::new(()),
            plugins: Mutex::new(FxHashMap::default()),
            cache_hits: std::sync::atomic::AtomicU64::new(0),
            cache_misses: std::sync::atomic::AtomicU64::new(0),
        }
    }

    pub fn is_initialized(&self) -> bool {
        self.engine.get().is_some()
    }

    pub fn cache_hits(&self) -> u64 {
        self.cache_hits.load(Ordering::Relaxed)
    }

    pub fn cache_misses(&self) -> u64 {
        self.cache_misses.load(Ordering::Relaxed)
    }

    pub fn loaded_plugin_ids(&self) -> Vec<String> {
        self.plugins.lock().keys().cloned().collect()
    }

    fn ensure_engine(&self) -> Result<&EngineBundle, RuntimeError> {
        if let Some(bundle) = self.engine.get() {
            return Ok(bundle);
        }
        let _guard = self.init_lock.lock();
        if let Some(bundle) = self.engine.get() {
            return Ok(bundle);
        }
        let mut cfg = Config::new();
        cfg.wasm_component_model(true);
        cfg.epoch_interruption(true);
        cfg.memory_reservation(self.config.memory_reservation_bytes);
        cfg.memory_guard_size(self.config.memory_guard_bytes);
        let engine = Engine::new(&cfg).map_err(|e| RuntimeError::Wasm(e.to_string()))?;
        let mut linker = Linker::new(&engine);
        SunrisePlugin::add_to_linker::<WasmPluginState, wasmtime::component::HasSelf<WasmPluginState>>(
            &mut linker,
            |state| state,
        )
        .map_err(|e| RuntimeError::Wasm(e.to_string()))?;

        let stop_ticker = Arc::new(AtomicBool::new(false));
        let stop_clone = stop_ticker.clone();
        let engine_clone = engine.clone();
        let tick_ms = self.config.epoch_tick_ms.max(1);
        let ticker_handle = std::thread::Builder::new()
            .name("sunrise-wasm-epoch".to_owned())
            .spawn(move || {
                while !stop_clone.load(Ordering::Acquire) {
                    std::thread::sleep(Duration::from_millis(tick_ms));
                    engine_clone.increment_epoch();
                }
            })
            .map_err(|e| RuntimeError::Wasm(e.to_string()))?;

        let _ = self.engine.set(EngineBundle {
            engine,
            linker,
            stop_ticker,
            ticker_handle: Some(ticker_handle),
        });
        self.engine
            .get()
            .ok_or_else(|| RuntimeError::Wasm("failed to initialize wasm engine".to_owned()))
    }

    pub fn aot_cache_path(&self, wasm_bytes: &[u8]) -> Option<PathBuf> {
        let dir = self.config.cache_dir.as_ref()?;
        let key = compute_aot_cache_key(wasm_bytes);
        Some(dir.join(format!("{key}.cwasm")))
    }

    fn load_or_compile_component(
        &self,
        engine: &Engine,
        wasm_bytes: &[u8],
    ) -> Result<Component, RuntimeError> {
        if let Some(cache_path) = self.aot_cache_path(wasm_bytes) {
            if cache_path.is_file() {
                if let Ok(component) = unsafe { Component::deserialize_file(engine, &cache_path) } {
                    self.cache_hits.fetch_add(1, Ordering::Relaxed);
                    return Ok(component);
                }
            }
            self.cache_misses.fetch_add(1, Ordering::Relaxed);
            let component = Component::from_binary(engine, wasm_bytes)
                .map_err(|e| RuntimeError::Wasm(e.to_string()))?;
            if let Ok(serialized) = component.serialize() {
                let _ = write_atomic(&cache_path, &serialized);
            }
            return Ok(component);
        }
        self.cache_misses.fetch_add(1, Ordering::Relaxed);
        Component::from_binary(engine, wasm_bytes).map_err(|e| RuntimeError::Wasm(e.to_string()))
    }

    fn make_limits(&self) -> StoreLimits {
        StoreLimitsBuilder::new()
            .memory_size(self.config.store_memory_limit_bytes)
            .table_elements(self.config.table_elements_limit)
            .instances(16)
            .memories(4)
            .tables(8)
            .trap_on_grow_failure(true)
            .build()
    }

    fn load_or_compile_core_module(
        &self,
        engine: &Engine,
        wasm_bytes: &[u8],
    ) -> Result<wasmtime::Module, RuntimeError> {
        if let Some(cache_path) = self.aot_cache_path(wasm_bytes) {
            let core_path = cache_path.with_extension("core.cwasm");
            if core_path.is_file() {
                if let Ok(module) = unsafe { wasmtime::Module::deserialize_file(engine, &core_path) } {
                    self.cache_hits.fetch_add(1, Ordering::Relaxed);
                    return Ok(module);
                }
            }
            self.cache_misses.fetch_add(1, Ordering::Relaxed);
            let module = wasmtime::Module::new(engine, wasm_bytes)
                .map_err(|e| RuntimeError::Wasm(e.to_string()))?;
            if let Ok(serialized) = module.serialize() {
                let _ = write_atomic(&core_path, &serialized);
            }
            return Ok(module);
        }
        self.cache_misses.fetch_add(1, Ordering::Relaxed);
        wasmtime::Module::new(engine, wasm_bytes).map_err(|e| RuntimeError::Wasm(e.to_string()))
    }

    pub fn load_wasm_plugin_bytes(
        &self,
        plugin_id: impl Into<String>,
        broker: PermissionBroker,
        wasm_bytes: &[u8],
    ) -> Result<sunrise::plugin::types::PluginInfo, RuntimeError> {
        match detect_wasm_format(wasm_bytes)? {
            WasmArtifactFormat::Component => self.load_component_bytes(plugin_id, broker, wasm_bytes),
            WasmArtifactFormat::Core => self.load_core_plugin_bytes(plugin_id, wasm_bytes),
        }
    }

    pub fn load_core_plugin_bytes(
        &self,
        plugin_id: impl Into<String>,
        wasm_bytes: &[u8],
    ) -> Result<sunrise::plugin::types::PluginInfo, RuntimeError> {
        let plugin_id = plugin_id.into();
        let bundle = self.ensure_engine()?;
        let module = self.load_or_compile_core_module(&bundle.engine, wasm_bytes)?;
        let limits = self.make_limits();
        let mut store = Store::new(&bundle.engine, limits);
        store.limiter(|lim| lim);
        store.set_epoch_deadline(self.config.epoch_deadline_ticks);
        let instance = wasmtime::Instance::new(&mut store, &module, &[])
            .map_err(|e| RuntimeError::Wasm(e.to_string()))?;
        let describe_fn = instance
            .get_typed_func::<(), i64>(&mut store, "sunrise_describe")
            .map_err(|e| RuntimeError::Wasm(e.to_string()))?;
        let packed = describe_fn
            .call(&mut store, ())
            .map_err(|e| RuntimeError::Wasm(e.to_string()))?;
        let desc_json = read_and_free_packed_string(&mut store, &instance, packed as u64)?
            .ok_or_else(|| RuntimeError::Wasm("sunrise_describe returned null".to_owned()))?;
        let parsed: CorePluginInfoJson = serde_json::from_str(&desc_json)?;
        let info = sunrise::plugin::types::PluginInfo {
            id: parsed.id,
            name: parsed.name,
            version: parsed.version,
            description: parsed.description,
        };
        let on_start = instance
            .get_typed_func::<(), i32>(&mut store, "sunrise_on_start")
            .map_err(|e| RuntimeError::Wasm(e.to_string()))?;
        let rc = on_start
            .call(&mut store, ())
            .map_err(|e| RuntimeError::Wasm(e.to_string()))?;
        if rc != 0 {
            return Err(RuntimeError::Plugin {
                plugin_id,
                message: format!("sunrise_on_start failed with code {rc}"),
            });
        }
        self.plugins.lock().insert(
            plugin_id,
            LoadedWasmPlugin::Core {
                store,
                instance,
                epoch_deadline_ticks: self.config.epoch_deadline_ticks,
            },
        );
        Ok(info)
    }

    pub fn load_component_bytes(
        &self,
        plugin_id: impl Into<String>,
        broker: PermissionBroker,
        wasm_bytes: &[u8],
    ) -> Result<sunrise::plugin::types::PluginInfo, RuntimeError> {
        let plugin_id = plugin_id.into();
        let bundle = self.ensure_engine()?;
        let component = self.load_or_compile_component(&bundle.engine, wasm_bytes)?;
        let limits = self.make_limits();
        let state = WasmPluginState {
            plugin_id: plugin_id.clone(),
            broker,
            bridge: self.bridge.clone(),
            slots: self.slots.clone(),
            commands: self.commands.clone(),
            limits,
        };
        let mut store = Store::new(&bundle.engine, state);
        store.limiter(|s| &mut s.limits);
        store.set_epoch_deadline(self.config.epoch_deadline_ticks);
        let bindings = SunrisePlugin::instantiate(&mut store, &component, &bundle.linker)
            .map_err(|e| RuntimeError::Wasm(e.to_string()))?;
        let info = bindings
            .sunrise_plugin_lifecycle()
            .call_describe(&mut store)
            .map_err(|e| RuntimeError::Wasm(e.to_string()))?;
        bindings
            .sunrise_plugin_lifecycle()
            .call_on_start(&mut store)
            .map_err(|e| RuntimeError::Wasm(e.to_string()))?
            .map_err(|msg| RuntimeError::Plugin {
                plugin_id: plugin_id.clone(),
                message: msg,
            })?;
        self.plugins.lock().insert(
            plugin_id,
            LoadedWasmPlugin::Component {
                store,
                bindings,
                epoch_deadline_ticks: self.config.epoch_deadline_ticks,
            },
        );
        Ok(info)
    }

    pub fn unload_plugin(&self, plugin_id: &str) -> Result<(), RuntimeError> {
        let plugin = self
            .plugins
            .lock()
            .remove(plugin_id)
            .ok_or_else(|| RuntimeError::PluginNotFound(plugin_id.to_owned()))?;
        match plugin {
            LoadedWasmPlugin::Component {
                mut store,
                bindings,
                epoch_deadline_ticks,
            } => {
                store.set_epoch_deadline(epoch_deadline_ticks);
                let _ = bindings.sunrise_plugin_lifecycle().call_on_stop(&mut store);
            }
            LoadedWasmPlugin::Core {
                mut store,
                instance,
                epoch_deadline_ticks,
            } => {
                store.set_epoch_deadline(epoch_deadline_ticks);
                if let Ok(stop_fn) = instance.get_typed_func::<(), ()>(&mut store, "sunrise_on_stop") {
                    let _ = stop_fn.call(&mut store, ());
                }
            }
        }
        self.slots.unmount_plugin(plugin_id);
        let _ = self.bridge.unmount_plugin_slots(plugin_id);
        Ok(())
    }

    pub fn on_setting_change(
        &self,
        plugin_id: &str,
        key: &str,
        value_json: &str,
    ) -> Result<(), RuntimeError> {
        let mut plugins = self.plugins.lock();
        let plugin = plugins
            .get_mut(plugin_id)
            .ok_or_else(|| RuntimeError::PluginNotFound(plugin_id.to_owned()))?;
        match plugin {
            LoadedWasmPlugin::Component {
                store,
                bindings,
                epoch_deadline_ticks,
            } => {
                store.set_epoch_deadline(*epoch_deadline_ticks);
                bindings
                    .sunrise_plugin_lifecycle()
                    .call_on_setting_change(store, key, value_json)
                    .map_err(|e| RuntimeError::Wasm(e.to_string()))?
                    .map_err(|msg| RuntimeError::Plugin {
                        plugin_id: plugin_id.to_owned(),
                        message: msg,
                    })
            }
            LoadedWasmPlugin::Core {
                store,
                instance,
                epoch_deadline_ticks,
            } => {
                store.set_epoch_deadline(*epoch_deadline_ticks);
                let (k_ptr, k_len) = write_guest_bytes(store, instance, key.as_bytes())?;
                let (v_ptr, v_len) = write_guest_bytes(store, instance, value_json.as_bytes())?;
                let func = instance
                    .get_typed_func::<(i32, i32, i32, i32), i32>(
                        &mut *store,
                        "sunrise_on_setting_change",
                    )
                    .map_err(|e| RuntimeError::Wasm(e.to_string()))?;
                let rc = func
                    .call(&mut *store, (k_ptr, k_len, v_ptr, v_len))
                    .map_err(|e| RuntimeError::Wasm(e.to_string()))?;
                free_guest_bytes(store, instance, k_ptr, k_len);
                free_guest_bytes(store, instance, v_ptr, v_len);
                if rc == 0 {
                    Ok(())
                } else {
                    Err(RuntimeError::Plugin {
                        plugin_id: plugin_id.to_owned(),
                        message: format!("sunrise_on_setting_change failed with code {rc}"),
                    })
                }
            }
        }
    }

    pub fn transform_code_block(
        &self,
        plugin_id: &str,
        language: &str,
        code: &str,
    ) -> Result<Option<String>, RuntimeError> {
        let mut plugins = self.plugins.lock();
        let plugin = plugins
            .get_mut(plugin_id)
            .ok_or_else(|| RuntimeError::PluginNotFound(plugin_id.to_owned()))?;
        match plugin {
            LoadedWasmPlugin::Component {
                store,
                bindings,
                epoch_deadline_ticks,
            } => {
                store.set_epoch_deadline(*epoch_deadline_ticks);
                bindings
                    .sunrise_plugin_events()
                    .call_transform_code_block(store, language, code)
                    .map_err(|e| RuntimeError::Wasm(e.to_string()))
            }
            LoadedWasmPlugin::Core {
                store,
                instance,
                epoch_deadline_ticks,
            } => {
                store.set_epoch_deadline(*epoch_deadline_ticks);
                let (l_ptr, l_len) = write_guest_bytes(store, instance, language.as_bytes())?;
                let (c_ptr, c_len) = write_guest_bytes(store, instance, code.as_bytes())?;
                let func = instance
                    .get_typed_func::<(i32, i32, i32, i32), i64>(
                        &mut *store,
                        "sunrise_transform_code_block",
                    )
                    .map_err(|e| RuntimeError::Wasm(e.to_string()))?;
                let packed = func
                    .call(&mut *store, (l_ptr, l_len, c_ptr, c_len))
                    .map_err(|e| RuntimeError::Wasm(e.to_string()))?;
                free_guest_bytes(store, instance, l_ptr, l_len);
                free_guest_bytes(store, instance, c_ptr, c_len);
                read_and_free_packed_string(store, instance, packed as u64)
            }
        }
    }

    pub fn dispatch_ui_event(
        &self,
        plugin_id: &str,
        handler_id: u32,
        event: &UiEvent,
    ) -> Result<(), RuntimeError> {
        let mut plugins = self.plugins.lock();
        let plugin = plugins
            .get_mut(plugin_id)
            .ok_or_else(|| RuntimeError::PluginNotFound(plugin_id.to_owned()))?;
        match plugin {
            LoadedWasmPlugin::Component {
                store,
                bindings,
                epoch_deadline_ticks,
            } => {
                store.set_epoch_deadline(*epoch_deadline_ticks);
                let wit_event = match event {
                    UiEvent::Click => sunrise::plugin::types::UiEvent::Click,
                    UiEvent::Toggle(b) => sunrise::plugin::types::UiEvent::Toggle(*b),
                    UiEvent::Input(s) => sunrise::plugin::types::UiEvent::Input(s.clone()),
                    UiEvent::Select(s) => sunrise::plugin::types::UiEvent::Select(s.clone()),
                    UiEvent::Slider(v) => sunrise::plugin::types::UiEvent::Slider(*v),
                };
                bindings
                    .sunrise_plugin_events()
                    .call_on_ui_event(store, handler_id, &wit_event)
                    .map_err(|e| RuntimeError::Wasm(e.to_string()))?
                    .map_err(|msg| RuntimeError::Plugin {
                        plugin_id: plugin_id.to_owned(),
                        message: msg,
                    })
            }
            LoadedWasmPlugin::Core { .. } => Err(RuntimeError::Wasm(
                "core c-abi module does not export on_ui_event".to_owned(),
            )),
        }
    }

    pub fn execute_core_wasm_sandbox_check(
        &self,
        core_wasm_bytes: &[u8],
        export_name: &str,
    ) -> Result<(), RuntimeError> {
        let bundle = self.ensure_engine()?;
        let module = wasmtime::Module::new(&bundle.engine, core_wasm_bytes)
            .map_err(|e| RuntimeError::Wasm(e.to_string()))?;
        let limits = self.make_limits();
        let mut store = Store::new(&bundle.engine, limits);
        store.limiter(|lim| lim);
        store.set_epoch_deadline(self.config.epoch_deadline_ticks);
        let instance = wasmtime::Instance::new(&mut store, &module, &[])
            .map_err(|e| RuntimeError::Wasm(e.to_string()))?;
        let func = instance
            .get_typed_func::<(), ()>(&mut store, export_name)
            .map_err(|e| RuntimeError::Wasm(e.to_string()))?;
        func.call(&mut store, ())
            .map_err(|e| RuntimeError::Wasm(e.to_string()))
    }

    pub fn execute_core_wasm_i32_check(
        &self,
        core_wasm_bytes: &[u8],
        export_name: &str,
        arg: i32,
    ) -> Result<i32, RuntimeError> {
        let bundle = self.ensure_engine()?;
        let module = wasmtime::Module::new(&bundle.engine, core_wasm_bytes)
            .map_err(|e| RuntimeError::Wasm(e.to_string()))?;
        let limits = self.make_limits();
        let mut store = Store::new(&bundle.engine, limits);
        store.limiter(|lim| lim);
        store.set_epoch_deadline(self.config.epoch_deadline_ticks);
        let instance = wasmtime::Instance::new(&mut store, &module, &[])
            .map_err(|e| RuntimeError::Wasm(e.to_string()))?;
        let func = instance
            .get_typed_func::<i32, i32>(&mut store, export_name)
            .map_err(|e| RuntimeError::Wasm(e.to_string()))?;
        func.call(&mut store, arg)
            .map_err(|e| RuntimeError::Wasm(e.to_string()))
    }
}

fn write_guest_bytes(
    store: &mut Store<StoreLimits>,
    instance: &wasmtime::Instance,
    bytes: &[u8],
) -> Result<(i32, i32), RuntimeError> {
    let alloc = instance
        .get_typed_func::<i32, i32>(&mut *store, "sunrise_alloc")
        .map_err(|e| RuntimeError::Wasm(e.to_string()))?;
    let len = bytes.len() as i32;
    let ptr = alloc
        .call(&mut *store, len)
        .map_err(|e| RuntimeError::Wasm(e.to_string()))?;
    let memory = instance
        .get_memory(&mut *store, "memory")
        .ok_or_else(|| RuntimeError::Wasm("core wasm missing memory export".to_owned()))?;
    memory
        .write(&mut *store, ptr as usize, bytes)
        .map_err(|e| RuntimeError::Wasm(e.to_string()))?;
    Ok((ptr, len))
}

fn free_guest_bytes(
    store: &mut Store<StoreLimits>,
    instance: &wasmtime::Instance,
    ptr: i32,
    len: i32,
) {
    if ptr == 0 {
        return;
    }
    if let Ok(dealloc) = instance.get_typed_func::<(i32, i32), ()>(&mut *store, "sunrise_dealloc") {
        let _ = dealloc.call(&mut *store, (ptr, len));
    }
}

fn read_and_free_packed_string(
    store: &mut Store<StoreLimits>,
    instance: &wasmtime::Instance,
    packed: u64,
) -> Result<Option<String>, RuntimeError> {
    if packed == 0 {
        return Ok(None);
    }
    let ptr = (packed >> 32) as usize;
    let len = (packed & 0xffff_ffff) as usize;
    let memory = instance
        .get_memory(&mut *store, "memory")
        .ok_or_else(|| RuntimeError::Wasm("core wasm missing memory export".to_owned()))?;
    let mut buf = vec![0u8; len];
    memory
        .read(&mut *store, ptr, &mut buf)
        .map_err(|e| RuntimeError::Wasm(e.to_string()))?;
    free_guest_bytes(store, instance, ptr as i32, len as i32);
    let text = String::from_utf8(buf).map_err(|e| RuntimeError::Wasm(e.to_string()))?;
    Ok(Some(text))
}

pub fn compute_aot_cache_key(wasm_bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(wasm_bytes);
    hasher.update(b"::wasmtime-42::");
    hex::encode(hasher.finalize())
}

fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("cwasm.tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

fn convert_wit_color(c: sunrise::plugin::types::ColorValue) -> ColorValue {
    match c {
        sunrise::plugin::types::ColorValue::Rgba((r, g, b, a)) => ColorValue::Rgba(r, g, b, a),
        sunrise::plugin::types::ColorValue::Token(t) => ColorValue::Token(t),
    }
}

fn convert_wit_style(s: sunrise::plugin::types::StyleProps) -> StyleProps {
    StyleProps {
        direction: s.direction.map(|d| match d {
            sunrise::plugin::types::FlexDir::Row => FlexDir::Row,
            sunrise::plugin::types::FlexDir::Column => FlexDir::Column,
        }),
        gap: s.gap,
        padding: s.padding.map(|e| Edges {
            top: e.top,
            right: e.right,
            bottom: e.bottom,
            left: e.left,
        }),
        margin: s.margin.map(|e| Edges {
            top: e.top,
            right: e.right,
            bottom: e.bottom,
            left: e.left,
        }),
        width: s.width,
        height: s.height,
        radius: s.radius,
        bg: s.bg.map(convert_wit_color),
        fg: s.fg.map(convert_wit_color),
        border_width: s.border_width,
        border_color: s.border_color.map(convert_wit_color),
        opacity: s.opacity,
        font_size: s.font_size,
        font_weight: s.font_weight,
        monospace: s.monospace,
    }
}

fn convert_wit_ui_node(n: sunrise::plugin::types::UiNode) -> UiNode {
    let widget_type = match n.widget {
        sunrise::plugin::types::WidgetType::Container => WidgetType::Box,
        sunrise::plugin::types::WidgetType::Row => WidgetType::Row,
        sunrise::plugin::types::WidgetType::Column => WidgetType::Column,
        sunrise::plugin::types::WidgetType::ScrollView => WidgetType::ScrollView,
        sunrise::plugin::types::WidgetType::Spacer => WidgetType::Spacer,
        sunrise::plugin::types::WidgetType::Divider => WidgetType::Divider,
        sunrise::plugin::types::WidgetType::Text(s) => WidgetType::Text(s),
        sunrise::plugin::types::WidgetType::Icon(s) => WidgetType::Icon(s),
        sunrise::plugin::types::WidgetType::Image(spec) => WidgetType::Image {
            url: spec.url,
            width: spec.width,
            height: spec.height,
        },
        sunrise::plugin::types::WidgetType::Button(spec) => WidgetType::Button {
            label: spec.label,
            variant: spec.style_variant,
            disabled: spec.disabled,
        },
        sunrise::plugin::types::WidgetType::Toggle(b) => WidgetType::Toggle(b),
        sunrise::plugin::types::WidgetType::Input(spec) => WidgetType::Input {
            value: spec.value,
            placeholder: spec.placeholder,
            password: spec.password,
        },
        sunrise::plugin::types::WidgetType::Select(spec) => WidgetType::Select {
            selected: spec.selected,
            options: spec.options.into_iter().map(|o| (o.value, o.label)).collect(),
        },
        sunrise::plugin::types::WidgetType::Slider(spec) => WidgetType::Slider {
            value: spec.value,
            min: spec.min,
            max: spec.max,
            step: spec.step,
        },
        sunrise::plugin::types::WidgetType::Badge(s) => WidgetType::Badge(s),
        sunrise::plugin::types::WidgetType::Tooltip(s) => WidgetType::Tooltip(s),
        sunrise::plugin::types::WidgetType::CodeBlock(spec) => WidgetType::CodeBlock {
            language: spec.language,
            code: spec.code,
        },
    };
    UiNode {
        id: n.id,
        widget_type,
        style: convert_wit_style(n.style),
        classes: n.classes,
        on_click: n.on_click,
        on_change: n.on_change,
        children: n.children,
    }
}

fn convert_wit_ui_op(op: sunrise::plugin::types::UiOp) -> UiOp {
    match op {
        sunrise::plugin::types::UiOp::ReplaceTree(r) => UiOp::ReplaceTree {
            root: r.root,
            nodes: r.nodes.into_iter().map(convert_wit_ui_node).collect(),
        },
        sunrise::plugin::types::UiOp::UpsertNode(n) => UiOp::UpsertNode(convert_wit_ui_node(n)),
        sunrise::plugin::types::UiOp::RemoveNode(id) => UiOp::RemoveNode(id),
        sunrise::plugin::types::UiOp::PatchStyle(p) => UiOp::PatchStyle {
            id: p.id,
            style: convert_wit_style(p.style),
        },
        sunrise::plugin::types::UiOp::SetChildren(c) => UiOp::SetChildren {
            id: c.id,
            children: c.children,
        },
    }
}
