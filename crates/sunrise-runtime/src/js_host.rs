mod account;
mod decorate;
mod exact_json;
mod fetch;
mod loaded;
mod media;
mod memory;
mod outgoing;
mod presences;
mod promises;
mod timers;
mod title_bar;
mod voice;
mod watchdog;

use parking_lot::{Mutex, RwLock};
use rquickjs::loader::{Loader, Resolver};
use rquickjs::module::{Declared, Module};
use rquickjs::{
    CaughtError, Context, Ctx, Error as QjsError, Exception, Function, Object, Runtime, Value,
};
use rustc_hash::FxHashMap;
use smallvec::SmallVec;
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::{Arc, Weak};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};
use sunrise_abi::ui::{
    ChatbarButtonSpec, ContextMenuItemSpec, GuiMutationAction, GuiMutationRule, GuiSelector,
    ModalSpec, PluginSettingsSectionSpec,
};
use sunrise_abi::{
    CommandDef, CommandInvocation, CommandResult, EndpointRuleSpec, GatewayEvent, GatewayEventRef,
    GatewayInterceptOutcome, HostBridge, HttpMethod, IntrinsicSize, KeybindDef, LayerOrder,
    NoticeLevel, NoticeRequest, PluginManifest, PluginPermission, PluginSettingDef,
    PluginSvgQuotaTracker, ReplyMove, RestRequest, RestResponse, ScrollPolicy, SlotCommitBatch,
    Snowflake, StyleProps, TemplateDef, UiEvent, UiNode, UiOp,
    normalize_and_validate_plugin_svg_path, validate_plugin_svg_bytes,
};

use crate::commands::CommandRegistry;
use crate::error::RuntimeError;
use crate::ipc_rpc::{ActivityPayload, IpcRpcClient};
use crate::permissions::{
    PermissionBroker, enforce_caller_scope, sanitize_ui_nodes, sanitize_ui_ops,
};
use crate::slot_evaluator::SlotEvaluator;
use crate::ts_strip::{is_typescript_filename, strip_typescript};
use exact_json::to_exact_json;
use memory::PluginMemory;
use watchdog::{Deadline, WatchdogState};

pub const DEFAULT_THIRD_PARTY_MEMORY_LIMIT: usize = 16 * 1024 * 1024;
pub const DEFAULT_WATCHDOG_TIMEOUT_MS: u64 = 50;
pub const DEFAULT_LOAD_TIMEOUT_MS: u64 = 2000;
pub const DEFAULT_MAX_STACK_SIZE: usize = 1024 * 1024;

pub use fetch::{ExternalFetchHandler, FetchDone};
pub use outgoing::{MessageVerdict, OnVerdict};

#[derive(Debug, Clone)]
pub struct JsHostConfig {
    pub third_party_memory_limit_bytes: usize,
    pub watchdog_timeout_ms: u64,
    pub load_timeout_ms: u64,
    pub max_stack_size_bytes: usize,
}

impl Default for JsHostConfig {
    fn default() -> Self {
        Self {
            third_party_memory_limit_bytes: DEFAULT_THIRD_PARTY_MEMORY_LIMIT,
            watchdog_timeout_ms: DEFAULT_WATCHDOG_TIMEOUT_MS,
            load_timeout_ms: DEFAULT_LOAD_TIMEOUT_MS,
            max_stack_size_bytes: DEFAULT_MAX_STACK_SIZE,
        }
    }
}

#[derive(Clone)]
enum VirtualModule {
    Source(String),
    Bytecode(&'static [u8]),
}

#[derive(Clone)]
struct VirtualModuleStore {
    modules: Arc<RwLock<FxHashMap<String, VirtualModule>>>,
}

impl Default for VirtualModuleStore {
    fn default() -> Self {
        Self {
            modules: Arc::new(RwLock::new(FxHashMap::default())),
        }
    }
}

impl Resolver for VirtualModuleStore {
    fn resolve<'js>(&mut self, _ctx: &Ctx<'js>, base: &str, name: &str) -> rquickjs::Result<String> {
        if self.modules.read().contains_key(name) {
            return Ok(name.to_owned());
        }
        if let Some(stripped) = name.strip_prefix("./") {
            if let Some((dir, _)) = base.rsplit_once('/') {
                let candidate = format!("{dir}/{stripped}");
                if self.modules.read().contains_key(&candidate) {
                    return Ok(candidate);
                }
            }
        }
        Ok(name.to_owned())
    }
}

impl Loader for VirtualModuleStore {
    fn load<'js>(&mut self, ctx: &Ctx<'js>, name: &str) -> rquickjs::Result<Module<'js, Declared>> {
        let entry = self
            .modules
            .read()
            .get(name)
            .cloned()
            .ok_or_else(|| Exception::throw_message(ctx, &format!("module not found: {name}")))?;
        match entry {
            VirtualModule::Source(source) => Module::declare(ctx.clone(), name, source),
            // SAFETY: Bytecode was produced in-process by `Module::write(false)` from the
            // compile-time embedded module source and lives in a `'static` `OnceLock` buffer,
            // satisfying QuickJS's `JS_READ_OBJ_ROM_DATA` lifetime requirement.
            VirtualModule::Bytecode(bytes) => unsafe { Module::load(ctx.clone(), bytes) },
        }
    }
}

struct PendingHostMutations {
    slot_batches: Vec<SlotCommitBatch>,
    templates: Vec<TemplateDef>,
    unmounted_slots: Vec<(String, Option<Snowflake>)>,
    stylesheets: Vec<(String, String, LayerOrder)>,
    removed_stylesheets: Vec<String>,
    toggled_stylesheets: Vec<(String, bool)>,
    commands: Vec<CommandDef>,
    keybinds: Vec<KeybindDef>,
    clear_commands: bool,
    clear_keybinds: bool,
    gui_rules: Vec<GuiMutationRule>,
    removed_gui_rules: Vec<String>,
    decorators: decorate::Pending,
    presence_handlers: Vec<sunrise_abi::HandlerId>,
    svg_assets: Vec<(String, Vec<u8>)>,
    chatbar_buttons: Vec<ChatbarButtonSpec>,
    removed_chatbar_buttons: Vec<String>,
    title_bar_changes: Vec<title_bar::TitleBarChange>,
    context_menu_items: Vec<ContextMenuItemSpec>,
    settings_sections: Vec<PluginSettingsSectionSpec>,
    settings_schemas: Option<Vec<PluginSettingDef>>,
    opened_modals: Vec<ModalSpec>,
    closed_modals: Vec<Option<String>>,
    endpoint_rules: Vec<EndpointRuleSpec>,
    removed_endpoint_rules: Vec<String>,
    clear_endpoint_rules: bool,
    clear_gui: bool,
}

impl Default for PendingHostMutations {
    fn default() -> Self {
        Self {
            slot_batches: Vec::new(),
            templates: Vec::new(),
            unmounted_slots: Vec::new(),
            stylesheets: Vec::new(),
            removed_stylesheets: Vec::new(),
            toggled_stylesheets: Vec::new(),
            commands: Vec::new(),
            keybinds: Vec::new(),
            clear_commands: false,
            clear_keybinds: false,
            gui_rules: Vec::new(),
            removed_gui_rules: Vec::new(),
            decorators: decorate::Pending::default(),
            presence_handlers: Vec::new(),
            svg_assets: Vec::new(),
            chatbar_buttons: Vec::new(),
            removed_chatbar_buttons: Vec::new(),
            title_bar_changes: Vec::new(),
            context_menu_items: Vec::new(),
            settings_sections: Vec::new(),
            settings_schemas: None,
            opened_modals: Vec::new(),
            closed_modals: Vec::new(),
            endpoint_rules: Vec::new(),
            removed_endpoint_rules: Vec::new(),
            clear_endpoint_rules: false,
            clear_gui: false,
        }
    }
}

struct PluginHostState {
    plugin_id: String,
    broker: PermissionBroker,
    bridge: Arc<dyn HostBridge>,
    slots: Arc<SlotEvaluator>,
    commands: Arc<CommandRegistry>,
    rpc: Arc<IpcRpcClient>,
    external_fetch: Option<Arc<dyn ExternalFetchHandler>>,
    staging: AtomicBool,
    pending: Mutex<PendingHostMutations>,
    gateway_listeners: Mutex<Vec<(u32, String)>>,
    rest_req_listeners: Mutex<Vec<u32>>,
    rest_resp_listeners: Mutex<Vec<u32>>,
    registered_styles: Mutex<Vec<String>>,
    next_listener_id: AtomicU32,
    timers: timers::PluginTimers,
    promises: Arc<promises::PluginPromises>,
    outgoing: outgoing::MessageListeners,
    plugin_ref_slot: Weak<Mutex<Option<JsPluginRef>>>,
    svg_quotas: Arc<Mutex<PluginSvgQuotaTracker>>,
    gateway_index: Arc<RwLock<GatewaySubscriptionIndex>>,
}

impl PluginHostState {
    fn new(
        plugin_id: String,
        broker: PermissionBroker,
        bridge: Arc<dyn HostBridge>,
        slots: Arc<SlotEvaluator>,
        commands: Arc<CommandRegistry>,
        rpc: Arc<IpcRpcClient>,
        external_fetch: Option<Arc<dyn ExternalFetchHandler>>,
        staging: bool,
        timers: timers::PluginTimers,
        promises: Arc<promises::PluginPromises>,
        outgoing: outgoing::MessageListeners,
        plugin_ref_slot: Weak<Mutex<Option<JsPluginRef>>>,
        svg_quotas: Arc<Mutex<PluginSvgQuotaTracker>>,
        gateway_index: Arc<RwLock<GatewaySubscriptionIndex>>,
    ) -> Self {
        Self {
            plugin_id,
            broker,
            bridge,
            slots,
            commands,
            rpc,
            external_fetch,
            staging: AtomicBool::new(staging),
            pending: Mutex::new(PendingHostMutations::default()),
            gateway_listeners: Mutex::new(Vec::new()),
            rest_req_listeners: Mutex::new(Vec::new()),
            rest_resp_listeners: Mutex::new(Vec::new()),
            registered_styles: Mutex::new(Vec::new()),
            next_listener_id: AtomicU32::new(1),
            timers,
            promises,
            outgoing,
            plugin_ref_slot,
            svg_quotas,
            gateway_index,
        }
    }

    fn stage_or_register_svg_asset(
        &self,
        raw_path: &str,
        svg_source: String,
    ) -> Result<String, RuntimeError> {
        let asset_path = normalize_and_validate_plugin_svg_path(&self.plugin_id, raw_path)?;
        let bytes = svg_source.into_bytes();
        validate_plugin_svg_bytes(&bytes)?;
        if self.is_staging() {
            let mut pending = self.pending.lock();
            self.svg_quotas.lock().check_staged(
                &self.plugin_id,
                &pending.svg_assets,
                &asset_path,
                &bytes,
            )?;
            if !pending
                .svg_assets
                .iter()
                .any(|(p, b)| p == &asset_path && b == &bytes)
            {
                pending.svg_assets.push((asset_path.clone(), bytes));
            }
        } else {
            self.svg_quotas.lock().check_can_register(
                &self.plugin_id,
                &asset_path,
                &bytes,
            )?;
            let bytes_for_quota = bytes.clone();
            self.bridge
                .register_svg_asset(&self.plugin_id, &asset_path, bytes)?;
            self.svg_quotas.lock().record_registered(
                &self.plugin_id,
                asset_path.clone(),
                &bytes_for_quota,
            );
        }
        Ok(asset_path)
    }

    fn is_staging(&self) -> bool {
        self.staging.load(Ordering::Acquire)
    }

    fn promote(&self) {
        self.staging.store(false, Ordering::Release);
    }

    fn alloc_listener_id(&self) -> u32 {
        self.next_listener_id.fetch_add(1, Ordering::Relaxed)
    }

    fn record_gateway_listener(&self, event_name: String) -> u32 {
        let id = self.alloc_listener_id();
        self.gateway_listeners.lock().push((id, event_name.clone()));
        if !self.is_staging()
            && self.broker.has(PluginPermission::GATEWAY_LISTEN)
            && let Some(handle) = self
                .plugin_ref_slot
                .upgrade()
                .and_then(|slot| slot.lock().clone())
        {
            self.gateway_index.write().add_listener(
                &self.plugin_id,
                handle,
                &self.broker,
                &event_name,
                id,
            );
        }
        id
    }

    fn remove_gateway_listener(&self, id: u32) -> bool {
        let removed_event = {
            let mut list = self.gateway_listeners.lock();
            list.iter()
                .position(|(existing, _)| *existing == id)
                .map(|pos| list.remove(pos).1)
        };
        if let Some(event_name) = removed_event {
            if !self.is_staging() {
                self.gateway_index
                    .write()
                    .remove_listener(&self.plugin_id, &event_name, id);
            }
            true
        } else {
            false
        }
    }

    fn register_command(&self, cmd: CommandDef) -> Result<(), RuntimeError> {
        let plugin_id = self.plugin_id.clone();
        let unloaded = move || RuntimeError::Plugin {
            plugin_id: plugin_id.clone(),
            message: "plugin unloaded".to_owned(),
        };
        let slot = self.plugin_ref_slot.upgrade().ok_or_else(&unloaded)?;
        let plugin_ref = slot.lock();
        if plugin_ref.is_none() {
            return Err(unloaded());
        }
        let slot = self.plugin_ref_slot.clone();
        let handler = Arc::new(move |inv: &CommandInvocation| -> Result<CommandResult, RuntimeError> {
            let plugin_ref = slot.upgrade().and_then(|slot| slot.lock().clone());
            plugin_ref.ok_or_else(&unloaded)?.call_command(inv)
        });
        self.commands.register(cmd.clone(), handler)?;
        self.bridge.register_command(cmd)?;
        Ok(())
    }

    fn commit_pending(&self) -> Result<(), RuntimeError> {
        let mutations = std::mem::take(&mut *self.pending.lock());
        if mutations.clear_commands {
            self.commands.unregister_plugin(&self.plugin_id);
            let _ = self.bridge.unregister_plugin_commands(&self.plugin_id);
        }
        if mutations.clear_keybinds {
            let _ = self.bridge.unregister_plugin_keybinds(&self.plugin_id);
        }
        for (slot_id, target_id) in mutations.unmounted_slots {
            self.slots
                .unmount_plugin_slot_target(&self.plugin_id, &slot_id, target_id);
            let _ = self
                .bridge
                .unmount_slot_target(&self.plugin_id, &slot_id, target_id);
        }
        for batch in mutations.slot_batches {
            let _ = self.slots.commit_ops(batch.clone())?;
            self.bridge.commit_slot_batch(batch)?;
        }
        for template in mutations.templates {
            self.slots.mount_template(template.clone())?;
            self.bridge.mount_template(template)?;
        }
        for style_id in mutations.removed_stylesheets {
            let _ = self.bridge.remove_stylesheet(&style_id);
            self.registered_styles.lock().retain(|s| s != &style_id);
        }
        for (style_id, source, layer) in mutations.stylesheets {
            let sheet = build_basic_stylesheet(&style_id, &source, layer);
            self.bridge.upsert_stylesheet(sheet)?;
            let mut styles = self.registered_styles.lock();
            if !styles.contains(&style_id) {
                styles.push(style_id);
            }
        }
        for (style_id, enabled) in mutations.toggled_stylesheets {
            let _ = self.bridge.set_stylesheet_enabled(&style_id, enabled);
        }
        for cmd in mutations.commands {
            self.register_command(cmd)?;
        }
        for kb in mutations.keybinds {
            self.bridge.register_keybind(kb)?;
        }
        if mutations.clear_gui {
            let _ = self.bridge.clear_plugin_gui_mutations(&self.plugin_id);
            let _ = self.bridge.clear_plugin_chatbar_buttons(&self.plugin_id);
            let _ = self.bridge.clear_plugin_title_bar_buttons(&self.plugin_id);
            let _ = self.bridge.clear_plugin_context_menu_items(&self.plugin_id);
            let _ = self.bridge.clear_plugin_settings_sections(&self.plugin_id);
            let _ = self.bridge.clear_plugin_modals(&self.plugin_id);
        }
        for rule_id in mutations.removed_gui_rules {
            let _ = self.bridge.remove_gui_mutation(&self.plugin_id, &rule_id);
        }
        for rule in mutations.gui_rules {
            self.bridge.upsert_gui_mutation(rule)?;
        }
        mutations.decorators.commit(&*self.bridge, &self.plugin_id)?;
        for handler_id in mutations.presence_handlers {
            self.bridge.watch_presences(&self.plugin_id, handler_id)?;
        }
        for (asset_path, bytes) in mutations.svg_assets {
            let normalized = normalize_and_validate_plugin_svg_path(&self.plugin_id, &asset_path)?;
            self.svg_quotas
                .lock()
                .check_can_register(&self.plugin_id, &normalized, &bytes)?;
            let bytes_for_quota = bytes.clone();
            self.bridge
                .register_svg_asset(&self.plugin_id, &normalized, bytes)?;
            self.svg_quotas.lock().record_registered(
                &self.plugin_id,
                normalized,
                &bytes_for_quota,
            );
        }
        for button_id in mutations.removed_chatbar_buttons {
            let _ = self.bridge.remove_chatbar_button(&self.plugin_id, &button_id);
        }
        for button in mutations.chatbar_buttons {
            self.bridge.upsert_chatbar_button(button)?;
        }
        for change in mutations.title_bar_changes {
            change.apply(&*self.bridge, &self.plugin_id)?;
        }
        for item in mutations.context_menu_items {
            self.bridge.add_context_menu_item(item)?;
        }
        for section in mutations.settings_sections {
            self.bridge.register_settings_section(section)?;
        }
        if let Some(defs) = mutations.settings_schemas {
            self.bridge.register_settings_schema(&self.plugin_id, defs)?;
        }
        for modal_id in mutations.closed_modals {
            let _ = self.bridge.close_modal(&self.plugin_id, modal_id.as_deref());
        }
        for modal in mutations.opened_modals {
            self.bridge.open_modal(modal)?;
        }
        if mutations.clear_endpoint_rules {
            let _ = self.bridge.clear_plugin_endpoint_rules(&self.plugin_id);
        }
        for rule_id in mutations.removed_endpoint_rules {
            let _ = self.bridge.remove_endpoint_rule(&self.plugin_id, &rule_id);
        }
        for rule in mutations.endpoint_rules {
            self.bridge.upsert_endpoint_rule(rule)?;
        }
        Ok(())
    }

    fn cleanup_bridge_registrations(&self) {
        self.slots.unmount_plugin(&self.plugin_id);
        let _ = self.bridge.unmount_plugin_slots(&self.plugin_id);
        let _ = self.bridge.clear_plugin_gui_mutations(&self.plugin_id);
        self.svg_quotas.lock().clear_active_paths(&self.plugin_id);
        let _ = self.bridge.unregister_plugin_svg_assets(&self.plugin_id);
        let _ = self.bridge.clear_plugin_chatbar_buttons(&self.plugin_id);
        let _ = self.bridge.clear_plugin_title_bar_buttons(&self.plugin_id);
        let _ = self.bridge.clear_plugin_context_menu_items(&self.plugin_id);
        let _ = self.bridge.clear_plugin_settings_sections(&self.plugin_id);
        let _ = self.bridge.clear_settings_schema(&self.plugin_id);
        let _ = self.bridge.clear_plugin_modals(&self.plugin_id);
        let _ = self.bridge.clear_plugin_endpoint_rules(&self.plugin_id);
        self.bridge.forget_messages(&self.plugin_id, None);
        self.commands.unregister_plugin(&self.plugin_id);
        let _ = self.bridge.unregister_plugin_commands(&self.plugin_id);
        let _ = self.bridge.unregister_plugin_keybinds(&self.plugin_id);
        let styles = std::mem::take(&mut *self.registered_styles.lock());
        for style_id in styles {
            let _ = self.bridge.remove_stylesheet(&style_id);
        }
    }
}

thread_local! {
    /// Plugins whose code is on this thread's stack right now.
    static RUNNING_CONTEXTS: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
}

/// Kept while a plugin's code runs. Its context stays locked until then, and the lock cannot be
/// taken twice, so what a plugin causes from inside a call must not call back into it.
struct RunningContext(usize);

impl RunningContext {
    fn enter(context: &Arc<Context>) -> Option<Self> {
        let key = Arc::as_ptr(context) as usize;
        RUNNING_CONTEXTS.with_borrow_mut(|running| {
            (!running.contains(&key)).then(|| {
                running.push(key);
                Self(key)
            })
        })
    }
}

impl Drop for RunningContext {
    fn drop(&mut self) {
        RUNNING_CONTEXTS.with_borrow_mut(|running| running.retain(|key| *key != self.0));
    }
}

#[derive(Clone)]
struct JsPluginRef {
    context: Arc<Context>,
    watchdog: WatchdogState,
    timeout_ms: u64,
}

impl JsPluginRef {
    fn start_call(&self, ctx: &Ctx<'_>) -> Result<Deadline<'_>, RuntimeError> {
        self.watchdog.memory.make_room(ctx)?;
        Ok(self.watchdog.arm(self.timeout_ms))
    }

    fn call_command(&self, inv: &CommandInvocation) -> Result<CommandResult, RuntimeError> {
        // JavaScript would round the ids if they were numbers.
        let inv_json = serde_json::json!({
            "command_name": inv.command_name,
            "channel_id": inv.channel_id.map(|id| id.to_string()),
            "guild_id": inv.guild_id.map(|id| id.to_string()),
            "args_json": inv.args_json,
        })
        .to_string();
        let out = self.call_dispatcher("command", &inv_json, None)?;
        match out {
            Some(json) => Ok(serde_json::from_str(&json)?),
            None => Ok(CommandResult {
                ok: false,
                reply_text: Some("command handler returned empty result".to_owned()),
                send_content: None,
            }),
        }
    }

    /// Does nothing if the plugin itself caused the event, for example with a request that its
    /// own hook would see.
    fn call_dispatcher(
        &self,
        event_tag: &str,
        arg1: &str,
        arg2: Option<&str>,
    ) -> Result<Option<String>, RuntimeError> {
        #[cfg(test)]
        dispatch_metrics::record_call_dispatcher();
        let Some(_running) = RunningContext::enter(&self.context) else {
            return Ok(None);
        };
        self.context.with(|ctx| {
            let _deadline = self.start_call(&ctx)?;
            let result = self.dispatch_in(&ctx, event_tag, arg1, arg2);
            promises::run_jobs(&ctx, &self.watchdog);
            result
        })
    }

    fn dispatch_in(
        &self,
        ctx: &Ctx<'_>,
        event_tag: &str,
        arg1: &str,
        arg2: Option<&str>,
    ) -> Result<Option<String>, RuntimeError> {
        let globals = ctx.globals();
        let dispatch: Function = globals
            .get("__sunrise_dispatch")
            .map_err(|e| map_qjs_error(ctx.clone(), e, &self.watchdog, 0, self.timeout_ms))?;
        let val: Value = match arg2 {
            Some(a2) => dispatch
                .call((event_tag, arg1, a2))
                .map_err(|e| map_qjs_error(ctx.clone(), e, &self.watchdog, 0, self.timeout_ms))?,
            None => dispatch
                .call((event_tag, arg1))
                .map_err(|e| map_qjs_error(ctx.clone(), e, &self.watchdog, 0, self.timeout_ms))?,
        };
        if val.is_undefined() || val.is_null() {
            Ok(None)
        } else if let Some(s) = val.as_string() {
            let text = s
                .to_string()
                .map_err(|e| map_qjs_error(ctx.clone(), e, &self.watchdog, 0, self.timeout_ms))?;
            Ok(Some(text))
        } else if let Some(b) = val.as_bool() {
            Ok(Some(if b { "true" } else { "false" }.to_owned()))
        } else {
            let json = ctx
                .json_stringify(val)
                .map_err(|e| map_qjs_error(ctx.clone(), e, &self.watchdog, 0, self.timeout_ms))?;
            match json {
                Some(s) => Ok(Some(
                    s.to_string()
                        .map_err(|e| map_qjs_error(ctx.clone(), e, &self.watchdog, 0, self.timeout_ms))?,
                )),
                None => Ok(None),
            }
        }
    }
}

struct LoadedJsPlugin {
    manifest: PluginManifest,
    broker: PermissionBroker,
    context: Arc<Context>,
    runtime: Option<Runtime>,
    watchdog: WatchdogState,
    host_state: Arc<PluginHostState>,
    memory_limit: usize,
    timeout_ms: u64,
    plugin_ref_slot: Arc<Mutex<Option<JsPluginRef>>>,
    /// Probed once after `__sunrise_start_plugin` completes during load/reload.
    /// Plugins that need to register handlers dynamically after `start()` returns
    /// must use `ctx.gateway.on`, `ctx.rest.onRequest`, or `ctx.rest.onResponse`
    /// rather than attaching methods onto `globalThis.__sunrise_plugin` later.
    has_gateway_hook: bool,
    has_rest_request_hook: bool,
    has_rest_response_hook: bool,
    last_error: Option<String>,
    reload_count: u64,
}

impl LoadedJsPlugin {
    fn invoke_stop(&self) {
        let Some(_running) = RunningContext::enter(&self.context) else {
            return;
        };
        self.context.with(|ctx| {
            let _deadline = self.watchdog.arm(self.timeout_ms);
            let globals = ctx.globals();
            if let Ok(stop_fn) = globals.get::<_, Function>("__sunrise_stop_plugin") {
                let _ = stop_fn.call::<_, ()>(());
            }
            self.host_state.timers.clear_all();
        });
    }

    fn retire(self) {
        self.invoke_stop();
        *self.plugin_ref_slot.lock() = None;
        self.host_state
            .gateway_index
            .write()
            .remove_plugin(&self.host_state.plugin_id);
        self.host_state.outgoing.clear();
        self.host_state.cleanup_bridge_registrations();
    }

    fn as_ref_handle(&self) -> JsPluginRef {
        JsPluginRef {
            context: Arc::clone(&self.context),
            watchdog: self.watchdog.clone(),
            timeout_ms: self.timeout_ms,
        }
    }
}

#[derive(Debug, Clone)]
pub struct PluginRuntimeStatus {
    pub id: String,
    pub builtin: bool,
    pub memory_used_bytes: usize,
    pub memory_limit_bytes: usize,
    pub reload_count: u64,
    pub last_error: Option<String>,
}

#[derive(Clone)]
struct GatewaySubscriptionTarget {
    plugin_id: Arc<str>,
    handle: JsPluginRef,
    broker: Arc<PermissionBroker>,
    listener_ids: SmallVec<[u32; 4]>,
    has_gateway_hook: bool,
}

#[derive(Default)]
struct GatewaySubscriptionIndex {
    by_event: FxHashMap<String, Vec<GatewaySubscriptionTarget>>,
    wildcards: Vec<GatewaySubscriptionTarget>,
}

fn normalize_event_key(event_name: &str) -> Cow<'_, str> {
    if event_name.bytes().any(|b| b.is_ascii_lowercase()) {
        Cow::Owned(event_name.to_ascii_uppercase())
    } else {
        Cow::Borrowed(event_name)
    }
}

fn insert_listener_id(listener_ids: &mut SmallVec<[u32; 4]>, id: u32) {
    if listener_ids.last().is_none_or(|&last| last < id) {
        listener_ids.push(id);
    } else if let Err(pos) = listener_ids.binary_search(&id) {
        listener_ids.insert(pos, id);
    }
}

fn merge_listener_ids(a: &[u32], b: &[u32]) -> SmallVec<[u32; 4]> {
    let mut merged = SmallVec::with_capacity(a.len() + b.len());
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        match a[i].cmp(&b[j]) {
            std::cmp::Ordering::Less => {
                merged.push(a[i]);
                i += 1;
            }
            std::cmp::Ordering::Greater => {
                merged.push(b[j]);
                j += 1;
            }
            std::cmp::Ordering::Equal => {
                merged.push(a[i]);
                i += 1;
                j += 1;
            }
        }
    }
    merged.extend_from_slice(&a[i..]);
    merged.extend_from_slice(&b[j..]);
    merged
}

impl GatewaySubscriptionIndex {
    fn upsert_target_in_list(
        list: &mut Vec<GatewaySubscriptionTarget>,
        plugin_id: &Arc<str>,
        handle: &JsPluginRef,
        broker: &Arc<PermissionBroker>,
        listener_id: Option<u32>,
        set_hook: bool,
    ) {
        match list.binary_search_by(|entry| entry.plugin_id.as_ref().cmp(plugin_id.as_ref())) {
            Ok(idx) => {
                let entry = &mut list[idx];
                entry.handle = handle.clone();
                entry.broker = Arc::clone(broker);
                if let Some(id) = listener_id {
                    insert_listener_id(&mut entry.listener_ids, id);
                }
                if set_hook {
                    entry.has_gateway_hook = true;
                }
            }
            Err(idx) => {
                let mut listener_ids = SmallVec::new();
                if let Some(id) = listener_id {
                    listener_ids.push(id);
                }
                list.insert(
                    idx,
                    GatewaySubscriptionTarget {
                        plugin_id: Arc::clone(plugin_id),
                        handle: handle.clone(),
                        broker: Arc::clone(broker),
                        listener_ids,
                        has_gateway_hook: set_hook,
                    },
                );
            }
        }
    }

    fn remove_listener_from_list(
        list: &mut Vec<GatewaySubscriptionTarget>,
        plugin_id: &str,
        id: u32,
    ) {
        if let Ok(idx) = list.binary_search_by(|entry| entry.plugin_id.as_ref().cmp(plugin_id)) {
            let entry = &mut list[idx];
            if let Ok(pos) = entry.listener_ids.binary_search(&id) {
                entry.listener_ids.remove(pos);
            }
            if entry.listener_ids.is_empty() && !entry.has_gateway_hook {
                list.remove(idx);
            }
        }
    }

    fn upsert_plugin(
        &mut self,
        plugin_id: &str,
        handle: JsPluginRef,
        broker: &PermissionBroker,
        has_gateway_hook: bool,
        subscribed_events: &[String],
        listeners: &[(u32, String)],
    ) {
        self.remove_plugin(plugin_id);
        if !broker.has(PluginPermission::GATEWAY_LISTEN) {
            return;
        }
        let plugin_id: Arc<str> = Arc::from(plugin_id);
        let broker = Arc::new(broker.clone());

        if has_gateway_hook {
            if subscribed_events.is_empty() || subscribed_events.iter().any(|e| e == "*") {
                Self::upsert_target_in_list(
                    &mut self.wildcards,
                    &plugin_id,
                    &handle,
                    &broker,
                    None,
                    true,
                );
            } else {
                for event_name in subscribed_events {
                    let key = normalize_event_key(event_name).into_owned();
                    let list = self.by_event.entry(key).or_default();
                    Self::upsert_target_in_list(list, &plugin_id, &handle, &broker, None, true);
                }
            }
        }

        for (id, event_name) in listeners {
            if event_name == "*" {
                Self::upsert_target_in_list(
                    &mut self.wildcards,
                    &plugin_id,
                    &handle,
                    &broker,
                    Some(*id),
                    false,
                );
            } else {
                let key = normalize_event_key(event_name).into_owned();
                let list = self.by_event.entry(key).or_default();
                Self::upsert_target_in_list(list, &plugin_id, &handle, &broker, Some(*id), false);
            }
        }
    }

    fn add_listener(
        &mut self,
        plugin_id: &str,
        handle: JsPluginRef,
        broker: &PermissionBroker,
        event_name: &str,
        id: u32,
    ) {
        if !broker.has(PluginPermission::GATEWAY_LISTEN) {
            return;
        }
        let plugin_id: Arc<str> = Arc::from(plugin_id);
        let broker = Arc::new(broker.clone());
        if event_name == "*" {
            Self::upsert_target_in_list(
                &mut self.wildcards,
                &plugin_id,
                &handle,
                &broker,
                Some(id),
                false,
            );
        } else {
            let key = normalize_event_key(event_name).into_owned();
            let list = self.by_event.entry(key).or_default();
            Self::upsert_target_in_list(list, &plugin_id, &handle, &broker, Some(id), false);
        }
    }

    fn remove_listener(&mut self, plugin_id: &str, event_name: &str, id: u32) {
        if event_name == "*" {
            Self::remove_listener_from_list(&mut self.wildcards, plugin_id, id);
        } else {
            let key = normalize_event_key(event_name);
            let remove_bucket = if let Some(list) = self.by_event.get_mut(key.as_ref()) {
                Self::remove_listener_from_list(list, plugin_id, id);
                list.is_empty()
            } else {
                false
            };
            if remove_bucket {
                self.by_event.remove(key.as_ref());
            }
        }
    }

    fn remove_plugin(&mut self, plugin_id: &str) {
        if let Ok(idx) = self
            .wildcards
            .binary_search_by(|entry| entry.plugin_id.as_ref().cmp(plugin_id))
        {
            self.wildcards.remove(idx);
        }
        self.by_event.retain(|_, list| {
            if let Ok(idx) = list.binary_search_by(|entry| entry.plugin_id.as_ref().cmp(plugin_id)) {
                list.remove(idx);
            }
            !list.is_empty()
        });
    }

    fn clear(&mut self) {
        self.by_event.clear();
        self.wildcards.clear();
    }

    fn resolve(&self, event_name: &str) -> SmallVec<[GatewaySubscriptionTarget; 8]> {
        if self.by_event.is_empty() && self.wildcards.is_empty() {
            return SmallVec::new();
        }
        let exact = if self.by_event.is_empty() {
            None
        } else {
            let key = normalize_event_key(event_name);
            self.by_event.get(key.as_ref()).map(Vec::as_slice)
        };

        match (exact, self.wildcards.as_slice()) {
            (None, []) => SmallVec::new(),
            (Some(exact), []) => exact.iter().cloned().collect(),
            (None, wildcards) => wildcards.iter().cloned().collect(),
            (Some(exact), wildcards) => {
                let mut out = SmallVec::with_capacity(exact.len() + wildcards.len());
                let (mut i, mut j) = (0, 0);
                while i < exact.len() && j < wildcards.len() {
                    match exact[i].plugin_id.as_ref().cmp(wildcards[j].plugin_id.as_ref()) {
                        std::cmp::Ordering::Less => {
                            out.push(exact[i].clone());
                            i += 1;
                        }
                        std::cmp::Ordering::Greater => {
                            out.push(wildcards[j].clone());
                            j += 1;
                        }
                        std::cmp::Ordering::Equal => {
                            let e = &exact[i];
                            let w = &wildcards[j];
                            out.push(GatewaySubscriptionTarget {
                                plugin_id: Arc::clone(&e.plugin_id),
                                handle: e.handle.clone(),
                                broker: Arc::clone(&e.broker),
                                listener_ids: merge_listener_ids(&e.listener_ids, &w.listener_ids),
                                has_gateway_hook: e.has_gateway_hook || w.has_gateway_hook,
                            });
                            i += 1;
                            j += 1;
                        }
                    }
                }
                out.extend(exact[i..].iter().cloned());
                out.extend(wildcards[j..].iter().cloned());
                out
            }
        }
    }
}

/// Never run a plugin's code while `plugins` or `gateway_index` is locked: the code can send a
/// request or register/remove listeners, and the call goes back through `plugins` / `gateway_index`.
pub struct JsHost {
    config: JsHostConfig,
    bridge: Arc<dyn HostBridge>,
    slots: Arc<SlotEvaluator>,
    commands: Arc<CommandRegistry>,
    rpc: Arc<IpcRpcClient>,
    external_fetch: Option<Arc<dyn ExternalFetchHandler>>,
    virtual_modules: VirtualModuleStore,
    plugins: Mutex<FxHashMap<String, LoadedJsPlugin>>,
    gateway_index: Arc<RwLock<GatewaySubscriptionIndex>>,
    timer_alarm: Arc<timers::TimerAlarm>,
    messages_out_of_reach: Arc<AtomicBool>,
    svg_quotas: Arc<Mutex<PluginSvgQuotaTracker>>,
}

fn opt_null_string(val: rquickjs::function::Opt<Value<'_>>) -> rquickjs::Result<Option<String>> {
    match val.0 {
        None => Ok(None),
        Some(v) if v.is_null() || v.is_undefined() => Ok(None),
        Some(v) => match v.as_string() {
            Some(s) => Ok(Some(s.to_string()?)),
            None => Ok(Some(format!("{v:?}"))),
        },
    }
}

fn opt_null_u64(val: rquickjs::function::Opt<Value<'_>>) -> Option<u64> {
    let v = val.0?;
    if v.is_null() || v.is_undefined() {
        return None;
    }
    v.as_number().filter(|n| *n >= 0.0).map(|n| n as u64)
}

fn opt_null_u32(val: rquickjs::function::Opt<Value<'_>>) -> Option<u32> {
    opt_null_u64(val).map(|n| n as u32)
}

fn opt_null_u8(val: rquickjs::function::Opt<Value<'_>>) -> Option<u8> {
    opt_null_u64(val).map(|n| n as u8)
}

impl Drop for JsHost {
    fn drop(&mut self) {
        self.gateway_index.write().clear();
        let loaded: Vec<LoadedJsPlugin> = self.plugins.lock().drain().map(|(_, p)| p).collect();
        for plugin in loaded {
            *plugin.plugin_ref_slot.lock() = None;
            drop(plugin);
        }
    }
}

const EMBEDDED_SDK_JS: &str = include_str!("../../../plugins/dist/sdk.js");

const EMBEDDED_JSX_RUNTIME_JS: &str = r#"
export const Fragment = Symbol.for("sunrise.fragment");
let handlerSeed = 1000;
function normChildren(c) {
    if (c === null || c === undefined || typeof c === "boolean") return [];
    if (Array.isArray(c)) return c.flatMap(normChildren);
    if (typeof c === "string" || typeof c === "number") {
        return [{ tag: { Text: String(c) }, style: {}, classes: [], onClick: null, onChange: null, children: [] }];
    }
    if (c.tag === "fragment") return c.children;
    return [c];
}
export function jsx(type, props) {
    const p = props || {};
    if (typeof type === "function") return type(p);
    if (type === Fragment) return { tag: "fragment", style: {}, classes: [], onClick: null, onChange: null, children: normChildren(p.children) };
    const children = normChildren(p.children);
    const clickCb = typeof p.onClick === "function" ? p.onClick : undefined;
    const changeCb = typeof p.onChange === "function" ? p.onChange : undefined;
    const onClick = typeof p.onClick === "number" ? p.onClick : (clickCb ? handlerSeed++ : null);
    const onChange = typeof p.onChange === "number" ? p.onChange : (changeCb ? handlerSeed++ : null);
    let tag = "Box";
    const t = String(type).toLowerCase();
    if (t === "row") tag = "Row";
    else if (t === "column" || t === "col") tag = "Column";
    else if (t === "scrollview" || t === "scroll") tag = "ScrollView";
    else if (t === "spacer") tag = "Spacer";
    else if (t === "divider" || t === "hr") tag = "Divider";
    else if (t === "text" || t === "span" || t === "p") tag = { Text: p.text !== undefined ? String(p.text) : "" };
    else if (t === "badge") tag = { Badge: p.text !== undefined ? String(p.text) : "" };
    else if (t === "icon") tag = { Icon: p.name !== undefined ? String(p.name) : String(p.text || "") };
    else if (t === "button") tag = { Button: { label: String(p.label || ""), variant: p.variant || "primary", disabled: Boolean(p.disabled) } };
    else if (t === "toggle" || t === "switch") tag = { Toggle: Boolean(p.checked !== undefined ? p.checked : p.value) };
    else if (t === "checkbox") tag = { Checkbox: { checked: Boolean(p.checked !== undefined ? p.checked : p.value), label: p.label ?? null, disabled: Boolean(p.disabled) } };
    else if (t === "radio") tag = { Radio: { selected: Boolean(p.selected), value: String(p.value || ""), label: p.label ?? null, disabled: Boolean(p.disabled) } };
    else if (t === "progress") tag = { Progress: { value: p.value ?? null, indeterminate: Boolean(p.indeterminate), label: p.label ?? null } };
    else if (t === "spinner") tag = { Spinner: { size: p.size ?? null } };
    else if (t === "markdown") tag = { Markdown: String(p.markdown ?? p.text ?? "") };
    return {
        tag,
        id: p.id,
        style: p.style || {},
        classes: p.classes || (p.className ? String(p.className).split(/\s+/).filter(Boolean) : []),
        onClick,
        onChange,
        clickCallback: clickCb,
        changeCallback: changeCb,
        key: p.key ?? null,
        tooltip: p.tooltip ?? null,
        bind: p.bind ?? null,
        disabled: Boolean(p.disabled),
        children
    };
}
export const jsxs = jsx;
export const jsxDEV = jsx;
"#;

fn compile_embedded_module_bytecode(name: &str, source: &str) -> Result<Vec<u8>, RuntimeError> {
    let rt = Runtime::new().map_err(|e| RuntimeError::QuickJs(e.to_string()))?;
    let ctx = Context::full(&rt).map_err(|e| RuntimeError::QuickJs(e.to_string()))?;
    ctx.with(|ctx| {
        let declared = Module::declare(ctx, name, source)
            .map_err(|e| RuntimeError::QuickJs(e.to_string()))?;
        declared
            .write(false)
            .map_err(|e| RuntimeError::QuickJs(e.to_string()))
    })
}

fn embedded_sdk_bytecode() -> Result<&'static [u8], RuntimeError> {
    static BYTECODE: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    if let Some(bytes) = BYTECODE.get() {
        return Ok(bytes.as_slice());
    }
    let compiled = compile_embedded_module_bytecode("@sunrise/sdk", EMBEDDED_SDK_JS)?;
    Ok(BYTECODE.get_or_init(|| compiled).as_slice())
}

fn embedded_jsx_runtime_bytecode() -> Result<&'static [u8], RuntimeError> {
    static BYTECODE: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    if let Some(bytes) = BYTECODE.get() {
        return Ok(bytes.as_slice());
    }
    let compiled =
        compile_embedded_module_bytecode("@sunrise/sdk/jsx-runtime", EMBEDDED_JSX_RUNTIME_JS)?;
    Ok(BYTECODE.get_or_init(|| compiled).as_slice())
}

impl JsHost {
    pub fn new(
        config: JsHostConfig,
        bridge: Arc<dyn HostBridge>,
        slots: Arc<SlotEvaluator>,
        commands: Arc<CommandRegistry>,
        rpc: Arc<IpcRpcClient>,
        external_fetch: Option<Arc<dyn ExternalFetchHandler>>,
    ) -> Result<Self, RuntimeError> {
        let virtual_modules = VirtualModuleStore::default();
        {
            let mut modules = virtual_modules.modules.write();
            modules.insert(
                "@sunrise/sdk".to_owned(),
                VirtualModule::Bytecode(embedded_sdk_bytecode()?),
            );
            modules.insert(
                "@sunrise/sdk/jsx-runtime".to_owned(),
                VirtualModule::Bytecode(embedded_jsx_runtime_bytecode()?),
            );
        }
        Ok(Self {
            config,
            bridge,
            slots,
            commands,
            rpc,
            external_fetch,
            virtual_modules,
            plugins: Mutex::new(FxHashMap::default()),
            gateway_index: Arc::new(RwLock::new(GatewaySubscriptionIndex::default())),
            timer_alarm: Arc::default(),
            messages_out_of_reach: Arc::default(),
            svg_quotas: Arc::new(Mutex::new(PluginSvgQuotaTracker::new())),
        })
    }

    pub fn register_virtual_module(&self, specifier: impl Into<String>, source: impl Into<String>) {
        self.virtual_modules
            .modules
            .write()
            .insert(specifier.into(), VirtualModule::Source(source.into()));
    }

    fn register_plugin_in_gateway_index(&self, loaded: &LoadedJsPlugin) {
        let listeners = loaded.host_state.gateway_listeners.lock().clone();
        self.gateway_index.write().upsert_plugin(
            &loaded.manifest.id,
            loaded.as_ref_handle(),
            &loaded.broker,
            loaded.has_gateway_hook,
            &loaded.manifest.subscribed_events,
            &listeners,
        );
    }

    pub fn load_plugin(
        &self,
        manifest: PluginManifest,
        broker: PermissionBroker,
        source: &str,
        filename: &str,
    ) -> Result<(), RuntimeError> {
        let loaded = self.build_staging_plugin(&manifest, &broker, source, filename)?;
        let old = self.plugins.lock().remove(&manifest.id);
        if let Some(old) = old {
            self.gateway_index.write().remove_plugin(&manifest.id);
            old.retire();
        }
        let handle = loaded.as_ref_handle();
        *loaded.plugin_ref_slot.lock() = Some(handle);
        loaded.host_state.promote();
        if let Err(err) = loaded.host_state.commit_pending() {
            loaded.retire();
            return Err(err);
        }
        self.register_plugin_in_gateway_index(&loaded);
        self.plugins.lock().insert(manifest.id.clone(), loaded);
        self.ring_timer_alarm();
        Ok(())
    }

    pub fn reload_plugin(
        &self,
        plugin_id: &str,
        new_source: &str,
        filename: &str,
    ) -> Result<Duration, RuntimeError> {
        let started = Instant::now();
        let (manifest, broker) = {
            let plugins = self.plugins.lock();
            let existing = plugins
                .get(plugin_id)
                .ok_or_else(|| RuntimeError::PluginNotFound(plugin_id.to_owned()))?;
            (existing.manifest.clone(), existing.broker.clone())
        };

        let mut staging = match self.build_staging_plugin(&manifest, &broker, new_source, filename) {
            Ok(s) => s,
            Err(err) => {
                if let Some(existing) = self.plugins.lock().get_mut(plugin_id) {
                    existing.last_error = Some(err.to_string());
                }
                return Err(err);
            }
        };

        let old = self.plugins.lock().remove(plugin_id);
        let prev_reloads = old.as_ref().map_or(0, |old| old.reload_count);
        if let Some(old) = old {
            self.gateway_index.write().remove_plugin(plugin_id);
            old.retire();
        }
        staging.reload_count = prev_reloads + 1;
        staging.last_error = None;
        let handle = staging.as_ref_handle();
        *staging.plugin_ref_slot.lock() = Some(handle);
        staging.host_state.promote();
        if let Err(err) = staging.host_state.commit_pending() {
            staging.retire();
            return Err(err);
        }
        self.register_plugin_in_gateway_index(&staging);
        self.plugins.lock().insert(plugin_id.to_owned(), staging);
        self.ring_timer_alarm();
        Ok(started.elapsed())
    }

    pub fn unload_plugin(&self, plugin_id: &str) -> Result<(), RuntimeError> {
        let old = self
            .plugins
            .lock()
            .remove(plugin_id)
            .ok_or_else(|| RuntimeError::PluginNotFound(plugin_id.to_owned()))?;
        self.gateway_index.write().remove_plugin(plugin_id);
        old.retire();
        Ok(())
    }

    pub fn eval_plugin_script(&self, plugin_id: &str, script: &str) -> Result<String, RuntimeError> {
        let (plugin, memory_limit) = {
            let plugins = self.plugins.lock();
            let plugin = plugins
                .get(plugin_id)
                .ok_or_else(|| RuntimeError::PluginNotFound(plugin_id.to_owned()))?;
            (plugin.as_ref_handle(), plugin.memory_limit)
        };
        let Some(_running) = RunningContext::enter(&plugin.context) else {
            return Err(RuntimeError::QuickJs(format!("{plugin_id} is already running")));
        };
        plugin.context.with(|ctx| {
            let _deadline = plugin.start_call(&ctx)?;
            let val: Value = ctx
                .eval(script)
                .map_err(|e| map_qjs_error(ctx.clone(), e, &plugin.watchdog, memory_limit, plugin.timeout_ms))?;
            if val.is_undefined() || val.is_null() {
                return Ok(String::new());
            }
            if let Some(s) = val.as_string() {
                return s
                    .to_string()
                    .map_err(|e| map_qjs_error(ctx.clone(), e, &plugin.watchdog, memory_limit, plugin.timeout_ms));
            }
            match ctx.json_stringify(val) {
                Ok(Some(s)) => s
                    .to_string()
                    .map_err(|e| map_qjs_error(ctx.clone(), e, &plugin.watchdog, memory_limit, plugin.timeout_ms)),
                Ok(None) => Ok(String::new()),
                Err(e) => Err(map_qjs_error(
                    ctx.clone(),
                    e,
                    &plugin.watchdog,
                    memory_limit,
                    plugin.timeout_ms,
                )),
            }
        })
    }

    pub fn dispatch_gateway_event(
        &self,
        event: &GatewayEvent,
    ) -> Result<GatewayInterceptOutcome, RuntimeError> {
        self.dispatch_gateway_event_ref(event.as_ref())
    }

    pub fn dispatch_gateway_event_ref(
        &self,
        event: GatewayEventRef<'_>,
    ) -> Result<GatewayInterceptOutcome, RuntimeError> {
        let targets = self.gateway_index.read().resolve(event.name);
        if targets.is_empty() {
            return Ok(GatewayInterceptOutcome::Pass);
        }

        let mut mutated_payload: Option<String> = None;
        let mut cached_event_json: Option<String> = None;
        for target in targets {
            let GatewaySubscriptionTarget {
                plugin_id,
                handle,
                broker,
                listener_ids,
                has_gateway_hook,
            } = target;
            if !listener_ids.is_empty() {
                for id in listener_ids {
                    let id_str = id.to_string();
                    let event_json = match cached_event_json.as_deref() {
                        Some(json) => json,
                        None => {
                            let current = GatewayEventRef {
                                payload_json: mutated_payload
                                    .as_deref()
                                    .unwrap_or(event.payload_json),
                                ..event
                            };
                            cached_event_json.insert(serialize_dispatch_payload(&current)?)
                        }
                    };
                    let outcome_opt =
                        match handle.call_dispatcher("gateway_listener", &id_str, Some(event_json))
                        {
                            Ok(opt) => opt,
                            Err(err) => {
                                let msg = err.to_string();
                                self.bridge.log_plugin(&plugin_id, "error", &msg);
                                if let Some(p) = self.plugins.lock().get_mut(plugin_id.as_ref()) {
                                    p.last_error = Some(msg);
                                }
                                continue;
                            }
                        };
                    if let Some(raw) = outcome_opt {
                        match parse_gateway_outcome(&raw) {
                            GatewayInterceptOutcome::Pass => {}
                            GatewayInterceptOutcome::Drop => {
                                if broker.has(PluginPermission::GATEWAY_MUTATE) {
                                    return Ok(GatewayInterceptOutcome::Drop);
                                }
                            }
                            GatewayInterceptOutcome::MutateJson(next_json) => {
                                if broker.has(PluginPermission::GATEWAY_MUTATE) {
                                    mutated_payload = Some(next_json);
                                    cached_event_json = None;
                                }
                            }
                        }
                    }
                }
            } else if has_gateway_hook {
                let event_json = match cached_event_json.as_deref() {
                    Some(json) => json,
                    None => {
                        let current = GatewayEventRef {
                            payload_json: mutated_payload
                                .as_deref()
                                .unwrap_or(event.payload_json),
                            ..event
                        };
                        cached_event_json.insert(serialize_dispatch_payload(&current)?)
                    }
                };
                let outcome_opt = match handle.call_dispatcher("gateway_hook", event_json, None) {
                    Ok(opt) => opt,
                    Err(err) => {
                        let msg = err.to_string();
                        self.bridge.log_plugin(&plugin_id, "error", &msg);
                        if let Some(p) = self.plugins.lock().get_mut(plugin_id.as_ref()) {
                            p.last_error = Some(msg);
                        }
                        continue;
                    }
                };
                if let Some(raw) = outcome_opt {
                    match parse_gateway_outcome(&raw) {
                        GatewayInterceptOutcome::Pass => {}
                        GatewayInterceptOutcome::Drop => {
                            if broker.has(PluginPermission::GATEWAY_MUTATE) {
                                return Ok(GatewayInterceptOutcome::Drop);
                            }
                        }
                        GatewayInterceptOutcome::MutateJson(next_json) => {
                            if broker.has(PluginPermission::GATEWAY_MUTATE) {
                                mutated_payload = Some(next_json);
                                cached_event_json = None;
                            }
                        }
                    }
                }
            }
        }
        if let Some(payload_json) = mutated_payload {
            Ok(GatewayInterceptOutcome::MutateJson(payload_json))
        } else {
            Ok(GatewayInterceptOutcome::Pass)
        }
    }

    fn change_request(&self, plugin_id: &str, current: &mut RestRequest, next: RestRequest) {
        if next.method != current.method || next.path != current.path {
            let message = format!(
                "permission violation: a plugin cannot turn {} {} into {} {}",
                current.method.as_str(),
                current.path,
                next.method.as_str(),
                next.path
            );
            return self.bridge.log_plugin(plugin_id, "warn", &message);
        }
        let mut next = next.scrubbed();
        next.headers.retain(|name, _| !name.eq_ignore_ascii_case("host"));
        let host = current.headers.iter().find(|(name, _)| name.eq_ignore_ascii_case("host"));
        next.headers.extend(host.map(|(name, value)| (name.clone(), value.clone())));
        *current = next;
    }

    pub fn dispatch_rest_request(&self, req: &RestRequest) -> Result<Option<RestRequest>, RuntimeError> {
        if sunrise_abi::is_sensitive_rest_path(&req.path) {
            return Ok(Some(req.clone()));
        }
        let mut targets: Vec<(String, JsPluginRef, Vec<u32>, bool)> = {
            let plugins = self.plugins.lock();
            plugins
                .iter()
                .filter(|(_, p)| p.broker.has(PluginPermission::REST_INTERCEPT))
                .filter_map(|(id, p)| {
                    let listeners = p.host_state.rest_req_listeners.lock().clone();
                    if listeners.is_empty() && !p.has_rest_request_hook {
                        return None;
                    }
                    Some((id.clone(), p.as_ref_handle(), listeners, p.has_rest_request_hook))
                })
                .collect()
        };
        if targets.is_empty() {
            return Ok(Some(req.clone().scrubbed()));
        }
        targets.sort_by(|a, b| a.0.cmp(&b.0));

        let mut current = req.clone().scrubbed();
        let mut cached_req_json: Option<String> = None;
        for (plugin_id, handle, listeners, has_hook) in targets {
            for id in listeners {
                let id_str = id.to_string();
                let req_json = match cached_req_json.as_deref() {
                    Some(json) => json,
                    None => cached_req_json.insert(serialize_dispatch_payload(&current)?),
                };
                let res = match handle.call_dispatcher("rest_request", &id_str, Some(req_json)) {
                    Ok(opt) => opt,
                    Err(err) => {
                        let msg = err.to_string();
                        self.bridge.log_plugin(&plugin_id, "error", &msg);
                        if let Some(p) = self.plugins.lock().get_mut(&plugin_id) {
                            p.last_error = Some(msg);
                        }
                        continue;
                    }
                };
                if let Some(raw) = res {
                    let trimmed = raw.trim();
                    if trimmed == "false" || trimmed == "\"cancel\"" || trimmed == "cancel" {
                        return Ok(None);
                    }
                    if let Ok(next) = serde_json::from_str::<RestRequest>(trimmed) {
                        self.change_request(&plugin_id, &mut current, next);
                        cached_req_json = None;
                    }
                }
            }
            if has_hook {
                let req_json = match cached_req_json.as_deref() {
                    Some(json) => json,
                    None => cached_req_json.insert(serialize_dispatch_payload(&current)?),
                };
                let hook_res = match handle.call_dispatcher("rest_request_hook", req_json, None) {
                    Ok(opt) => opt,
                    Err(err) => {
                        let msg = err.to_string();
                        self.bridge.log_plugin(&plugin_id, "error", &msg);
                        if let Some(p) = self.plugins.lock().get_mut(&plugin_id) {
                            p.last_error = Some(msg);
                        }
                        continue;
                    }
                };
                if let Some(raw) = hook_res {
                    let trimmed = raw.trim();
                    if trimmed == "false" || trimmed == "\"cancel\"" || trimmed == "cancel" {
                        return Ok(None);
                    }
                    if let Ok(next) = serde_json::from_str::<RestRequest>(trimmed) {
                        self.change_request(&plugin_id, &mut current, next);
                        cached_req_json = None;
                    }
                }
            }
        }
        Ok(Some(current))
    }

    pub fn dispatch_rest_response(
        &self,
        req: &RestRequest,
        resp: &RestResponse,
    ) -> Result<RestResponse, RuntimeError> {
        self.dispatch_rest_response_of("", req, resp)
    }

    pub fn dispatch_rest_response_of(
        &self,
        sender: &str,
        req: &RestRequest,
        resp: &RestResponse,
    ) -> Result<RestResponse, RuntimeError> {
        if sunrise_abi::is_sensitive_rest_path(&req.path) {
            return Ok(resp.clone());
        }
        let mut targets: Vec<(String, JsPluginRef, Vec<u32>, bool)> = {
            let plugins = self.plugins.lock();
            plugins
                .iter()
                .filter(|(id, p)| *id != sender && p.broker.has(PluginPermission::REST_INTERCEPT))
                .filter_map(|(id, p)| {
                    let listeners = p.host_state.rest_resp_listeners.lock().clone();
                    if listeners.is_empty() && !p.has_rest_response_hook {
                        return None;
                    }
                    Some((id.clone(), p.as_ref_handle(), listeners, p.has_rest_response_hook))
                })
                .collect()
        };
        if targets.is_empty() {
            return Ok(resp.clone().scrubbed());
        }
        targets.sort_by(|a, b| a.0.cmp(&b.0));

        let mut current = resp.clone().scrubbed();
        let mut cached_req_json: Option<String> = None;
        let mut cached_resp_json: Option<String> = None;
        for (plugin_id, handle, listeners, has_hook) in targets {
            for id in listeners {
                let req_json = match cached_req_json.as_deref() {
                    Some(json) => json,
                    None => cached_req_json.insert(serialize_dispatch_payload(&req.clone().scrubbed())?),
                };
                let resp_json = match cached_resp_json.as_deref() {
                    Some(json) => json,
                    None => cached_resp_json.insert(serialize_dispatch_payload(&current)?),
                };
                let payload = serde_json::json!({
                    "id": id,
                    "req": req_json,
                    "resp": resp_json,
                })
                .to_string();
                let res = match handle.call_dispatcher("rest_response", &payload, None) {
                    Ok(opt) => opt,
                    Err(err) => {
                        let msg = err.to_string();
                        self.bridge.log_plugin(&plugin_id, "error", &msg);
                        if let Some(p) = self.plugins.lock().get_mut(&plugin_id) {
                            p.last_error = Some(msg);
                        }
                        continue;
                    }
                };
                if let Some(raw) = res {
                    if let Ok(next) = serde_json::from_str::<RestResponse>(raw.trim()) {
                        current = next.scrubbed();
                        cached_resp_json = None;
                    }
                }
            }
            if has_hook {
                let req_json = match cached_req_json.as_deref() {
                    Some(json) => json,
                    None => cached_req_json.insert(serialize_dispatch_payload(&req.clone().scrubbed())?),
                };
                let resp_json = match cached_resp_json.as_deref() {
                    Some(json) => json,
                    None => cached_resp_json.insert(serialize_dispatch_payload(&current)?),
                };
                let hook_res = match handle.call_dispatcher("rest_response_hook", req_json, Some(resp_json)) {
                    Ok(opt) => opt,
                    Err(err) => {
                        let msg = err.to_string();
                        self.bridge.log_plugin(&plugin_id, "error", &msg);
                        if let Some(p) = self.plugins.lock().get_mut(&plugin_id) {
                            p.last_error = Some(msg);
                        }
                        continue;
                    }
                };
                if let Some(raw) = hook_res {
                    if let Ok(next) = serde_json::from_str::<RestResponse>(raw.trim()) {
                        current = next.scrubbed();
                        cached_resp_json = None;
                    }
                }
            }
        }
        Ok(current)
    }

    pub fn dispatch_ui_event(
        &self,
        plugin_id: &str,
        handler_id: u32,
        event: &UiEvent,
    ) -> Result<(), RuntimeError> {
        let handle = {
            let plugins = self.plugins.lock();
            let plugin = plugins
                .get(plugin_id)
                .ok_or_else(|| RuntimeError::PluginNotFound(plugin_id.to_owned()))?;
            plugin.as_ref_handle()
        };
        let h = handler_id.to_string();
        let ev_json = serde_json::to_string(event)?;
        let _click = account::ClickPass::new(plugin_id, event);
        let _ = handle.call_dispatcher("ui_event", &h, Some(&ev_json))?;
        Ok(())
    }

    pub fn notify_setting_change(
        &self,
        plugin_id: &str,
        key: &str,
        value_json: &str,
    ) -> Result<(), RuntimeError> {
        let handle = {
            let plugins = self.plugins.lock();
            let plugin = plugins
                .get(plugin_id)
                .ok_or_else(|| RuntimeError::PluginNotFound(plugin_id.to_owned()))?;
            plugin.as_ref_handle()
        };
        let _ = handle.call_dispatcher("setting_change", key, Some(value_json))?;
        Ok(())
    }

    pub fn plugin_statuses(&self) -> Vec<PluginRuntimeStatus> {
        let mut statuses: Vec<_> = self
            .plugins
            .lock()
            .values()
            .map(|p| {
                let status = PluginRuntimeStatus {
                    id: p.manifest.id.clone(),
                    builtin: p.manifest.builtin,
                    memory_used_bytes: 0,
                    memory_limit_bytes: p.memory_limit,
                    reload_count: p.reload_count,
                    last_error: p.last_error.clone(),
                };
                (status, p.runtime.clone())
            })
            .collect();
        // This waits until the plugin is not running.
        for (status, runtime) in &mut statuses {
            if let Some(runtime) = runtime {
                status.memory_used_bytes = runtime.memory_usage().memory_used_size.max(0) as usize;
            }
        }
        statuses.into_iter().map(|(status, _)| status).collect()
    }

    pub fn loaded_plugin_ids(&self) -> Vec<String> {
        self.plugins.lock().keys().cloned().collect()
    }

    fn build_staging_plugin(
        &self,
        manifest: &PluginManifest,
        broker: &PermissionBroker,
        source: &str,
        filename: &str,
    ) -> Result<LoadedJsPlugin, RuntimeError> {
        let js_source = if is_typescript_filename(filename) {
            strip_typescript(source, filename)?
        } else {
            source.to_owned()
        };

        let (runtime_opt, context, watchdog, memory_limit) = {
            let mem_limit = if manifest.builtin {
                0
            } else {
                self.config.third_party_memory_limit_bytes
            };
            let memory = PluginMemory::new(mem_limit);
            let rt = Runtime::new_with_alloc(memory.allocator())
                .map_err(|e| RuntimeError::QuickJs(e.to_string()))?;
            rt.set_max_stack_size(self.config.max_stack_size_bytes);
            rt.set_loader(self.virtual_modules.clone(), self.virtual_modules.clone());
            let wd = WatchdogState::new(memory);
            let wd_clone = wd.clone();
            rt.set_interrupt_handler(Some(Box::new(move || wd_clone.should_interrupt())));
            rt.set_host_promise_rejection_tracker(Some(Box::new(promises::track_rejection)));
            let ctx = Context::full(&rt).map_err(|e| RuntimeError::QuickJs(e.to_string()))?;
            (Some(rt), ctx, wd, mem_limit)
        };

        let plugin_ref_slot = Arc::new(Mutex::new(None));
        let host_state = Arc::new(PluginHostState::new(
            manifest.id.clone(),
            broker.clone(),
            self.bridge.clone(),
            self.slots.clone(),
            self.commands.clone(),
            self.rpc.clone(),
            self.external_fetch.clone(),
            true,
            timers::PluginTimers::new(self.timer_alarm.clone()),
            promises::PluginPromises::new(self.timer_alarm.clone()),
            outgoing::MessageListeners::new(self.messages_out_of_reach.clone()),
            Arc::downgrade(&plugin_ref_slot),
            self.svg_quotas.clone(),
            self.gateway_index.clone(),
        ));
        let timeout_ms = self.config.load_timeout_ms;

        let (has_gateway_hook, has_rest_request_hook, has_rest_response_hook) =
            context.with(|ctx| -> Result<(bool, bool, bool), RuntimeError> {
            let _deadline = watchdog.arm(timeout_ms);
            install_host_globals(&ctx, host_state.clone())?;
            install_bootstrap_js(&ctx, &watchdog, memory_limit, timeout_ms)?;

            let is_esm = looks_like_esm(&js_source);
            if is_esm {
                let declared = Module::declare(ctx.clone(), filename, js_source.clone())
                    .map_err(|e| map_qjs_error(ctx.clone(), e, &watchdog, memory_limit, timeout_ms))?;
                let (module, promise) = declared
                    .eval()
                    .map_err(|e| map_qjs_error(ctx.clone(), e, &watchdog, memory_limit, timeout_ms))?;
                promise
                    .finish::<()>()
                    .map_err(|e| map_qjs_error(ctx.clone(), e, &watchdog, memory_limit, timeout_ms))?;
                let ns = module
                    .namespace()
                    .map_err(|e| map_qjs_error(ctx.clone(), e, &watchdog, memory_limit, timeout_ms))?;
                let globals = ctx.globals();
                if let Ok(default_val) = ns.get::<_, Value>("default") {
                    if !default_val.is_undefined() && !default_val.is_null() {
                        globals
                            .set("__sunrise_plugin", default_val)
                            .map_err(|e| map_qjs_error(ctx.clone(), e, &watchdog, memory_limit, timeout_ms))?;
                    }
                }
            } else {
                let val: Value = ctx
                    .eval(js_source.clone())
                    .map_err(|e| map_qjs_error(ctx.clone(), e, &watchdog, memory_limit, timeout_ms))?;
                let globals = ctx.globals();
                let already: Value = globals
                    .get("__sunrise_plugin")
                    .unwrap_or_else(|_| Value::new_undefined(ctx.clone()));
                if (already.is_undefined() || already.is_null()) && val.is_object() {
                    globals
                        .set("__sunrise_plugin", val)
                        .map_err(|e| map_qjs_error(ctx.clone(), e, &watchdog, memory_limit, timeout_ms))?;
                }
            }

            let globals = ctx.globals();
            let start_fn: Function = globals
                .get("__sunrise_start_plugin")
                .map_err(|e| map_qjs_error(ctx.clone(), e, &watchdog, memory_limit, timeout_ms))?;
            start_fn
                .call::<_, ()>(())
                .map_err(|e| map_qjs_error(ctx.clone(), e, &watchdog, memory_limit, timeout_ms))?;
            promises::run_jobs(&ctx, &watchdog);

            // Probe static plugin hooks once after start() completes. Dynamic handler
            // registration after start() must use ctx.gateway.on / ctx.rest.onRequest /
            // ctx.rest.onResponse.
            let probe_hook = |plugin_obj: &Object<'_>, name: &str| -> bool {
                plugin_obj
                    .get::<_, Value>(name)
                    .map(|val| val.is_function())
                    .unwrap_or(false)
            };
            let hooks = globals
                .get::<_, Value>("__sunrise_plugin")
                .ok()
                .and_then(|val| val.into_object())
                .map(|plugin_obj| {
                    (
                        probe_hook(&plugin_obj, "onGatewayEvent"),
                        probe_hook(&plugin_obj, "onRestRequest"),
                        probe_hook(&plugin_obj, "onRestResponse"),
                    )
                })
                .unwrap_or((false, false, false));
            Ok(hooks)
        })?;

        Ok(LoadedJsPlugin {
            manifest: manifest.clone(),
            broker: broker.clone(),
            runtime: runtime_opt,
            context: Arc::new(context),
            watchdog,
            host_state,
            memory_limit,
            timeout_ms: self.config.watchdog_timeout_ms,
            plugin_ref_slot,
            has_gateway_hook,
            has_rest_request_hook,
            has_rest_response_hook,
            last_error: None,
            reload_count: 0,
        })
    }
}

fn serialize_dispatch_payload<T: serde::Serialize>(val: &T) -> Result<String, RuntimeError> {
    #[cfg(test)]
    dispatch_metrics::record_serialize();
    Ok(serde_json::to_string(val)?)
}

fn looks_like_esm(source: &str) -> bool {
    for line in source.lines() {
        let t = line.trim_start();
        if t.is_empty() {
            continue;
        }
        if t.starts_with("import ")
            || t.starts_with("import{")
            || t.starts_with("import*")
            || t.starts_with("import\"")
            || t.starts_with("import'")
            || t.starts_with("export default ")
            || t.starts_with("export const ")
            || t.starts_with("export function ")
            || t.starts_with("export {")
            || t.starts_with("export{")
        {
            return true;
        }
    }
    source.contains(";export{")
        || source.contains("}export{")
        || source.contains(";export default ")
        || source.contains("}export default ")
}

fn map_qjs_error<'js>(
    ctx: Ctx<'js>,
    err: QjsError,
    watchdog: &WatchdogState,
    memory_limit: usize,
    timeout_ms: u64,
) -> RuntimeError {
    if let Some(problem) = watchdog.problem(timeout_ms) {
        return problem;
    }
    let caught = CaughtError::from_error(&ctx, err);
    let msg = match caught {
        CaughtError::Exception(ex) => ex.to_string(),
        CaughtError::Value(val) => format!("{val:?}"),
        CaughtError::Error(e) => e.to_string(),
    };
    let lower = msg.to_ascii_lowercase();
    if lower.contains("interrupted") {
        return RuntimeError::Timeout { timeout_ms };
    }
    if lower.contains("out of memory") && memory_limit > 0 {
        return RuntimeError::MemoryLimitExceeded {
            limit_bytes: memory_limit,
        };
    }
    RuntimeError::QuickJs(msg)
}

fn throw_js<'js>(ctx: &Ctx<'js>, err: RuntimeError) -> QjsError {
    Exception::throw_message(ctx, &err.to_string())
}

fn parse_snowflake(raw: &str) -> Result<Snowflake, RuntimeError> {
    raw.trim()
        .parse::<u64>()
        .map_err(|_| RuntimeError::InvalidArgument(format!("invalid snowflake id: '{raw}'")))
}

fn parse_gateway_outcome(raw: &str) -> GatewayInterceptOutcome {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "null" || trimmed == "undefined" || trimmed == "\"Pass\"" || trimmed == "Pass" {
        return GatewayInterceptOutcome::Pass;
    }
    if trimmed == "\"Drop\"" || trimmed == "Drop" || trimmed == "false" {
        return GatewayInterceptOutcome::Drop;
    }
    if let Ok(outcome) = serde_json::from_str::<GatewayInterceptOutcome>(trimmed) {
        return outcome;
    }
    if let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) {
        if let Some(ty) = val.get("type").and_then(serde_json::Value::as_str) {
            if ty.eq_ignore_ascii_case("drop") {
                return GatewayInterceptOutcome::Drop;
            }
            if ty.eq_ignore_ascii_case("mutate") {
                if let Some(json) = val.get("json").and_then(serde_json::Value::as_str) {
                    return GatewayInterceptOutcome::MutateJson(json.to_owned());
                }
            }
        }
    }
    GatewayInterceptOutcome::Pass
}

fn parse_notice_level(raw: &str) -> NoticeLevel {
    match raw.to_ascii_lowercase().as_str() {
        "success" => NoticeLevel::Success,
        "warning" | "warn" => NoticeLevel::Warning,
        "error" => NoticeLevel::Error,
        _ => NoticeLevel::Info,
    }
}

fn parse_layer_order(raw: Option<u8>) -> LayerOrder {
    match raw.unwrap_or(1) {
        0 => LayerOrder::Theme,
        2 => LayerOrder::User,
        _ => LayerOrder::Plugin,
    }
}

fn build_basic_stylesheet(id: &str, source: &str, layer: LayerOrder) -> sunrise_abi::CompiledStylesheet {
    let mut sheet = sunrise_css::compile_stylesheet_with_options(
        source,
        &sunrise_css::CompileOptions {
            id,
            default_layer: layer,
            load_fonts: false,
            ..sunrise_css::CompileOptions::default()
        },
    );
    for line in source.lines() {
        let trimmed = line.trim().trim_end_matches(';');
        if let Some(rest) = trimmed.strip_prefix("--") {
            if let Some((k, v)) = rest.split_once(':') {
                sheet
                    .tokens
                    .entry(format!("--{}", k.trim()))
                    .or_insert_with(|| v.trim().to_owned());
            }
        }
    }
    sheet
}

fn install_bootstrap_js<'js>(
    ctx: &Ctx<'js>,
    watchdog: &WatchdogState,
    memory_limit: usize,
    timeout_ms: u64,
) -> Result<(), RuntimeError> {
    let script = r#"
globalThis.__sunrise_gw_listeners = Object.create(null);
globalThis.__sunrise_rest_req_listeners = Object.create(null);
globalThis.__sunrise_rest_resp_listeners = Object.create(null);
globalThis.__sunrise_ui_handlers = Object.create(null);
globalThis.__sunrise_cmd_handlers = Object.create(null);
globalThis.__sunrise_cleanup = null;
globalThis.__sunrise_plugin = null;

globalThis.__sunrise_register = function(def) {
    globalThis.__sunrise_plugin = def;
};

globalThis.__sunrise_start_plugin = function() {
    var p = globalThis.__sunrise_plugin;
    if (!p || typeof p !== "object") return;
    var isSdkPlugin = Array.isArray(p.authors) && Array.isArray(p.subscribedEvents) && Array.isArray(p.permissions);
    if (!isSdkPlugin && p.managedStyle && typeof p.managedStyle === "string" && __sunrise_host.capabilities().indexOf("styles:write") !== -1) {
        __sunrise_host.styles.add((p.id || p.name || __sunrise_host.pluginId) + ":managed", p.managedStyle, 1);
    }
    if (p.settings && p.settings.def && __sunrise_host.settings && typeof __sunrise_host.settings.registerSchema === "function") {
        var schemaDefs = Object.keys(p.settings.def).map(function(k) {
            var d = p.settings.def[k] || {};
            var t = d.type;
            var optType = t === 0 ? "Boolean" : t === 1 ? "String" : t === 2 ? "Number" : t === 3 ? "Integer" : t === 4 ? "Select" : t === 5 ? "Slider" : t === 6 ? "Component" : t === 7 ? "Custom" : t === 8 ? "Color" : t === 9 ? "Keybind" : t === 10 ? "Secret" : t === 11 ? "Button" : "String";
            var choices = Array.isArray(d.options) ? d.options.map(function(o) { return { label: String(o.label), value: String(o.value) }; }) : [];
            return {
                key: k,
                label: String(d.title || k),
                description: String(d.description || ""),
                option_type: optType,
                default_json: JSON.stringify(d.default !== undefined ? d.default : (t === 0 ? false : (t === 2 || t === 5 ? (d.min || 0) : ""))),
                choices: choices,
                min: d.min !== undefined ? Number(d.min) : null,
                max: d.max !== undefined ? Number(d.max) : null,
                step: d.step !== undefined ? Number(d.step) : null,
                restart_needed: Boolean(d.restartNeeded)
            };
        });
        try { __sunrise_host.settings.registerSchema(JSON.stringify(schemaDefs)); } catch (_) {}
    }
    var ctx = {
        pluginId: __sunrise_host.pluginId,
        host: __sunrise_host,
        gateway: __sunrise_host.gateway,
        rest: __sunrise_host.rest,
        net: __sunrise_host.net,
        store: __sunrise_host.store,
        meta: __sunrise_host.meta,
        slots: __sunrise_host.slots,
        gui: __sunrise_host.gui,
        styles: __sunrise_host.styles,
        storage: __sunrise_host.storage,
        secrets: __sunrise_host.secrets,
        commands: __sunrise_host.commands,
        keybinds: __sunrise_host.keybinds,
        chat: __sunrise_host.chat,
        account: __sunrise_host.account,
        media: __sunrise_host.media,
        messages: __sunrise_host.messages,
        timers: __sunrise_host.timers,
        voice: __sunrise_host.voice,
        rpc: __sunrise_host.rpc,
        media: __sunrise_host.media,
        notices: __sunrise_host.notices,
        settings: __sunrise_host.settings,
        fetch: __sunrise_host.fetch,
        log: __sunrise_host.log
    };
    if (typeof p.start === "function") {
        var c = isSdkPlugin ? p.start() : p.start(ctx);
        if (typeof c === "function") globalThis.__sunrise_cleanup = c;
    } else if (typeof p.onStart === "function") {
        var c2 = isSdkPlugin ? p.onStart() : p.onStart(ctx);
        if (typeof c2 === "function") globalThis.__sunrise_cleanup = c2;
    }
};

globalThis.__sunrise_stop_plugin = function() {
    if (typeof globalThis.__sunrise_cleanup === "function") {
        try { globalThis.__sunrise_cleanup(); } catch (_) {}
        globalThis.__sunrise_cleanup = null;
    }
    var p = globalThis.__sunrise_plugin;
    if (p) {
        if (typeof p.stop === "function") { try { p.stop(); } catch (_) {} }
        if (typeof p.onStop === "function") { try { p.onStop(); } catch (_) {} }
    }
};

globalThis.__sunrise_dispatch = function(tag, a, b) {
    if (tag === "gateway_listener") {
        var fn = globalThis.__sunrise_gw_listeners[a];
        if (!fn) return null;
        var out = fn(b);
        return out === undefined ? null : (typeof out === "string" ? out : JSON.stringify(out));
    }
    if (tag === "gateway_hook") {
        var p = globalThis.__sunrise_plugin;
        if (!p || typeof p.onGatewayEvent !== "function") return null;
        var out2 = p.onGatewayEvent(JSON.parse(a));
        return out2 === undefined ? null : (typeof out2 === "string" ? out2 : JSON.stringify(out2));
    }
    if (tag === "rest_request") {
        var fnr = globalThis.__sunrise_rest_req_listeners[a];
        if (!fnr) return null;
        var ro = fnr(b);
        if (ro === false) return "false";
        return ro === undefined ? null : (typeof ro === "string" ? ro : JSON.stringify(ro));
    }
    if (tag === "rest_request_hook") {
        var pr = globalThis.__sunrise_plugin;
        if (!pr || typeof pr.onRestRequest !== "function") return null;
        var ro2 = pr.onRestRequest(JSON.parse(a));
        if (ro2 === false) return "false";
        return ro2 === undefined ? null : (typeof ro2 === "string" ? ro2 : JSON.stringify(ro2));
    }
    if (tag === "rest_response") {
        var env = JSON.parse(a);
        var fnp = globalThis.__sunrise_rest_resp_listeners[String(env.id)];
        if (!fnp) return null;
        var rp = fnp(env.req, env.resp);
        return rp === undefined ? null : (typeof rp === "string" ? rp : JSON.stringify(rp));
    }
    if (tag === "rest_response_hook") {
        var pp = globalThis.__sunrise_plugin;
        if (!pp || typeof pp.onRestResponse !== "function") return null;
        var rp2 = pp.onRestResponse(JSON.parse(a), JSON.parse(b));
        return rp2 === undefined ? null : (typeof rp2 === "string" ? rp2 : JSON.stringify(rp2));
    }
    if (tag === "ui_event") {
        var uh = globalThis.__sunrise_ui_handlers[a];
        if (typeof uh === "function") { uh(b); return null; }
        var pu = globalThis.__sunrise_plugin;
        if (pu && typeof pu.onUiEvent === "function") { pu.onUiEvent(Number(a), JSON.parse(b)); }
        return null;
    }
    if (tag === "command") {
        var inv = JSON.parse(a);
        var ch = globalThis.__sunrise_cmd_handlers[inv.command_name];
        if (typeof ch === "function") {
            var cr = ch(a);
            return typeof cr === "string" ? cr : JSON.stringify(cr);
        }
        var pc = globalThis.__sunrise_plugin;
        if (pc && typeof pc.onCommand === "function") {
            var cr2 = pc.onCommand(inv);
            return typeof cr2 === "string" ? cr2 : JSON.stringify(cr2);
        }
        return JSON.stringify({ ok: false, reply_text: "no handler", send_content: null });
    }
    if (tag === "setting_change") {
        var ps = globalThis.__sunrise_plugin;
        var parsedVal = b;
        try { parsedVal = JSON.parse(b); } catch (_) {}
        if (ps && typeof ps.onSettingChange === "function") { ps.onSettingChange(a, parsedVal); }
        return null;
    }
    if (tag === "shows_activity") {
        var la = globalThis.__sunrise_activity_listeners;
        for (var id in la) la[id](JSON.parse(a));
        return null;
    }
    return null;
};
"#;
    ctx.eval::<(), _>(script)
        .map_err(|e| map_qjs_error(ctx.clone(), e, watchdog, memory_limit, timeout_ms))
}

fn install_host_globals<'js>(ctx: &Ctx<'js>, state: Arc<PluginHostState>) -> Result<(), RuntimeError> {
    let host = Object::new(ctx.clone()).map_err(|e| RuntimeError::QuickJs(e.to_string()))?;
    host.set("pluginId", state.plugin_id.clone())
        .map_err(|e| RuntimeError::QuickJs(e.to_string()))?;

    {
        let st = state.clone();
        let f = Function::new(ctx.clone(), move || st.broker.capabilities())
            .map_err(|e| RuntimeError::QuickJs(e.to_string()))?;
        host.set("capabilities", f)
            .map_err(|e| RuntimeError::QuickJs(e.to_string()))?;
    }

    {
        let st = state.clone();
        let f = Function::new(ctx.clone(), move |level: String, message: String| {
            st.bridge.log_plugin(&st.plugin_id, &level, &message);
        })
        .map_err(|e| RuntimeError::QuickJs(e.to_string()))?;
        host.set("log", f)
            .map_err(|e| RuntimeError::QuickJs(e.to_string()))?;
    }

    promises::prepare(ctx)
        .and_then(|()| fetch::add_to(ctx, &host, state.clone()))
        .map_err(|e| RuntimeError::QuickJs(e.to_string()))?;

    let gateway = Object::new(ctx.clone()).map_err(|e| RuntimeError::QuickJs(e.to_string()))?;
    {
        let st = state.clone();
        let f = Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, event_name: String, cb: Function<'js>| -> rquickjs::Result<u32> {
                st.broker
                    .require(PluginPermission::GATEWAY_LISTEN, "gateway.on")
                    .map_err(|e| throw_js(&ctx, e))?;
                let id = st.record_gateway_listener(event_name);
                let map: Object = ctx.globals().get("__sunrise_gw_listeners")?;
                map.set(id.to_string(), cb)?;
                Ok(id)
            },
        )
        .map_err(|e| RuntimeError::QuickJs(e.to_string()))?;
        gateway
            .set("on", f)
            .map_err(|e| RuntimeError::QuickJs(e.to_string()))?;
    }
    {
        let st = state.clone();
        let f = Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: u32| -> rquickjs::Result<bool> {
            let removed = st.remove_gateway_listener(id);
            if let Ok(map) = ctx.globals().get::<_, Object>("__sunrise_gw_listeners") {
                let _ = map.remove(id.to_string());
            }
            Ok(removed)
        })
        .map_err(|e| RuntimeError::QuickJs(e.to_string()))?;
        gateway
            .set("off", f)
            .map_err(|e| RuntimeError::QuickJs(e.to_string()))?;
    }
    {
        let st = state.clone();
        let f = Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, event_name: String, payload_json: String| -> rquickjs::Result<()> {
                st.broker
                    .require(PluginPermission::GATEWAY_REPLAY, "gateway.replay")
                    .map_err(|e| throw_js(&ctx, e))?;
                st.bridge
                    .enqueue_synthetic_dispatch(sunrise_abi::SyntheticReplayRequest {
                        event_name,
                        payload_json,
                        source_plugin: st.plugin_id.clone(),
                    })
                    .map_err(|e| throw_js(&ctx, e.into()))
            },
        )
        .map_err(|e| RuntimeError::QuickJs(e.to_string()))?;
        gateway
            .set("replay", f)
            .map_err(|e| RuntimeError::QuickJs(e.to_string()))?;
    }
    host.set("gateway", gateway)
        .map_err(|e| RuntimeError::QuickJs(e.to_string()))?;

    let rest = Object::new(ctx.clone()).map_err(|e| RuntimeError::QuickJs(e.to_string()))?;
    {
        let st = state.clone();
        let f = Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, cb: Function<'js>| -> rquickjs::Result<u32> {
                st.broker
                    .require(PluginPermission::REST_INTERCEPT, "rest.onRequest")
                    .map_err(|e| throw_js(&ctx, e))?;
                let id = st.alloc_listener_id();
                st.rest_req_listeners.lock().push(id);
                let map: Object = ctx.globals().get("__sunrise_rest_req_listeners")?;
                map.set(id.to_string(), cb)?;
                Ok(id)
            },
        )
        .map_err(|e| RuntimeError::QuickJs(e.to_string()))?;
        rest.set("onRequest", f)
            .map_err(|e| RuntimeError::QuickJs(e.to_string()))?;
    }
    {
        let st = state.clone();
        let f = Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, cb: Function<'js>| -> rquickjs::Result<u32> {
                st.broker
                    .require(PluginPermission::REST_INTERCEPT, "rest.onResponse")
                    .map_err(|e| throw_js(&ctx, e))?;
                let id = st.alloc_listener_id();
                st.rest_resp_listeners.lock().push(id);
                let map: Object = ctx.globals().get("__sunrise_rest_resp_listeners")?;
                map.set(id.to_string(), cb)?;
                Ok(id)
            },
        )
        .map_err(|e| RuntimeError::QuickJs(e.to_string()))?;
        rest.set("onResponse", f)
            .map_err(|e| RuntimeError::QuickJs(e.to_string()))?;
    }
    {
        const MAX_REST_REQUESTS: usize = 8;
        let st = state.clone();
        let running = Arc::new(());
        let f = Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>,
                  method_str: String,
                  path: String,
                  headers_json: rquickjs::function::Opt<Value<'js>>,
                  body: rquickjs::function::Opt<Value<'js>>|
                  -> rquickjs::Result<rquickjs::Promise<'js>> {
                let headers_raw = opt_null_string(headers_json)?;
                let body = opt_null_string(body)?;
                let id = st.alloc_listener_id();
                let promise = promises::PluginPromises::start(&ctx, id)?;
                let checked = (|| -> Result<RestRequest, String> {
                    let method = HttpMethod::parse(&method_str)
                        .ok_or_else(|| format!("invalid http method: {method_str}"))?;
                    let headers: BTreeMap<String, String> = match headers_raw {
                        Some(raw) if !raw.trim().is_empty() => {
                            serde_json::from_str(&raw).map_err(|e| e.to_string())?
                        }
                        _ => BTreeMap::new(),
                    };
                    let req = RestRequest {
                        method,
                        path,
                        headers,
                        body,
                    };
                    let checked = st
                        .broker
                        .check_rest_request(&req)
                        .map_err(|e| e.to_string())?;
                    if Arc::strong_count(&running) > MAX_REST_REQUESTS {
                        return Err(format!(
                            "a plugin can have {MAX_REST_REQUESTS} rest requests at a time"
                        ));
                    }
                    Ok(checked)
                })();
                match checked {
                    Ok(checked) => {
                        let (promises, running) = (st.promises.clone(), running.clone());
                        st.bridge.dispatch_rest_async(
                            &st.plugin_id,
                            checked,
                            Box::new(move |outcome| {
                                drop(running);
                                let answer = match outcome {
                                    Ok(resp) => serde_json::to_string(&resp.scrubbed())
                                        .map_err(|e| e.to_string()),
                                    Err(err) => Err(err.to_string()),
                                };
                                promises.answer(id, answer);
                            }),
                        );
                    }
                    Err(why) => {
                        st.promises.answer(id, Err(why));
                    }
                }
                Ok(promise)
            },
        )
        .map_err(|e| RuntimeError::QuickJs(e.to_string()))?;
        rest.set("send", f)
            .map_err(|e| RuntimeError::QuickJs(e.to_string()))?;
    }
    host.set("rest", rest)
        .map_err(|e| RuntimeError::QuickJs(e.to_string()))?;

    let net = build_net_object(ctx, state.clone())?;
    host.set("net", net)
        .map_err(|e| RuntimeError::QuickJs(e.to_string()))?;

    let store = build_store_object(ctx, state.clone())?;
    host.set("store", store)
        .map_err(|e| RuntimeError::QuickJs(e.to_string()))?;

    let meta = build_meta_object(ctx, state.clone())?;
    host.set("meta", meta)
        .map_err(|e| RuntimeError::QuickJs(e.to_string()))?;

    let slots = build_slots_object(ctx, state.clone())?;
    host.set("slots", slots)
        .map_err(|e| RuntimeError::QuickJs(e.to_string()))?;

    let gui = build_gui_object(ctx, state.clone())?;
    if let Ok(open_fn) = gui.get::<_, Function>("openModal") {
        host.set("guiOpenModal", open_fn)
            .map_err(|e| RuntimeError::QuickJs(e.to_string()))?;
    }
    if let Ok(close_fn) = gui.get::<_, Function>("closeModal") {
        host.set("guiCloseModal", close_fn)
            .map_err(|e| RuntimeError::QuickJs(e.to_string()))?;
    }
    decorate::add_to(ctx, &gui, state.clone())?;
    title_bar::add_to(ctx, &gui, state.clone())?;
    host.set("gui", gui)
        .map_err(|e| RuntimeError::QuickJs(e.to_string()))?;

    let styles = build_styles_object(ctx, state.clone())?;
    host.set("styles", styles)
        .map_err(|e| RuntimeError::QuickJs(e.to_string()))?;

    let storage = build_storage_object(ctx, state.clone())?;
    host.set("storage", storage)
        .map_err(|e| RuntimeError::QuickJs(e.to_string()))?;

    let secrets = build_secrets_object(ctx, state.clone())?;
    host.set("secrets", secrets)
        .map_err(|e| RuntimeError::QuickJs(e.to_string()))?;

    let commands = build_commands_object(ctx, state.clone())?;
    host.set("commands", commands)
        .map_err(|e| RuntimeError::QuickJs(e.to_string()))?;

    let keybinds = build_keybinds_object(ctx, state.clone())?;
    host.set("keybinds", keybinds)
        .map_err(|e| RuntimeError::QuickJs(e.to_string()))?;

    let chat = build_chat_object(ctx, state.clone())?;
    host.set("chat", chat)
        .map_err(|e| RuntimeError::QuickJs(e.to_string()))?;

    let messages = Object::new(ctx.clone()).map_err(|e| RuntimeError::QuickJs(e.to_string()))?;
    outgoing::add_to(ctx, &messages, state.clone())?;
    loaded::add_to(ctx, &messages, state.clone())?;
    for (name, part) in [
        ("account", account::build(ctx, state.clone())?),
        ("media", media::build(ctx, state.clone())?),
        ("messages", messages),
        ("timers", timers::build(ctx, state.clone())?),
        ("voice", voice::build(ctx, state.clone())?),
    ] {
        host.set(name, part)
            .map_err(|e| RuntimeError::QuickJs(e.to_string()))?;
    }

    let rpc = build_rpc_object(ctx, state.clone())?;
    host.set("rpc", rpc)
        .map_err(|e| RuntimeError::QuickJs(e.to_string()))?;

    let notices = Object::new(ctx.clone()).map_err(|e| RuntimeError::QuickJs(e.to_string()))?;
    {
        let st = state.clone();
        let f = Function::new(
            ctx.clone(),
            move |level: String, message: String, duration_ms: rquickjs::function::Opt<Value<'js>>| {
                st.bridge.show_notice(NoticeRequest {
                    plugin_id: st.plugin_id.clone(),
                    level: parse_notice_level(&level),
                    message,
                    duration_ms: opt_null_u32(duration_ms).unwrap_or(4000),
                });
            },
        )
        .map_err(|e| RuntimeError::QuickJs(e.to_string()))?;
        notices
            .set("show", f)
            .map_err(|e| RuntimeError::QuickJs(e.to_string()))?;
    }
    host.set("notices", notices)
        .map_err(|e| RuntimeError::QuickJs(e.to_string()))?;

    let settings = build_settings_object(ctx, state)?;
    host.set("settings", settings)
        .map_err(|e| RuntimeError::QuickJs(e.to_string()))?;

    ctx.globals()
        .set("__sunrise_host", host)
        .map_err(|e| RuntimeError::QuickJs(e.to_string()))?;
    Ok(())
}

fn build_settings_object<'js>(
    ctx: &Ctx<'js>,
    state: Arc<PluginHostState>,
) -> Result<Object<'js>, RuntimeError> {
    let settings = Object::new(ctx.clone()).map_err(|e| RuntimeError::QuickJs(e.to_string()))?;
    let make_err = |e: QjsError| RuntimeError::QuickJs(e.to_string());

    settings
        .set(
            "registerSchema",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, defs_json: String| -> rquickjs::Result<()> {
                let defs: Vec<PluginSettingDef> = serde_json::from_str(&defs_json)
                    .map_err(|e| throw_js(&ctx, e.into()))?;
                if state.is_staging() {
                    state.pending.lock().settings_schemas = Some(defs);
                    Ok(())
                } else {
                    state.bridge
                        .register_settings_schema(&state.plugin_id, defs)
                        .map_err(|e| throw_js(&ctx, e.into()))
                }
            })
            .map_err(make_err)?,
        )
        .map_err(make_err)?;

    Ok(settings)
}

fn build_store_object<'js>(ctx: &Ctx<'js>, state: Arc<PluginHostState>) -> Result<Object<'js>, RuntimeError> {
    let store = Object::new(ctx.clone()).map_err(|e| RuntimeError::QuickJs(e.to_string()))?;
    let make_err = |e: QjsError| RuntimeError::QuickJs(e.to_string());

    let st = state.clone();
    store
        .set(
            "currentUserId",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>| -> rquickjs::Result<Option<String>> {
                st.broker
                    .require(PluginPermission::STORE_READ, "store.currentUserId")
                    .map_err(|e| throw_js(&ctx, e))?;
                Ok(st.bridge.current_user_id().map(|id| id.to_string()))
            })
            .map_err(make_err)?,
        )
        .map_err(make_err)?;

    let st = state.clone();
    store
        .set(
            "getUser",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: String| -> rquickjs::Result<Option<String>> {
                st.broker
                    .require(PluginPermission::STORE_READ, "store.getUser")
                    .map_err(|e| throw_js(&ctx, e))?;
                let sf = parse_snowflake(&id).map_err(|e| throw_js(&ctx, e))?;
                st.bridge
                    .get_user(sf)
                    .map(|v| to_exact_json(&v))
                    .transpose()
                    .map_err(|e| throw_js(&ctx, e.into()))
            })
            .map_err(make_err)?,
        )
        .map_err(make_err)?;

    let st = state.clone();
    store
        .set(
            "getGuild",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: String| -> rquickjs::Result<Option<String>> {
                st.broker
                    .require(PluginPermission::STORE_READ, "store.getGuild")
                    .map_err(|e| throw_js(&ctx, e))?;
                let sf = parse_snowflake(&id).map_err(|e| throw_js(&ctx, e))?;
                st.bridge
                    .get_guild(sf)
                    .map(|v| to_exact_json(&v))
                    .transpose()
                    .map_err(|e| throw_js(&ctx, e.into()))
            })
            .map_err(make_err)?,
        )
        .map_err(make_err)?;

    let st = state.clone();
    store
        .set(
            "getChannel",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: String| -> rquickjs::Result<Option<String>> {
                st.broker
                    .require(PluginPermission::STORE_READ, "store.getChannel")
                    .map_err(|e| throw_js(&ctx, e))?;
                let sf = parse_snowflake(&id).map_err(|e| throw_js(&ctx, e))?;
                st.bridge
                    .get_channel(sf)
                    .map(|v| to_exact_json(&v))
                    .transpose()
                    .map_err(|e| throw_js(&ctx, e.into()))
            })
            .map_err(make_err)?,
        )
        .map_err(make_err)?;

    let st = state.clone();
    store
        .set(
            "getMember",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, guild_id: String, user_id: String| -> rquickjs::Result<Option<String>> {
                    st.broker
                        .require(PluginPermission::STORE_READ, "store.getMember")
                        .map_err(|e| throw_js(&ctx, e))?;
                    let g = parse_snowflake(&guild_id).map_err(|e| throw_js(&ctx, e))?;
                    let u = parse_snowflake(&user_id).map_err(|e| throw_js(&ctx, e))?;
                    st.bridge
                        .get_member(g, u)
                        .map(|v| to_exact_json(&v))
                        .transpose()
                        .map_err(|e| throw_js(&ctx, e.into()))
                },
            )
            .map_err(make_err)?,
        )
        .map_err(make_err)?;

    let st = state.clone();
    store
        .set(
            "getMessage",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: String| -> rquickjs::Result<Option<String>> {
                st.broker
                    .require(PluginPermission::STORE_READ, "store.getMessage")
                    .map_err(|e| throw_js(&ctx, e))?;
                let sf = parse_snowflake(&id).map_err(|e| throw_js(&ctx, e))?;
                st.bridge
                    .get_message(sf)
                    .map(|v| to_exact_json(&v))
                    .transpose()
                    .map_err(|e| throw_js(&ctx, e.into()))
            })
            .map_err(make_err)?,
        )
        .map_err(make_err)?;

    let st = state.clone();
    store
        .set(
            "getVoiceState",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, user_id: String| -> rquickjs::Result<Option<String>> {
                st.broker
                    .require(PluginPermission::STORE_READ, "store.getVoiceState")
                    .map_err(|e| throw_js(&ctx, e))?;
                let sf = parse_snowflake(&user_id).map_err(|e| throw_js(&ctx, e))?;
                st.bridge
                    .get_voice_state(sf)
                    .map(|v| to_exact_json(&v))
                    .transpose()
                    .map_err(|e| throw_js(&ctx, e.into()))
            })
            .map_err(make_err)?,
        )
        .map_err(make_err)?;

    let st = state.clone();
    store
        .set(
            "currentCall",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>| -> rquickjs::Result<Option<String>> {
                st.broker
                    .require(PluginPermission::STORE_READ, "store.currentCall")
                    .map_err(|e| throw_js(&ctx, e))?;
                Ok(st.bridge.current_call().map(|call| {
                    serde_json::json!({
                        "channel_id": call.channel_id.to_string(),
                        "guild_id": call.guild_id.map(|id| id.to_string()),
                        "since_ms": call.since_ms,
                    })
                    .to_string()
                }))
            })
            .map_err(make_err)?,
        )
        .map_err(make_err)?;

    let st = state.clone();
    store
        .set(
            "getPresence",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, user_id: String| -> rquickjs::Result<Option<String>> {
                st.broker
                    .require(PluginPermission::STORE_READ, "store.getPresence")
                    .map_err(|e| throw_js(&ctx, e))?;
                let sf = parse_snowflake(&user_id).map_err(|e| throw_js(&ctx, e))?;
                st.bridge
                    .get_presence(sf)
                    .map(|v| to_exact_json(&v))
                    .transpose()
                    .map_err(|e| throw_js(&ctx, e.into()))
            })
            .map_err(make_err)?,
        )
        .map_err(make_err)?;

    let st = state.clone();
    store
        .set(
            "getRelationships",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>| -> rquickjs::Result<String> {
                st.broker
                    .require(PluginPermission::STORE_READ, "store.getRelationships")
                    .map_err(|e| throw_js(&ctx, e))?;
                to_exact_json(&st.bridge.get_relationships())
                    .map_err(|e| throw_js(&ctx, e.into()))
            })
            .map_err(make_err)?,
        )
        .map_err(make_err)?;

    let st = state.clone();
    store
        .set(
            "isMessageDeleted",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: String| -> rquickjs::Result<bool> {
                st.broker
                    .require(PluginPermission::STORE_READ, "store.isMessageDeleted")
                    .map_err(|e| throw_js(&ctx, e))?;
                let sf = parse_snowflake(&id).map_err(|e| throw_js(&ctx, e))?;
                Ok(st.bridge.is_message_deleted(sf))
            })
            .map_err(make_err)?,
        )
        .map_err(make_err)?;

    let st = state.clone();
    store
        .set(
            "getMessageEdits",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: String| -> rquickjs::Result<String> {
                st.broker
                    .require(PluginPermission::STORE_READ, "store.getMessageEdits")
                    .map_err(|e| throw_js(&ctx, e))?;
                let sf = parse_snowflake(&id).map_err(|e| throw_js(&ctx, e))?;
                to_exact_json(&st.bridge.get_message_edits(sf))
                    .map_err(|e| throw_js(&ctx, e.into()))
            })
            .map_err(make_err)?,
        )
        .map_err(make_err)?;

    let st = state.clone();
    store
        .set(
            "getReadState",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, channel_id: String| -> rquickjs::Result<Option<String>> {
                st.broker
                    .require(PluginPermission::STORE_READ, "store.getReadState")
                    .map_err(|e| throw_js(&ctx, e))?;
                let sf = parse_snowflake(&channel_id).map_err(|e| throw_js(&ctx, e))?;
                st.bridge
                    .get_read_state(sf)
                    .map(|v| to_exact_json(&v))
                    .transpose()
                    .map_err(|e| throw_js(&ctx, e.into()))
            })
            .map_err(make_err)?,
        )
        .map_err(make_err)?;

    let st = state.clone();
    store
        .set(
            "getTyping",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, channel_id: String| -> rquickjs::Result<String> {
                st.broker
                    .require(PluginPermission::STORE_READ, "store.getTyping")
                    .map_err(|e| throw_js(&ctx, e))?;
                let sf = parse_snowflake(&channel_id).map_err(|e| throw_js(&ctx, e))?;
                to_exact_json(&st.bridge.get_typing(sf))
                    .map_err(|e| throw_js(&ctx, e.into()))
            })
            .map_err(make_err)?,
        )
        .map_err(make_err)?;

    presences::add_to(ctx, &store, state.clone())?;
    let st = state;
    store
        .set(
            "stats",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>| -> rquickjs::Result<String> {
                st.broker
                    .require(PluginPermission::STORE_READ, "store.stats")
                    .map_err(|e| throw_js(&ctx, e))?;
                to_exact_json(&st.bridge.stats()).map_err(|e| throw_js(&ctx, e.into()))
            })
            .map_err(make_err)?,
        )
        .map_err(make_err)?;

    Ok(store)
}

fn build_meta_object<'js>(ctx: &Ctx<'js>, state: Arc<PluginHostState>) -> Result<Object<'js>, RuntimeError> {
    let meta = Object::new(ctx.clone()).map_err(|e| RuntimeError::QuickJs(e.to_string()))?;
    let make_err = |e: QjsError| RuntimeError::QuickJs(e.to_string());

    let st = state.clone();
    meta.set(
        "get",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, scope: String, id: String, key: String| -> rquickjs::Result<Option<String>> {
                let sf = parse_snowflake(&id).map_err(|e| throw_js(&ctx, e))?;
                let eff_scope = enforce_caller_scope(&st.plugin_id, Some(&scope))
                    .map_err(|e| throw_js(&ctx, e))?;
                Ok(st.bridge.get_meta(eff_scope, sf, &key))
            },
        )
        .map_err(make_err)?,
    )
    .map_err(make_err)?;

    let st = state.clone();
    meta.set(
        "set",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, scope: String, id: String, key: String, value_json: String| -> rquickjs::Result<()> {
                let sf = parse_snowflake(&id).map_err(|e| throw_js(&ctx, e))?;
                let eff_scope = enforce_caller_scope(&st.plugin_id, Some(&scope))
                    .map_err(|e| throw_js(&ctx, e))?;
                st.bridge
                    .set_meta(eff_scope, sf, &key, &value_json)
                    .map_err(|e| throw_js(&ctx, e.into()))?;
                st.slots.meta_store().set_meta_json(eff_scope, sf, &key, &value_json);
                Ok(())
            },
        )
        .map_err(make_err)?,
    )
    .map_err(make_err)?;

    let st = state.clone();
    meta.set(
        "remove",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, scope: String, id: String, key: String| -> rquickjs::Result<()> {
                let sf = parse_snowflake(&id).map_err(|e| throw_js(&ctx, e))?;
                let eff_scope = enforce_caller_scope(&st.plugin_id, Some(&scope))
                    .map_err(|e| throw_js(&ctx, e))?;
                st.bridge
                    .remove_meta(eff_scope, sf, &key)
                    .map_err(|e| throw_js(&ctx, e.into()))?;
                st.slots.meta_store().remove_meta(eff_scope, sf, &key);
                Ok(())
            },
        )
        .map_err(make_err)?,
    )
    .map_err(make_err)?;

    let st = state.clone();
    meta.set(
        "snapshot",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, scope: String, id: String| -> rquickjs::Result<String> {
                let sf = parse_snowflake(&id).map_err(|e| throw_js(&ctx, e))?;
                let eff_scope = enforce_caller_scope(&st.plugin_id, Some(&scope))
                    .map_err(|e| throw_js(&ctx, e))?;
                serde_json::to_string(&st.bridge.snapshot_meta(eff_scope, sf))
                    .map_err(|e| throw_js(&ctx, e.into()))
            },
        )
        .map_err(make_err)?,
    )
    .map_err(make_err)?;

    let st = state;
    meta.set(
        "clear",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, scope: rquickjs::function::Opt<Value<'js>>| -> rquickjs::Result<()> {
                let requested = opt_null_string(scope)?;
                let eff_scope = enforce_caller_scope(&st.plugin_id, requested.as_deref())
                    .map_err(|e| throw_js(&ctx, e))?;
                st.slots.meta_store().clear_scope(eff_scope);
                Ok(())
            },
        )
        .map_err(make_err)?,
    )
    .map_err(make_err)?;

    Ok(meta)
}

fn build_slots_object<'js>(ctx: &Ctx<'js>, state: Arc<PluginHostState>) -> Result<Object<'js>, RuntimeError> {
    let slots = Object::new(ctx.clone()).map_err(|e| RuntimeError::QuickJs(e.to_string()))?;
    let make_err = |e: QjsError| RuntimeError::QuickJs(e.to_string());

    let st = state.clone();
    slots
        .set(
            "mount",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>,
                      slot_id: String,
                      target_id: String,
                      nodes_json: String,
                      intrinsic_json: rquickjs::function::Opt<Value<'js>>,
                      policy_str: rquickjs::function::Opt<Value<'js>>|
                      -> rquickjs::Result<()> {
                    st.broker
                        .require(PluginPermission::UI_SLOTS, "slots.mount")
                        .map_err(|e| throw_js(&ctx, e))?;
                    let sf = parse_snowflake(&target_id).map_err(|e| throw_js(&ctx, e))?;
                    let mut nodes: Vec<UiNode> = serde_json::from_str(&nodes_json)
                        .map_err(|e| throw_js(&ctx, e.into()))?;
                    sanitize_ui_nodes(&mut nodes, &st.plugin_id);
                    let root = nodes.first().map(|n| n.id);
                    let intrinsic_size: IntrinsicSize = match opt_null_string(intrinsic_json)? {
                        Some(raw) if !raw.trim().is_empty() && raw.trim() != "null" => {
                            serde_json::from_str(&raw).map_err(|e| throw_js(&ctx, e.into()))?
                        }
                        _ => IntrinsicSize::default(),
                    };
                    let scroll_policy = match opt_null_string(policy_str)?.as_deref() {
                        Some("AnchorBelow") | Some("anchor-below") => ScrollPolicy::AnchorBelow,
                        _ => ScrollPolicy::Reserve,
                    };
                    let batch = SlotCommitBatch {
                        plugin_id: st.plugin_id.clone(),
                        slot_id,
                        target_id: sf,
                        ops: vec![UiOp::ReplaceTree { root, nodes }],
                        intrinsic_size,
                        scroll_policy,
                    };
                    if st.is_staging() {
                        st.pending.lock().slot_batches.push(batch);
                        Ok(())
                    } else {
                        st.slots
                            .commit_ops(batch.clone())
                            .map_err(|e| throw_js(&ctx, e))?;
                        st.bridge
                            .commit_slot_batch(batch)
                            .map_err(|e| throw_js(&ctx, e.into()))
                    }
                },
            )
            .map_err(make_err)?,
        )
        .map_err(make_err)?;

    let st = state.clone();
    slots
        .set(
            "mountTemplate",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, template_json: String| -> rquickjs::Result<()> {
                st.broker
                    .require(PluginPermission::UI_SLOTS, "slots.mountTemplate")
                    .map_err(|e| throw_js(&ctx, e))?;
                let mut template: TemplateDef = serde_json::from_str(&template_json)
                    .map_err(|e| throw_js(&ctx, e.into()))?;
                template.plugin_id = st.plugin_id.clone();
                if st.is_staging() {
                    st.pending.lock().templates.push(template);
                    Ok(())
                } else {
                    st.slots
                        .mount_template(template.clone())
                        .map_err(|e| throw_js(&ctx, e))?;
                    st.bridge
                        .mount_template(template)
                        .map_err(|e| throw_js(&ctx, e.into()))
                }
            })
            .map_err(make_err)?,
        )
        .map_err(make_err)?;

    let st = state.clone();
    slots
        .set(
            "commit",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, batch_json: String| -> rquickjs::Result<()> {
                st.broker
                    .require(PluginPermission::UI_SLOTS, "slots.commit")
                    .map_err(|e| throw_js(&ctx, e))?;
                let mut batch: SlotCommitBatch = serde_json::from_str(&batch_json)
                    .map_err(|e| throw_js(&ctx, e.into()))?;
                batch.plugin_id = st.plugin_id.clone();
                sanitize_ui_ops(&mut batch.ops, &st.plugin_id);
                if st.is_staging() {
                    st.pending.lock().slot_batches.push(batch);
                    Ok(())
                } else {
                    st.slots
                        .commit_ops(batch.clone())
                        .map_err(|e| throw_js(&ctx, e))?;
                    st.bridge
                        .commit_slot_batch(batch)
                        .map_err(|e| throw_js(&ctx, e.into()))
                }
            })
            .map_err(make_err)?,
        )
        .map_err(make_err)?;

    let st = state.clone();
    slots
        .set(
            "unmount",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>,
                      slot_id: String,
                      target_id: rquickjs::function::Opt<Value<'js>>|
                      -> rquickjs::Result<()> {
                    st.broker
                        .require(PluginPermission::UI_SLOTS, "slots.unmount")
                        .map_err(|e| throw_js(&ctx, e))?;
                    let target_sf = match target_id.0 {
                        Some(ref v) if !v.is_null() && !v.is_undefined() => {
                            if let Some(s) = v.as_string() {
                                let text = s.to_string()?;
                                if text.trim().is_empty() || text.trim() == "null" {
                                    None
                                } else {
                                    Some(parse_snowflake(&text).map_err(|e| throw_js(&ctx, e))?)
                                }
                            } else if let Some(n) = v.as_number() {
                                (n.is_finite() && n >= 0.0).then_some(n as u64)
                            } else {
                                None
                            }
                        }
                        _ => None,
                    };
                    if st.is_staging() {
                        st.pending.lock().unmounted_slots.push((slot_id, target_sf));
                    } else {
                        st.slots
                            .unmount_plugin_slot_target(&st.plugin_id, &slot_id, target_sf);
                        st.bridge
                            .unmount_slot_target(&st.plugin_id, &slot_id, target_sf)
                            .map_err(|e| throw_js(&ctx, e.into()))?;
                    }
                    Ok(())
                },
            )
            .map_err(make_err)?,
        )
        .map_err(make_err)?;

    let st = state.clone();
    slots
        .set(
            "status",
            Function::new(ctx.clone(), move |slot_id: String| -> &'static str {
                match st.bridge.slot_status(&slot_id) {
                    sunrise_abi::SlotStatus::ActiveNative => "ActiveNative",
                    sunrise_abi::SlotStatus::DegradedOverlay => "DegradedOverlay",
                    sunrise_abi::SlotStatus::Unavailable => "Unavailable",
                }
            })
            .map_err(make_err)?,
        )
        .map_err(make_err)?;

    slots
        .set(
            "onEvent",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, handler_id: u32, cb: Function<'js>| -> rquickjs::Result<()> {
                    let map: Object = ctx.globals().get("__sunrise_ui_handlers")?;
                    map.set(handler_id.to_string(), cb)?;
                    Ok(())
                },
            )
            .map_err(make_err)?,
        )
        .map_err(make_err)?;

    let st = state;
    slots
        .set(
            "offEvent",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, handler_id: u32| -> rquickjs::Result<()> {
                let map: Object = ctx.globals().get("__sunrise_ui_handlers")?;
                map.remove(handler_id.to_string())?;
                st.bridge.forget_handler(&st.plugin_id, handler_id);
                Ok(())
            })
            .map_err(make_err)?,
        )
        .map_err(make_err)?;

    Ok(slots)
}

fn build_styles_object<'js>(ctx: &Ctx<'js>, state: Arc<PluginHostState>) -> Result<Object<'js>, RuntimeError> {
    let styles = Object::new(ctx.clone()).map_err(|e| RuntimeError::QuickJs(e.to_string()))?;
    let make_err = |e: QjsError| RuntimeError::QuickJs(e.to_string());

    let st = state.clone();
    styles
        .set(
            "add",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, style_id: String, css: String, layer: rquickjs::function::Opt<Value<'js>>| -> rquickjs::Result<()> {
                    st.broker
                        .require(PluginPermission::STYLESHEETS, "styles.add")
                        .map_err(|e| throw_js(&ctx, e))?;
                    let scoped_id = crate::scoped_style_id(&st.plugin_id, &style_id)
                        .map_err(|e| throw_js(&ctx, e))?;
                    let layer_order = parse_layer_order(opt_null_u8(layer));
                    if st.is_staging() {
                        st.pending.lock().stylesheets.push((scoped_id, css, layer_order));
                        Ok(())
                    } else {
                        let sheet = build_basic_stylesheet(&scoped_id, &css, layer_order);
                        st.bridge
                            .upsert_stylesheet(sheet)
                            .map_err(|e| throw_js(&ctx, e.into()))?;
                        let mut reg = st.registered_styles.lock();
                        if !reg.contains(&scoped_id) {
                            reg.push(scoped_id);
                        }
                        Ok(())
                    }
                },
            )
            .map_err(make_err)?,
        )
        .map_err(make_err)?;

    let st = state.clone();
    styles
        .set(
            "remove",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, style_id: String| -> rquickjs::Result<()> {
                st.broker
                    .require(PluginPermission::STYLESHEETS, "styles.remove")
                    .map_err(|e| throw_js(&ctx, e))?;
                let scoped_id = crate::scoped_style_id(&st.plugin_id, &style_id)
                    .map_err(|e| throw_js(&ctx, e))?;
                if st.is_staging() {
                    st.pending.lock().removed_stylesheets.push(scoped_id);
                    Ok(())
                } else {
                    st.bridge
                        .remove_stylesheet(&scoped_id)
                        .map_err(|e| throw_js(&ctx, e.into()))?;
                    st.registered_styles.lock().retain(|s| s != &scoped_id);
                    Ok(())
                }
            })
            .map_err(make_err)?,
        )
        .map_err(make_err)?;

    let st = state;
    styles
        .set(
            "setEnabled",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, style_id: String, enabled: bool| -> rquickjs::Result<()> {
                    st.broker
                        .require(PluginPermission::STYLESHEETS, "styles.setEnabled")
                        .map_err(|e| throw_js(&ctx, e))?;
                    let scoped_id = crate::scoped_style_id(&st.plugin_id, &style_id)
                        .map_err(|e| throw_js(&ctx, e))?;
                    if st.is_staging() {
                        st.pending.lock().toggled_stylesheets.push((scoped_id, enabled));
                        Ok(())
                    } else {
                        st.bridge
                            .set_stylesheet_enabled(&scoped_id, enabled)
                            .map_err(|e| throw_js(&ctx, e.into()))
                    }
                },
            )
            .map_err(make_err)?,
        )
        .map_err(make_err)?;

    Ok(styles)
}

fn build_storage_object<'js>(ctx: &Ctx<'js>, state: Arc<PluginHostState>) -> Result<Object<'js>, RuntimeError> {
    let storage = Object::new(ctx.clone()).map_err(|e| RuntimeError::QuickJs(e.to_string()))?;
    let make_err = |e: QjsError| RuntimeError::QuickJs(e.to_string());

    let st = state.clone();
    storage
        .set(
            "get",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, key: String| -> rquickjs::Result<Option<String>> {
                st.broker
                    .require(PluginPermission::STORAGE_KV, "storage.get")
                    .map_err(|e| throw_js(&ctx, e))?;
                st.bridge
                    .kv_get(&st.plugin_id, &key)
                    .map_err(|e| throw_js(&ctx, e.into()))
            })
            .map_err(make_err)?,
        )
        .map_err(make_err)?;

    let st = state.clone();
    storage
        .set(
            "set",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, key: String, value_json: String, ttl_secs: rquickjs::function::Opt<Value<'js>>| -> rquickjs::Result<()> {
                    st.broker
                        .require(PluginPermission::STORAGE_KV, "storage.set")
                        .map_err(|e| throw_js(&ctx, e))?;
                    st.bridge
                        .kv_set(&st.plugin_id, &key, &value_json, opt_null_u64(ttl_secs))
                        .map_err(|e| throw_js(&ctx, e.into()))
                },
            )
            .map_err(make_err)?,
        )
        .map_err(make_err)?;

    let st = state.clone();
    storage
        .set(
            "delete",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, key: String| -> rquickjs::Result<()> {
                st.broker
                    .require(PluginPermission::STORAGE_KV, "storage.delete")
                    .map_err(|e| throw_js(&ctx, e))?;
                st.bridge
                    .kv_delete(&st.plugin_id, &key)
                    .map_err(|e| throw_js(&ctx, e.into()))
            })
            .map_err(make_err)?,
        )
        .map_err(make_err)?;

    let st = state.clone();
    storage
        .set(
            "listKeys",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, prefix: rquickjs::function::Opt<Value<'js>>| -> rquickjs::Result<String> {
                    st.broker
                        .require(PluginPermission::STORAGE_KV, "storage.listKeys")
                        .map_err(|e| throw_js(&ctx, e))?;
                    let pfx = opt_null_string(prefix)?;
                    let keys = st
                        .bridge
                        .kv_list_keys(&st.plugin_id, pfx.as_deref().unwrap_or(""))
                        .map_err(|e| throw_js(&ctx, e.into()))?;
                    serde_json::to_string(&keys).map_err(|e| throw_js(&ctx, e.into()))
                },
            )
            .map_err(make_err)?,
        )
        .map_err(make_err)?;

    let st = state;
    storage
        .set(
            "bytesUsed",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>| -> rquickjs::Result<u64> {
                st.broker
                    .require(PluginPermission::STORAGE_KV, "storage.bytesUsed")
                    .map_err(|e| throw_js(&ctx, e))?;
                st.bridge
                    .kv_bytes_used(&st.plugin_id)
                    .map_err(|e| throw_js(&ctx, e.into()))
            })
            .map_err(make_err)?,
        )
        .map_err(make_err)?;

    Ok(storage)
}

fn build_secrets_object<'js>(ctx: &Ctx<'js>, state: Arc<PluginHostState>) -> Result<Object<'js>, RuntimeError> {
    let secrets = Object::new(ctx.clone()).map_err(|e| RuntimeError::QuickJs(e.to_string()))?;
    let make_err = |e: QjsError| RuntimeError::QuickJs(e.to_string());

    let st = state.clone();
    secrets
        .set(
            "get",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, key: String| -> rquickjs::Result<Option<String>> {
                st.broker
                    .require(PluginPermission::STORAGE_SECRETS, "secrets.get")
                    .map_err(|e| throw_js(&ctx, e))?;
                st.bridge
                    .secret_get(&st.plugin_id, &key)
                    .map_err(|e| throw_js(&ctx, e.into()))
            })
            .map_err(make_err)?,
        )
        .map_err(make_err)?;

    let st = state.clone();
    secrets
        .set(
            "set",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, key: String, value: String| -> rquickjs::Result<()> {
                st.broker
                    .require(PluginPermission::STORAGE_SECRETS, "secrets.set")
                    .map_err(|e| throw_js(&ctx, e))?;
                st.bridge
                    .secret_set(&st.plugin_id, &key, &value)
                    .map_err(|e| throw_js(&ctx, e.into()))
            })
            .map_err(make_err)?,
        )
        .map_err(make_err)?;

    let st = state;
    secrets
        .set(
            "delete",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, key: String| -> rquickjs::Result<()> {
                st.broker
                    .require(PluginPermission::STORAGE_SECRETS, "secrets.delete")
                    .map_err(|e| throw_js(&ctx, e))?;
                st.bridge
                    .secret_delete(&st.plugin_id, &key)
                    .map_err(|e| throw_js(&ctx, e.into()))
            })
            .map_err(make_err)?,
        )
        .map_err(make_err)?;

    Ok(secrets)
}

fn build_commands_object<'js>(ctx: &Ctx<'js>, state: Arc<PluginHostState>) -> Result<Object<'js>, RuntimeError> {
    let commands = Object::new(ctx.clone()).map_err(|e| RuntimeError::QuickJs(e.to_string()))?;
    let make_err = |e: QjsError| RuntimeError::QuickJs(e.to_string());

    let st = state.clone();
    commands
        .set(
            "register",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, cmd_json: String, cb: Function<'js>| -> rquickjs::Result<()> {
                    st.broker
                        .require(PluginPermission::COMMANDS, "commands.register")
                        .map_err(|e| throw_js(&ctx, e))?;
                    let mut cmd: CommandDef = serde_json::from_str(&cmd_json)
                        .map_err(|e| throw_js(&ctx, e.into()))?;
                    cmd.plugin_id = st.plugin_id.clone();
                    let key = cmd.name.trim().trim_start_matches('/').to_ascii_lowercase();
                    let map: Object = ctx.globals().get("__sunrise_cmd_handlers")?;
                    if st.is_staging() {
                        st.pending.lock().commands.push(cmd);
                    } else {
                        st.register_command(cmd).map_err(|e| throw_js(&ctx, e))?;
                    }
                    map.set(key, cb)
                },
            )
            .map_err(make_err)?,
        )
        .map_err(make_err)?;

    let st = state;
    commands
        .set(
            "unregisterAll",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>| -> rquickjs::Result<()> {
                st.broker
                    .require(PluginPermission::COMMANDS, "commands.unregisterAll")
                    .map_err(|e| throw_js(&ctx, e))?;
                if st.is_staging() {
                    let mut pending = st.pending.lock();
                    pending.commands.clear();
                    pending.clear_commands = true;
                } else {
                    st.commands.unregister_plugin(&st.plugin_id);
                    let _ = st.bridge.unregister_plugin_commands(&st.plugin_id);
                }
                Ok(())
            })
            .map_err(make_err)?,
        )
        .map_err(make_err)?;

    Ok(commands)
}

fn build_keybinds_object<'js>(ctx: &Ctx<'js>, state: Arc<PluginHostState>) -> Result<Object<'js>, RuntimeError> {
    let keybinds = Object::new(ctx.clone()).map_err(|e| RuntimeError::QuickJs(e.to_string()))?;
    let make_err = |e: QjsError| RuntimeError::QuickJs(e.to_string());

    let st = state.clone();
    keybinds
        .set(
            "register",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, kb_json: String| -> rquickjs::Result<()> {
                st.broker
                    .require(PluginPermission::KEYBINDS, "keybinds.register")
                    .map_err(|e| throw_js(&ctx, e))?;
                let mut kb: KeybindDef = serde_json::from_str(&kb_json)
                    .map_err(|e| throw_js(&ctx, e.into()))?;
                kb.plugin_id = st.plugin_id.clone();
                if st.is_staging() {
                    st.pending.lock().keybinds.push(kb);
                    Ok(())
                } else {
                    st.bridge
                        .register_keybind(kb)
                        .map_err(|e| throw_js(&ctx, e.into()))
                }
            })
            .map_err(make_err)?,
        )
        .map_err(make_err)?;

    let st = state;
    keybinds
        .set(
            "unregisterAll",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>| -> rquickjs::Result<()> {
                st.broker
                    .require(PluginPermission::KEYBINDS, "keybinds.unregisterAll")
                    .map_err(|e| throw_js(&ctx, e))?;
                if st.is_staging() {
                    let mut pending = st.pending.lock();
                    pending.keybinds.clear();
                    pending.clear_keybinds = true;
                } else {
                    let _ = st.bridge.unregister_plugin_keybinds(&st.plugin_id);
                }
                Ok(())
            })
            .map_err(make_err)?,
        )
        .map_err(make_err)?;

    Ok(keybinds)
}

fn build_chat_object<'js>(ctx: &Ctx<'js>, state: Arc<PluginHostState>) -> Result<Object<'js>, RuntimeError> {
    let chat = Object::new(ctx.clone()).map_err(|e| RuntimeError::QuickJs(e.to_string()))?;
    let make_err = |e: QjsError| RuntimeError::QuickJs(e.to_string());

    chat.set(
        "moveReply",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, reply_json: String| -> rquickjs::Result<()> {
            state
                .broker
                .require(PluginPermission::MESSAGE_BOX, "chat.moveReply")
                .map_err(|e| throw_js(&ctx, e))?;
            let reply: ReplyMove = serde_json::from_str(&reply_json)
                .map_err(|e| throw_js(&ctx, e.into()))?;
            state
                .bridge
                .move_reply(reply)
                .map_err(|e| throw_js(&ctx, e.into()))
        })
        .map_err(make_err)?,
    )
    .map_err(make_err)?;

    Ok(chat)
}

fn build_rpc_object<'js>(ctx: &Ctx<'js>, state: Arc<PluginHostState>) -> Result<Object<'js>, RuntimeError> {
    let rpc = Object::new(ctx.clone()).map_err(|e| RuntimeError::QuickJs(e.to_string()))?;
    let make_err = |e: QjsError| RuntimeError::QuickJs(e.to_string());

    let st = state.clone();
    rpc.set(
        "setActivity",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, activity_json: String| -> rquickjs::Result<()> {
            st.broker
                .require(PluginPermission::LOCAL_IPC, "rpc.setActivity")
                .map_err(|e| throw_js(&ctx, e))?;
            let activity: ActivityPayload = serde_json::from_str(&activity_json)
                .map_err(|e| throw_js(&ctx, e.into()))?;
            st.rpc
                .set_activity(&st.plugin_id, activity)
                .map_err(|e| throw_js(&ctx, e))
        })
        .map_err(make_err)?,
    )
    .map_err(make_err)?;

    let st = state;
    rpc.set(
        "clearActivity",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>| -> rquickjs::Result<()> {
            st.broker
                .require(PluginPermission::LOCAL_IPC, "rpc.clearActivity")
                .map_err(|e| throw_js(&ctx, e))?;
            st.rpc
                .clear_activity(&st.plugin_id)
                .map_err(|e| throw_js(&ctx, e))
        })
        .map_err(make_err)?,
    )
    .map_err(make_err)?;

    Ok(rpc)
}

fn build_gui_object<'js>(ctx: &Ctx<'js>, state: Arc<PluginHostState>) -> Result<Object<'js>, RuntimeError> {
    let gui = Object::new(ctx.clone()).map_err(|e| RuntimeError::QuickJs(e.to_string()))?;
    let make_err = |e: QjsError| RuntimeError::QuickJs(e.to_string());

    let register_tree_action = |ctx: &Ctx<'js>,
                                st: Arc<PluginHostState>,
                                method_name: &'static str,
                                mode: u8|
     -> Result<Function<'js>, RuntimeError> {
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, rule_id: String, selector_raw: String, nodes_json: String| -> rquickjs::Result<()> {
                st.broker
                    .require(PluginPermission::UI_SLOTS, method_name)
                    .map_err(|e| throw_js(&ctx, e))?;
                let selector = GuiSelector::parse(&selector_raw).ok_or_else(|| {
                    throw_js(
                        &ctx,
                        RuntimeError::InvalidArgument(format!("invalid gui selector: {selector_raw}")),
                    )
                })?;
                let mut nodes: Vec<UiNode> = serde_json::from_str(&nodes_json)
                    .map_err(|e| throw_js(&ctx, e.into()))?;
                sanitize_ui_nodes(&mut nodes, &st.plugin_id);
                let root = nodes.last().map(|n| n.id);
                let action = match mode {
                    0 => GuiMutationAction::Prepend { root, nodes },
                    1 => GuiMutationAction::Append { root, nodes },
                    _ => GuiMutationAction::ReplaceChildren { root, nodes },
                };
                let rule = GuiMutationRule {
                    rule_id,
                    plugin_id: st.plugin_id.clone(),
                    selector,
                    action,
                };
                if st.is_staging() {
                    st.pending.lock().gui_rules.push(rule);
                    Ok(())
                } else {
                    st.bridge
                        .upsert_gui_mutation(rule)
                        .map_err(|e| throw_js(&ctx, e.into()))
                }
            },
        )
        .map_err(make_err)
    };

    gui.set("prepend", register_tree_action(ctx, state.clone(), "gui.prepend", 0)?)
        .map_err(make_err)?;
    gui.set("append", register_tree_action(ctx, state.clone(), "gui.append", 1)?)
        .map_err(make_err)?;
    gui.set(
        "replaceChildren",
        register_tree_action(ctx, state.clone(), "gui.replaceChildren", 2)?,
    )
    .map_err(make_err)?;

    let st = state.clone();
    gui.set(
        "insertBefore",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, rule_id: String, selector_raw: String, name: String, nodes_json: String| -> rquickjs::Result<()> {
            st.broker
                .require(PluginPermission::UI_SLOTS, "gui.insertBefore")
                .map_err(|e| throw_js(&ctx, e))?;
            let selector = GuiSelector::parse(&selector_raw).ok_or_else(|| {
                throw_js(
                    &ctx,
                    RuntimeError::InvalidArgument(format!("invalid gui selector: {selector_raw}")),
                )
            })?;
            let name = name.trim().trim_start_matches('#').to_owned();
            if name.is_empty() {
                let err = RuntimeError::InvalidArgument("insertBefore needs a name".to_owned());
                return Err(throw_js(&ctx, err));
            }
            let mut nodes: Vec<UiNode> = serde_json::from_str(&nodes_json)
                .map_err(|e| throw_js(&ctx, e.into()))?;
            sanitize_ui_nodes(&mut nodes, &st.plugin_id);
            let root = nodes.last().map(|n| n.id);
            let rule = GuiMutationRule {
                rule_id,
                plugin_id: st.plugin_id.clone(),
                selector,
                action: GuiMutationAction::InsertBefore { name, root, nodes },
            };
            if st.is_staging() {
                st.pending.lock().gui_rules.push(rule);
                Ok(())
            } else {
                st.bridge
                    .upsert_gui_mutation(rule)
                    .map_err(|e| throw_js(&ctx, e.into()))
            }
        })
        .map_err(make_err)?,
    )
    .map_err(make_err)?;

    let st = state.clone();
    gui.set(
        "removeChildren",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, rule_id: String, selector_raw: String| -> rquickjs::Result<()> {
            st.broker
                .require(PluginPermission::UI_SLOTS, "gui.removeChildren")
                .map_err(|e| throw_js(&ctx, e))?;
            let selector = GuiSelector::parse(&selector_raw).ok_or_else(|| {
                throw_js(
                    &ctx,
                    RuntimeError::InvalidArgument(format!("invalid gui selector: {selector_raw}")),
                )
            })?;
            let rule = GuiMutationRule {
                rule_id,
                plugin_id: st.plugin_id.clone(),
                selector,
                action: GuiMutationAction::RemoveChildren,
            };
            if st.is_staging() {
                st.pending.lock().gui_rules.push(rule);
                Ok(())
            } else {
                st.bridge
                    .upsert_gui_mutation(rule)
                    .map_err(|e| throw_js(&ctx, e.into()))
            }
        })
        .map_err(make_err)?,
    )
    .map_err(make_err)?;

    let st = state.clone();
    gui.set(
        "hide",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, rule_id: String, selector_raw: String| -> rquickjs::Result<()> {
            st.broker
                .require(PluginPermission::UI_SLOTS, "gui.hide")
                .map_err(|e| throw_js(&ctx, e))?;
            let selector = GuiSelector::parse(&selector_raw).ok_or_else(|| {
                throw_js(
                    &ctx,
                    RuntimeError::InvalidArgument(format!("invalid gui selector: {selector_raw}")),
                )
            })?;
            let rule = GuiMutationRule {
                rule_id,
                plugin_id: st.plugin_id.clone(),
                selector,
                action: GuiMutationAction::Hide,
            };
            if st.is_staging() {
                st.pending.lock().gui_rules.push(rule);
                Ok(())
            } else {
                st.bridge
                    .upsert_gui_mutation(rule)
                    .map_err(|e| throw_js(&ctx, e.into()))
            }
        })
        .map_err(make_err)?,
    )
    .map_err(make_err)?;

    let st = state.clone();
    gui.set(
        "patchStyle",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, rule_id: String, selector_raw: String, style_json: String| -> rquickjs::Result<()> {
                st.broker
                    .require(PluginPermission::UI_SLOTS, "gui.patchStyle")
                    .map_err(|e| throw_js(&ctx, e))?;
                let selector = GuiSelector::parse(&selector_raw).ok_or_else(|| {
                    throw_js(
                        &ctx,
                        RuntimeError::InvalidArgument(format!("invalid gui selector: {selector_raw}")),
                    )
                })?;
                let style: StyleProps = serde_json::from_str(&style_json)
                    .map_err(|e| throw_js(&ctx, e.into()))?;
                let rule = GuiMutationRule {
                    rule_id,
                    plugin_id: st.plugin_id.clone(),
                    selector,
                    action: GuiMutationAction::PatchStyle { style },
                };
                if st.is_staging() {
                    st.pending.lock().gui_rules.push(rule);
                    Ok(())
                } else {
                    st.bridge
                        .upsert_gui_mutation(rule)
                        .map_err(|e| throw_js(&ctx, e.into()))
                }
            },
        )
        .map_err(make_err)?,
    )
    .map_err(make_err)?;

    let st = state.clone();
    gui.set(
        "removeRule",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, rule_id: String| -> rquickjs::Result<()> {
            st.broker
                .require(PluginPermission::UI_SLOTS, "gui.removeRule")
                .map_err(|e| throw_js(&ctx, e))?;
            if st.is_staging() {
                st.pending.lock().removed_gui_rules.push(rule_id);
                Ok(())
            } else {
                st.bridge
                    .remove_gui_mutation(&st.plugin_id, &rule_id)
                    .map_err(|e| throw_js(&ctx, e.into()))
            }
        })
        .map_err(make_err)?,
    )
    .map_err(make_err)?;

    let st = state.clone();
    gui.set(
        "registerSvgAsset",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, asset_path: String, svg_source: String| -> rquickjs::Result<()> {
            st.broker
                .require(PluginPermission::UI_SLOTS, "gui.registerSvgAsset")
                .map_err(|e| throw_js(&ctx, e))?;
            st.stage_or_register_svg_asset(&asset_path, svg_source)
                .map(|_| ())
                .map_err(|e| throw_js(&ctx, e))
        })
        .map_err(make_err)?,
    )
    .map_err(make_err)?;

    let st = state.clone();
    gui.set(
        "addChatbarButton",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, button_json: String| -> rquickjs::Result<()> {
            st.broker
                .require(PluginPermission::UI_SLOTS, "gui.addChatbarButton")
                .map_err(|e| throw_js(&ctx, e))?;
            let mut spec: ChatbarButtonSpec = serde_json::from_str(&button_json)
                .map_err(|e| throw_js(&ctx, e.into()))?;
            spec.plugin_id = st.plugin_id.clone();
            if st.is_staging() {
                st.pending.lock().chatbar_buttons.push(spec);
                Ok(())
            } else {
                st.bridge
                    .upsert_chatbar_button(spec)
                    .map_err(|e| throw_js(&ctx, e.into()))
            }
        })
        .map_err(make_err)?,
    )
    .map_err(make_err)?;

    let st = state.clone();
    gui.set(
        "removeChatbarButton",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, button_id: String| -> rquickjs::Result<()> {
            st.broker
                .require(PluginPermission::UI_SLOTS, "gui.removeChatbarButton")
                .map_err(|e| throw_js(&ctx, e))?;
            if st.is_staging() {
                st.pending.lock().removed_chatbar_buttons.push(button_id);
                Ok(())
            } else {
                st.bridge
                    .remove_chatbar_button(&st.plugin_id, &button_id)
                    .map_err(|e| throw_js(&ctx, e.into()))
            }
        })
        .map_err(make_err)?,
    )
    .map_err(make_err)?;

    let st = state.clone();
    gui.set(
        "addContextMenuItem",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, item_json: String| -> rquickjs::Result<()> {
            st.broker
                .require(PluginPermission::UI_SLOTS, "gui.addContextMenuItem")
                .map_err(|e| throw_js(&ctx, e))?;
            let mut spec: ContextMenuItemSpec = serde_json::from_str(&item_json)
                .map_err(|e| throw_js(&ctx, e.into()))?;
            spec.plugin_id = st.plugin_id.clone();
            if st.is_staging() {
                st.pending.lock().context_menu_items.push(spec);
                Ok(())
            } else {
                st.bridge
                    .add_context_menu_item(spec)
                    .map_err(|e| throw_js(&ctx, e.into()))
            }
        })
        .map_err(make_err)?,
    )
    .map_err(make_err)?;

    let st = state.clone();
    gui.set(
        "registerSettingsSection",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, section_json: String| -> rquickjs::Result<()> {
            st.broker
                .require(PluginPermission::UI_SLOTS, "gui.registerSettingsSection")
                .map_err(|e| throw_js(&ctx, e))?;
            let mut spec: PluginSettingsSectionSpec = serde_json::from_str(&section_json)
                .map_err(|e| throw_js(&ctx, e.into()))?;
            spec.plugin_id = st.plugin_id.clone();
            sanitize_ui_nodes(&mut spec.nodes, &st.plugin_id);
            if st.is_staging() {
                st.pending.lock().settings_sections.push(spec);
                Ok(())
            } else {
                st.bridge
                    .register_settings_section(spec)
                    .map_err(|e| throw_js(&ctx, e.into()))
            }
        })
        .map_err(make_err)?,
    )
    .map_err(make_err)?;

    let st = state.clone();
    gui.set(
        "registerSettingsSchema",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, defs_json: String| -> rquickjs::Result<()> {
            st.broker
                .require(PluginPermission::UI_SLOTS, "gui.registerSettingsSchema")
                .map_err(|e| throw_js(&ctx, e))?;
            let defs: Vec<PluginSettingDef> = serde_json::from_str(&defs_json)
                .map_err(|e| throw_js(&ctx, e.into()))?;
            if st.is_staging() {
                st.pending.lock().settings_schemas = Some(defs);
                Ok(())
            } else {
                st.bridge
                    .register_settings_schema(&st.plugin_id, defs)
                    .map_err(|e| throw_js(&ctx, e.into()))
            }
        })
        .map_err(make_err)?,
    )
    .map_err(make_err)?;

    let st = state.clone();
    gui.set(
        "registerSvgIcon",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, name: String, svg_source: String| -> rquickjs::Result<String> {
            st.broker
                .require(PluginPermission::UI_SLOTS, "gui.registerSvgIcon")
                .map_err(|e| throw_js(&ctx, e))?;
            st.stage_or_register_svg_asset(&name, svg_source)
                .map_err(|e| throw_js(&ctx, e))
        })
        .map_err(make_err)?,
    )
    .map_err(make_err)?;

    let st = state.clone();
    gui.set(
        "openModal",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, modal_json: String| -> rquickjs::Result<()> {
            st.broker
                .require(PluginPermission::UI_SLOTS, "gui.openModal")
                .map_err(|e| throw_js(&ctx, e))?;
            let mut spec: ModalSpec = serde_json::from_str(&modal_json)
                .map_err(|e| throw_js(&ctx, e.into()))?;
            spec.plugin_id = st.plugin_id.clone();
            sanitize_ui_nodes(&mut spec.body_nodes, &st.plugin_id);
            sanitize_ui_nodes(&mut spec.footer_nodes, &st.plugin_id);
            if st.is_staging() {
                st.pending.lock().opened_modals.push(spec);
                Ok(())
            } else {
                st.bridge
                    .open_modal(spec)
                    .map_err(|e| throw_js(&ctx, e.into()))
            }
        })
        .map_err(make_err)?,
    )
    .map_err(make_err)?;

    let st = state.clone();
    gui.set(
        "closeModal",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, modal_id: rquickjs::function::Opt<Value<'js>>| -> rquickjs::Result<()> {
                st.broker
                    .require(PluginPermission::UI_SLOTS, "gui.closeModal")
                    .map_err(|e| throw_js(&ctx, e))?;
                let target_id = opt_null_string(modal_id)?.filter(|s| !s.is_empty());
                if st.is_staging() {
                    st.pending.lock().closed_modals.push(target_id);
                    Ok(())
                } else {
                    st.bridge
                        .close_modal(&st.plugin_id, target_id.as_deref())
                        .map_err(|e| throw_js(&ctx, e.into()))
                }
            },
        )
        .map_err(make_err)?,
    )
    .map_err(make_err)?;

    let st = state;
    gui.set(
        "clearAll",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>| -> rquickjs::Result<()> {
            st.broker
                .require(PluginPermission::UI_SLOTS, "gui.clearAll")
                .map_err(|e| throw_js(&ctx, e))?;
            if st.is_staging() {
                st.pending.lock().clear_gui = true;
                Ok(())
            } else {
                let _ = st.bridge.clear_plugin_gui_mutations(&st.plugin_id);
                let _ = st.bridge.clear_plugin_chatbar_buttons(&st.plugin_id);
                let _ = st.bridge.clear_plugin_title_bar_buttons(&st.plugin_id);
                let _ = st.bridge.clear_plugin_context_menu_items(&st.plugin_id);
                let _ = st.bridge.clear_plugin_settings_sections(&st.plugin_id);
                let _ = st.bridge.clear_plugin_modals(&st.plugin_id);
                Ok(())
            }
        })
        .map_err(make_err)?,
    )
    .map_err(make_err)?;

    Ok(gui)
}

fn build_net_object<'js>(ctx: &Ctx<'js>, state: Arc<PluginHostState>) -> Result<Object<'js>, RuntimeError> {
    let net = Object::new(ctx.clone()).map_err(|e| RuntimeError::QuickJs(e.to_string()))?;
    let make_err = |e: QjsError| RuntimeError::QuickJs(e.to_string());

    let st = state.clone();
    net.set(
        "setEndpointRule",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, rule_json: String| -> rquickjs::Result<()> {
            st.broker
                .require(PluginPermission::REST_INTERCEPT, "net.setEndpointRule")
                .map_err(|e| throw_js(&ctx, e))?;
            let mut spec: EndpointRuleSpec = serde_json::from_str(&rule_json)
                .map_err(|e| throw_js(&ctx, e.into()))?;
            spec.plugin_id = st.plugin_id.clone();
            if st.is_staging() {
                st.pending.lock().endpoint_rules.push(spec);
                Ok(())
            } else {
                st.bridge
                    .upsert_endpoint_rule(spec)
                    .map_err(|e| throw_js(&ctx, e.into()))
            }
        })
        .map_err(make_err)?,
    )
    .map_err(make_err)?;

    let st = state.clone();
    net.set(
        "removeEndpointRule",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, rule_id: String| -> rquickjs::Result<()> {
            st.broker
                .require(PluginPermission::REST_INTERCEPT, "net.removeEndpointRule")
                .map_err(|e| throw_js(&ctx, e))?;
            if st.is_staging() {
                st.pending.lock().removed_endpoint_rules.push(rule_id);
                Ok(())
            } else {
                st.bridge
                    .remove_endpoint_rule(&st.plugin_id, &rule_id)
                    .map_err(|e| throw_js(&ctx, e.into()))
            }
        })
        .map_err(make_err)?,
    )
    .map_err(make_err)?;

    let st = state;
    net.set(
        "clearEndpointRules",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>| -> rquickjs::Result<()> {
            st.broker
                .require(PluginPermission::REST_INTERCEPT, "net.clearEndpointRules")
                .map_err(|e| throw_js(&ctx, e))?;
            if st.is_staging() {
                st.pending.lock().clear_endpoint_rules = true;
                Ok(())
            } else {
                st.bridge
                    .clear_plugin_endpoint_rules(&st.plugin_id)
                    .map_err(|e| throw_js(&ctx, e.into()))
            }
        })
        .map_err(make_err)?,
    )
    .map_err(make_err)?;

    Ok(net)
}

#[cfg(test)]
mod dispatch_metrics {
    use std::cell::Cell;

    thread_local! {
        static CALL_DISPATCHER_COUNT: Cell<usize> = const { Cell::new(0) };
        static SERIALIZE_COUNT: Cell<usize> = const { Cell::new(0) };
    }

    pub(super) fn reset() {
        CALL_DISPATCHER_COUNT.set(0);
        SERIALIZE_COUNT.set(0);
    }

    pub(super) fn record_call_dispatcher() {
        CALL_DISPATCHER_COUNT.set(CALL_DISPATCHER_COUNT.get() + 1);
    }

    pub(super) fn record_serialize() {
        SERIALIZE_COUNT.set(SERIALIZE_COUNT.get() + 1);
    }

    pub(super) fn snapshot() -> (usize, usize) {
        (
            CALL_DISPATCHER_COUNT.get(),
            SERIALIZE_COUNT.get(),
        )
    }
}

#[cfg(test)]
mod dispatch_tests {
    use super::*;
    use sunrise_abi::{
        BridgeError, CompiledStylesheet, SlotStatus,
    };

    #[derive(Default)]
    struct DummyBridge;

    impl sunrise_abi::ShadowStoreReader for DummyBridge {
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

    impl sunrise_abi::MetaStore for DummyBridge {
        fn get_meta(&self, _: &str, _: Snowflake, _: &str) -> Option<String> { None }
        fn set_meta(&self, _: &str, _: Snowflake, _: &str, _: &str) -> Result<(), BridgeError> { Ok(()) }
        fn remove_meta(&self, _: &str, _: Snowflake, _: &str) -> Result<(), BridgeError> { Ok(()) }
        fn snapshot_meta(&self, _: &str, _: Snowflake) -> BTreeMap<String, String> { BTreeMap::new() }
    }

    impl sunrise_abi::SlotCommitSink for DummyBridge {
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
        fn upsert_title_bar_button(&self, _: sunrise_abi::ui::TitleBarButtonSpec) -> Result<(), BridgeError> { Ok(()) }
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

    impl sunrise_abi::StylesheetRegistry for DummyBridge {
        fn upsert_stylesheet(&self, _: CompiledStylesheet) -> Result<(), BridgeError> { Ok(()) }
        fn remove_stylesheet(&self, _: &str) -> Result<(), BridgeError> { Ok(()) }
        fn set_stylesheet_enabled(&self, _: &str, _: bool) -> Result<(), BridgeError> { Ok(()) }
        fn list_stylesheet_ids(&self) -> Vec<String> { Vec::new() }
    }

    impl sunrise_abi::StorageProvider for DummyBridge {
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

    impl sunrise_abi::RestDispatcher for DummyBridge {
        fn dispatch_rest(&self, _: &str, _: RestRequest) -> Result<RestResponse, BridgeError> {
            Ok(RestResponse {
                status: 200,
                headers: BTreeMap::new(),
                body: String::new(),
            })
        }
    }

    impl sunrise_abi::ActionKeybindRegistry for DummyBridge {
        fn register_keybind(&self, _: KeybindDef) -> Result<(), BridgeError> { Ok(()) }
        fn unregister_plugin_keybinds(&self, _: &str) -> Result<(), BridgeError> { Ok(()) }
        fn register_command(&self, _: CommandDef) -> Result<(), BridgeError> { Ok(()) }
        fn unregister_plugin_commands(&self, _: &str) -> Result<(), BridgeError> { Ok(()) }
        fn list_commands(&self) -> Vec<CommandDef> { Vec::new() }
    }

    impl sunrise_abi::MessageBox for DummyBridge {
        fn move_reply(&self, _: ReplyMove) -> Result<(), BridgeError> { Ok(()) }
    }

    impl sunrise_abi::AccountActions for DummyBridge {
        fn run_account_action(&self, _: sunrise_abi::AccountAction) -> Result<(), BridgeError> { Ok(()) }
        fn shows_activity(&self) -> Option<bool> { None }
        fn mark_all_read(&self, _: sunrise_abi::MarkAllRead) -> Result<(), BridgeError> { Ok(()) }
    }

    impl sunrise_abi::RowDecorator for DummyBridge {}
    impl sunrise_abi::PresenceFeed for DummyBridge {}
    impl sunrise_abi::LoadedMessages for DummyBridge {
        fn loaded_messages(&self, _: Option<Snowflake>) -> Result<Vec<Arc<str>>, BridgeError> { Ok(Vec::new()) }
        fn loaded_message(&self, _: Snowflake) -> Option<Arc<str>> { None }
        fn keep_message(&self, _: &str, _: Snowflake) -> bool { false }
        fn forget_messages(&self, _: &str, _: Option<Snowflake>) {}
    }
    impl sunrise_abi::MediaControl for DummyBridge {
        fn watch_media(&self, _: sunrise_abi::MediaApp, _: &str, _: u32) -> Result<(), BridgeError> { Ok(()) }
        fn unwatch_media(&self, _: u32) {}
        fn media_heard(&self, _: u32) {}
        fn media_state(&self, _: sunrise_abi::MediaApp) -> Option<sunrise_abi::MediaState> { None }
        fn control_media(&self, _: sunrise_abi::MediaApp, _: sunrise_abi::MediaCommand) -> Result<(), BridgeError> { Ok(()) }
    }
    impl sunrise_abi::VoiceVolume for DummyBridge {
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
    impl sunrise_abi::SyntheticGatewayInjector for DummyBridge {
        fn enqueue_synthetic_dispatch(&self, _: sunrise_abi::SyntheticReplayRequest) -> Result<(), BridgeError> { Ok(()) }
    }
    impl sunrise_abi::PluginNotifier for DummyBridge {
        fn log_plugin(&self, _: &str, _: &str, _: &str) {}
        fn show_notice(&self, _: NoticeRequest) {}
    }

    fn make_host() -> JsHost {
        let bridge: Arc<dyn HostBridge> = Arc::new(DummyBridge);
        let slots = Arc::new(SlotEvaluator::new(Arc::new(crate::FastMetaStore::new())));
        let commands = Arc::new(CommandRegistry::new());
        let (rpc, _) = IpcRpcClient::mock();
        JsHost::new(JsHostConfig::default(), bridge, slots, commands, Arc::new(rpc), None)
            .expect("js host init")
    }

    fn make_manifest(id: &str, permissions: PluginPermission) -> PluginManifest {
        PluginManifest {
            id: id.to_owned(),
            name: id.to_owned(),
            version: "1.0.0".to_owned(),
            description: "test".to_owned(),
            authors: vec!["test".to_owned()],
            entry: "index.js".to_owned(),
            builtin: true,
            is_wasm: false,
            permissions,
            subscribed_events: vec!["*".to_owned()],
        }
    }

    #[test]
    fn hook_presence_probed_on_load_and_updated_on_reload() {
        let host = make_host();
        let perms = PluginPermission::GATEWAY_LISTEN
            | PluginPermission::GATEWAY_MUTATE
            | PluginPermission::REST_INTERCEPT;
        let m = make_manifest("probe-plugin", perms);
        let broker = PermissionBroker::from_manifest(&m);

        // Undefined hook properties (like definePlugin produces) must probe as false.
        let src_none = r#"
            export default {
                onGatewayEvent: undefined,
                onRestRequest: undefined,
                onRestResponse: undefined,
                start() {}
            };
        "#;
        host.load_plugin(m, broker, src_none, "index.js").expect("load");
        {
            let plugins = host.plugins.lock();
            let p = plugins.get("probe-plugin").unwrap();
            assert!(!p.has_gateway_hook);
            assert!(!p.has_rest_request_hook);
            assert!(!p.has_rest_response_hook);
        }

        // Reload adding all three hooks.
        let src_all = r#"
            export default {
                onGatewayEvent() { return null; },
                onRestRequest() { return null; },
                onRestResponse() { return null; },
                start() {}
            };
        "#;
        host.reload_plugin("probe-plugin", src_all, "index.js").expect("reload add");
        {
            let plugins = host.plugins.lock();
            let p = plugins.get("probe-plugin").unwrap();
            assert!(p.has_gateway_hook);
            assert!(p.has_rest_request_hook);
            assert!(p.has_rest_response_hook);
        }

        // Reload removing onGatewayEvent and onRestResponse.
        let src_req_only = r#"
            export default {
                onRestRequest() { return null; },
                start() {}
            };
        "#;
        host.reload_plugin("probe-plugin", src_req_only, "index.js").expect("reload remove");
        {
            let plugins = host.plugins.lock();
            let p = plugins.get("probe-plugin").unwrap();
            assert!(!p.has_gateway_hook);
            assert!(p.has_rest_request_hook);
            assert!(!p.has_rest_response_hook);
        }
    }

    #[test]
    fn dispatch_metrics_zero_work_on_empty_and_lazy_serialize_on_shared_payload() {
        let host = make_host();
        let perms = PluginPermission::GATEWAY_LISTEN
            | PluginPermission::GATEWAY_MUTATE
            | PluginPermission::REST_INTERCEPT;

        for i in 0..3 {
            let id = format!("p{i}");
            let m = make_manifest(&id, perms);
            let broker = PermissionBroker::from_manifest(&m);
            let src = r#"
                export default {
                    start(ctx) {
                        ctx.gateway.on("MESSAGE_CREATE", () => null);
                        ctx.rest.onRequest(() => null);
                    }
                };
            "#;
            host.load_plugin(m, broker, src, "index.js").expect("load");
        }

        // 1. Unmatched gateway event: 0 QuickJS calls, 0 serializations.
        let unmatched = GatewayEvent {
            name: "TYPING_START".to_owned(),
            domain_id: 0,
            payload_json: r#"{"channel_id":"1"}"#.to_owned(),
            seq: Some(1),
            synthetic: false,
        };
        dispatch_metrics::reset();
        let outcome = host.dispatch_gateway_event(&unmatched).expect("unmatched");
        assert_eq!(outcome, GatewayInterceptOutcome::Pass);
        assert_eq!(dispatch_metrics::snapshot(), (0, 0));

        // 2. Matched gateway event across 3 non-mutating plugins: 3 JS calls, 1 serialization.
        let matched = GatewayEvent {
            name: "MESSAGE_CREATE".to_owned(),
            domain_id: 0,
            payload_json: r#"{"content":"hi"}"#.to_owned(),
            seq: Some(2),
            synthetic: false,
        };
        dispatch_metrics::reset();
        let outcome = host.dispatch_gateway_event(&matched).expect("matched");
        assert_eq!(outcome, GatewayInterceptOutcome::Pass);
        assert_eq!(dispatch_metrics::snapshot(), (3, 1));

        // 3. REST request across 3 listener-only plugins (no onRestRequest hook):
        //    3 JS calls (no hook calls!), 1 serialization (not 6!).
        let req = RestRequest {
            method: HttpMethod::Post,
            path: "/channels/1/messages".to_owned(),
            headers: BTreeMap::from([("authorization".to_owned(), "secret".to_owned())]),
            body: Some(r#"{"content":"hello"}"#.to_owned()),
        };
        dispatch_metrics::reset();
        let out_req = host.dispatch_rest_request(&req).expect("rest req").expect("not cancelled");
        assert!(!out_req.headers.contains_key("authorization"));
        assert_eq!(dispatch_metrics::snapshot(), (3, 1));

        // 4. REST response when no plugin has response listeners or onRestResponse:
        //    0 JS calls, 0 serializations, still scrubs response headers!
        let resp = RestResponse {
            status: 200,
            headers: BTreeMap::from([
                ("content-type".to_owned(), "application/json".to_owned()),
                ("set-cookie".to_owned(), "sid=secret".to_owned()),
            ]),
            body: r#"{"ok":true}"#.to_owned(),
        };
        dispatch_metrics::reset();
        let out_resp = host.dispatch_rest_response(&req, &resp).expect("rest resp");
        assert!(!out_resp.headers.contains_key("set-cookie"));
        assert_eq!(dispatch_metrics::snapshot(), (0, 0));
    }

    #[test]
    fn dispatch_cache_invalidates_only_on_mutation() {
        let host = make_host();
        let perms = PluginPermission::GATEWAY_LISTEN
            | PluginPermission::GATEWAY_MUTATE
            | PluginPermission::REST_INTERCEPT;

        // Plugin A mutates gateway event, REST request, and REST response.
        let ma = make_manifest("a-mutator", perms);
        let ba = PermissionBroker::from_manifest(&ma);
        host.load_plugin(
            ma,
            ba,
            r#"
            export default {
                onGatewayEvent(ev) {
                    const p = JSON.parse(ev.payload_json);
                    p.content = p.content + ":a";
                    return { MutateJson: JSON.stringify(p) };
                },
                onRestRequest(req) {
                    return { ...req, body: req.body + "?a=1" };
                },
                onRestResponse(_req, resp) {
                    return { ...resp, body: resp.body + ":a" };
                }
            };
            "#,
            "a.js",
        )
        .expect("load a");

        // Plugin B observes the mutated payloads and appends ":b" / "&b=2".
        let mb = make_manifest("b-observer", perms);
        let bb = PermissionBroker::from_manifest(&mb);
        host.load_plugin(
            mb,
            bb,
            r#"
            export default {
                onGatewayEvent(ev) {
                    const p = JSON.parse(ev.payload_json);
                    p.content = p.content + ":b";
                    return { MutateJson: JSON.stringify(p) };
                },
                onRestRequest(req) {
                    return { ...req, body: req.body + "&b=2" };
                },
                onRestResponse(_req, resp) {
                    return { ...resp, body: resp.body + ":b" };
                }
            };
            "#,
            "b.js",
        )
        .expect("load b");

        let evt = GatewayEvent {
            name: "MESSAGE_CREATE".to_owned(),
            domain_id: 0,
            payload_json: r#"{"content":"start"}"#.to_owned(),
            seq: Some(1),
            synthetic: false,
        };
        dispatch_metrics::reset();
        let gw_out = host.dispatch_gateway_event(&evt).expect("gw");
        assert_eq!(
            gw_out,
            GatewayInterceptOutcome::MutateJson(r#"{"content":"start:a:b"}"#.to_owned())
        );
        // 2 JS calls, 2 serializations (initial + after A mutated).
        assert_eq!(dispatch_metrics::snapshot(), (2, 2));

        let req = RestRequest {
            method: HttpMethod::Get,
            path: "/test".to_owned(),
            headers: BTreeMap::new(),
            body: Some("/test".to_owned()),
        };
        dispatch_metrics::reset();
        let req_out = host.dispatch_rest_request(&req).expect("req").expect("some");
        assert_eq!(req_out.body.as_deref(), Some("/test?a=1&b=2"));
        assert_eq!(dispatch_metrics::snapshot(), (2, 2));

        let resp = RestResponse {
            status: 200,
            headers: BTreeMap::new(),
            body: "body".to_owned(),
        };
        dispatch_metrics::reset();
        let resp_out = host.dispatch_rest_response(&req, &resp).expect("resp");
        assert_eq!(resp_out.body, "body:a:b");
        // 2 JS calls, 3 serializations (1 for req_json + 1 for initial resp + 1 after A mutated resp).
        assert_eq!(dispatch_metrics::snapshot(), (2, 3));
    }

    #[test]
    fn late_commands_do_not_keep_a_plugin_alive() {
        let host = make_host();
        let source = r#"globalThis.__sunrise_register({
            start(ctx) {
                const add = (name) => ctx.commands.register(
                    JSON.stringify({ plugin_id: "", name, description: name, options: [] }),
                    () => JSON.stringify({ ok: true, reply_text: name, send_content: null }),
                );
                add("early");
                ctx.slots.onEvent(1, () => add("late"));
            },
        });"#;
        let perms = PluginPermission::COMMANDS | PluginPermission::UI_SLOTS;
        let manifest = make_manifest("late", perms);
        let broker = PermissionBroker::from_manifest(&manifest);
        host.load_plugin(manifest, broker, source, "index.js").expect("load");
        host.dispatch_ui_event("late", 1, &UiEvent::Click).expect("click");
        let context = Arc::downgrade(&host.plugins.lock()["late"].context);
        let state = Arc::downgrade(&host.plugins.lock()["late"].host_state);
        let result = host.commands.parse_and_dispatch("/late", None, None).expect("run").expect("known");
        assert_eq!(result.reply_text.as_deref(), Some("late"));

        let old_state = state.upgrade().expect("loaded");
        host.unload_plugin("late").expect("unload");
        assert!(host.commands.list().is_empty());
        let late = CommandDef {
            plugin_id: "late".to_owned(),
            name: "zombie".to_owned(),
            description: String::new(),
            options: Vec::new(),
        };
        assert!(old_state.register_command(late).is_err());
        assert!(host.commands.list().is_empty());
        drop(old_state);
        assert!(context.upgrade().is_none(), "the context is still there");
        assert!(state.upgrade().is_none(), "the state is still there");
    }

    fn gw_event(name: &str, payload_json: &str) -> GatewayEvent {
        GatewayEvent {
            name: name.to_owned(),
            domain_id: 0,
            payload_json: payload_json.to_owned(),
            seq: Some(1),
            synthetic: false,
        }
    }

    #[test]
    fn gateway_index_exact_dispatch_order_and_case_insensitive_matching() {
        let host = make_host();
        let perms = PluginPermission::GATEWAY_LISTEN | PluginPermission::GATEWAY_MUTATE;

        // Load out of alphabetical order with mixed-case event names.
        for (id, ev_name, tag) in [
            ("z-plugin", "message_create", "z"),
            ("a-plugin", "MESSAGE_CREATE", "a"),
            ("m-plugin", "Message_Create", "m"),
        ] {
            let m = make_manifest(id, perms);
            let broker = PermissionBroker::from_manifest(&m);
            let src = format!(
                r#"
                export default {{
                    start(ctx) {{
                        ctx.gateway.on("{ev_name}", (raw) => {{
                            const ev = JSON.parse(raw);
                            const p = JSON.parse(ev.payload_json);
                            p.order.push("{tag}");
                            return {{ MutateJson: JSON.stringify(p) }};
                        }});
                    }}
                }};
                "#
            );
            host.load_plugin(m, broker, &src, "index.js").expect("load");
        }

        // Plugin without GATEWAY_LISTEN must never be indexed or invoked.
        let no_listen_manifest = make_manifest("b-no-listen", PluginPermission::GATEWAY_MUTATE);
        let no_listen_broker = PermissionBroker::from_manifest(&no_listen_manifest);
        host.load_plugin(
            no_listen_manifest,
            no_listen_broker,
            r#"
            export default {
                onGatewayEvent() { return "Drop"; }
            };
            "#,
            "index.js",
        )
        .expect("load no-listen");

        // Uppercase event name.
        let out = host
            .dispatch_gateway_event(&gw_event("MESSAGE_CREATE", r#"{"order":[]}"#))
            .expect("dispatch upper");
        assert_eq!(
            out,
            GatewayInterceptOutcome::MutateJson(r#"{"order":["a","m","z"]}"#.to_owned())
        );

        // Lowercase event name must match the same uppercase-indexed listeners.
        let out_lower = host
            .dispatch_gateway_event(&gw_event("message_create", r#"{"order":[]}"#))
            .expect("dispatch lower");
        assert_eq!(
            out_lower,
            GatewayInterceptOutcome::MutateJson(r#"{"order":["a","m","z"]}"#.to_owned())
        );
    }

    #[test]
    fn gateway_index_wildcard_listeners_and_registration_order() {
        let host = make_host();
        let perms = PluginPermission::GATEWAY_LISTEN | PluginPermission::GATEWAY_MUTATE;
        let m = make_manifest("wild-plugin", perms);
        let broker = PermissionBroker::from_manifest(&m);

        // Register wildcard, then exact, then wildcard — must run in registration order 1 -> 2 -> 3.
        let src = r#"
            export default {
                start(ctx) {
                    const push = (label) => (raw) => {
                        const ev = JSON.parse(raw);
                        const p = JSON.parse(ev.payload_json);
                        p.seq.push(label);
                        return { MutateJson: JSON.stringify(p) };
                    };
                    ctx.gateway.on("*", push("w1"));
                    ctx.gateway.on("MESSAGE_CREATE", push("e2"));
                    ctx.gateway.on("*", push("w3"));
                }
            };
        "#;
        host.load_plugin(m, broker, src, "index.js").expect("load");

        let out_msg = host
            .dispatch_gateway_event(&gw_event("MESSAGE_CREATE", r#"{"seq":[]}"#))
            .expect("dispatch msg");
        assert_eq!(
            out_msg,
            GatewayInterceptOutcome::MutateJson(r#"{"seq":["w1","e2","w3"]}"#.to_owned())
        );

        let out_other = host
            .dispatch_gateway_event(&gw_event("GUILD_CREATE", r#"{"seq":[]}"#))
            .expect("dispatch guild");
        assert_eq!(
            out_other,
            GatewayInterceptOutcome::MutateJson(r#"{"seq":["w1","w3"]}"#.to_owned())
        );
    }

    #[test]
    fn gateway_index_fallback_hooks_and_listener_precedence() {
        let host = make_host();
        let perms = PluginPermission::GATEWAY_LISTEN | PluginPermission::GATEWAY_MUTATE;

        // 1. Empty subscribed_events -> wildcard hook.
        let mut m_empty = make_manifest("a-empty-hook", perms);
        m_empty.subscribed_events = Vec::new();
        let b_empty = PermissionBroker::from_manifest(&m_empty);
        host.load_plugin(
            m_empty,
            b_empty,
            r#"
            export default {
                onGatewayEvent(ev) {
                    const p = JSON.parse(ev.payload_json);
                    p.hits.push("empty-hook");
                    return { MutateJson: JSON.stringify(p) };
                }
            };
            "#,
            "index.js",
        )
        .expect("load empty-hook");

        // 2. Specific subscribed_events (lowercase) + dynamic listener precedence over hook.
        let mut m_prec = make_manifest("b-prec", perms);
        m_prec.subscribed_events = vec!["message_create".to_owned()];
        let b_prec = PermissionBroker::from_manifest(&m_prec);
        host.load_plugin(
            m_prec,
            b_prec,
            r#"
            export default {
                start(ctx) {
                    globalThis.__ctx = ctx;
                    globalThis.__lid = ctx.gateway.on("MESSAGE_CREATE", (raw) => {
                        const ev = JSON.parse(raw);
                        const p = JSON.parse(ev.payload_json);
                        p.hits.push("listener");
                        return { MutateJson: JSON.stringify(p) };
                    });
                },
                onGatewayEvent(ev) {
                    const p = JSON.parse(ev.payload_json);
                    p.hits.push("fallback-hook");
                    return { MutateJson: JSON.stringify(p) };
                }
            };
            "#,
            "index.js",
        )
        .expect("load prec");

        // Listener takes precedence over onGatewayEvent.
        let out = host
            .dispatch_gateway_event(&gw_event("MESSAGE_CREATE", r#"{"hits":[]}"#))
            .expect("dispatch with listener");
        assert_eq!(
            out,
            GatewayInterceptOutcome::MutateJson(r#"{"hits":["empty-hook","listener"]}"#.to_owned())
        );

        // Unrelated event only hits the wildcard empty-subscribed_events hook.
        let out_other = host
            .dispatch_gateway_event(&gw_event("TYPING_START", r#"{"hits":[]}"#))
            .expect("dispatch other");
        assert_eq!(
            out_other,
            GatewayInterceptOutcome::MutateJson(r#"{"hits":["empty-hook"]}"#.to_owned())
        );

        // Removing the listener via ctx.gateway.off restores onGatewayEvent fallback.
        host.eval_plugin_script("b-prec", "__ctx.gateway.off(__lid)")
            .expect("off listener");
        let out_after_off = host
            .dispatch_gateway_event(&gw_event("MESSAGE_CREATE", r#"{"hits":[]}"#))
            .expect("dispatch after off");
        assert_eq!(
            out_after_off,
            GatewayInterceptOutcome::MutateJson(
                r#"{"hits":["empty-hook","fallback-hook"]}"#.to_owned()
            )
        );
    }

    #[test]
    fn gateway_index_dynamic_on_off_and_reentrant_mutation() {
        let host = make_host();
        let perms = PluginPermission::GATEWAY_LISTEN | PluginPermission::GATEWAY_MUTATE;
        let m = make_manifest("reentrant-plugin", perms);
        let broker = PermissionBroker::from_manifest(&m);

        let src = r#"
            export default {
                start(ctx) {
                    globalThis.__ctx = ctx;
                    globalThis.__firstId = ctx.gateway.on("MESSAGE_CREATE", (raw) => {
                        const ev = JSON.parse(raw);
                        const p = JSON.parse(ev.payload_json);
                        p.steps.push("first");
                        // Re-entrantly remove self and register a new listener during dispatch.
                        ctx.gateway.off(globalThis.__firstId);
                        ctx.gateway.on("MESSAGE_CREATE", (raw2) => {
                            const ev2 = JSON.parse(raw2);
                            const p2 = JSON.parse(ev2.payload_json);
                            p2.steps.push("second");
                            return { MutateJson: JSON.stringify(p2) };
                        });
                        return { MutateJson: JSON.stringify(p) };
                    });
                }
            };
        "#;
        host.load_plugin(m, broker, src, "index.js").expect("load");

        // First dispatch fires "first" and swaps listeners without deadlocking.
        let out1 = host
            .dispatch_gateway_event(&gw_event("MESSAGE_CREATE", r#"{"steps":[]}"#))
            .expect("dispatch 1");
        assert_eq!(
            out1,
            GatewayInterceptOutcome::MutateJson(r#"{"steps":["first"]}"#.to_owned())
        );

        // Second dispatch fires "second" only.
        let out2 = host
            .dispatch_gateway_event(&gw_event("MESSAGE_CREATE", r#"{"steps":[]}"#))
            .expect("dispatch 2");
        assert_eq!(
            out2,
            GatewayInterceptOutcome::MutateJson(r#"{"steps":["second"]}"#.to_owned())
        );

        // Dynamic registration on a brand new event after startup.
        host.eval_plugin_script(
            "reentrant-plugin",
            r#"
            globalThis.__dynId = __ctx.gateway.on("REACTION_ADD", (raw) => {
                const ev = JSON.parse(raw);
                const p = JSON.parse(ev.payload_json);
                p.steps.push("dynamic");
                return { MutateJson: JSON.stringify(p) };
            });
            "#,
        )
        .expect("dynamic on");

        let out3 = host
            .dispatch_gateway_event(&gw_event("REACTION_ADD", r#"{"steps":[]}"#))
            .expect("dispatch dynamic");
        assert_eq!(
            out3,
            GatewayInterceptOutcome::MutateJson(r#"{"steps":["dynamic"]}"#.to_owned())
        );

        // Dynamic removal cleans up the bucket.
        host.eval_plugin_script("reentrant-plugin", "__ctx.gateway.off(__dynId)")
            .expect("dynamic off");
        dispatch_metrics::reset();
        let out4 = host
            .dispatch_gateway_event(&gw_event("REACTION_ADD", r#"{"steps":[]}"#))
            .expect("dispatch after dynamic off");
        assert_eq!(out4, GatewayInterceptOutcome::Pass);
        assert_eq!(dispatch_metrics::snapshot(), (0, 0));
    }

    #[test]
    fn gateway_index_failed_staging_cleanup_reload_and_unload() {
        let host = make_host();
        let perms = PluginPermission::GATEWAY_LISTEN | PluginPermission::GATEWAY_MUTATE;

        // 1. Failed load must not leak into gateway_index.
        let m_fail = make_manifest("fail-plugin", perms);
        let b_fail = PermissionBroker::from_manifest(&m_fail);
        let err = host.load_plugin(
            m_fail,
            b_fail,
            r#"
            export default {
                start(ctx) {
                    ctx.gateway.on("MESSAGE_CREATE", () => "Drop");
                    throw new Error("boom during staging");
                }
            };
            "#,
            "index.js",
        );
        assert!(err.is_err());
        dispatch_metrics::reset();
        let out = host
            .dispatch_gateway_event(&gw_event("MESSAGE_CREATE", "{}"))
            .expect("dispatch after failed load");
        assert_eq!(out, GatewayInterceptOutcome::Pass);
        assert_eq!(dispatch_metrics::snapshot(), (0, 0));

        // 2. Load valid plugin v1 listening on MESSAGE_CREATE.
        let m = make_manifest("lifecycle-plugin", perms);
        let b = PermissionBroker::from_manifest(&m);
        host.load_plugin(
            m,
            b,
            r#"
            export default {
                start(ctx) {
                    ctx.gateway.on("MESSAGE_CREATE", () => ({ MutateJson: '{"v":1}' }));
                }
            };
            "#,
            "index.js",
        )
        .expect("load v1");

        // 3. Failed reload must keep v1 intact and not leak failed staging listeners.
        let reload_err = host.reload_plugin(
            "lifecycle-plugin",
            r#"
            export default {
                start(ctx) {
                    ctx.gateway.on("TYPING_START", () => "Drop");
                    throw new Error("reload failed");
                }
            };
            "#,
            "index.js",
        );
        assert!(reload_err.is_err());
        assert_eq!(
            host.dispatch_gateway_event(&gw_event("MESSAGE_CREATE", "{}"))
                .expect("v1 still active"),
            GatewayInterceptOutcome::MutateJson(r#"{"v":1}"#.to_owned())
        );
        dispatch_metrics::reset();
        assert_eq!(
            host.dispatch_gateway_event(&gw_event("TYPING_START", "{}"))
                .expect("failed staging not indexed"),
            GatewayInterceptOutcome::Pass
        );
        assert_eq!(dispatch_metrics::snapshot(), (0, 0));

        // 4. Successful reload replaces MESSAGE_CREATE with GUILD_CREATE.
        host.reload_plugin(
            "lifecycle-plugin",
            r#"
            export default {
                start(ctx) {
                    ctx.gateway.on("GUILD_CREATE", () => ({ MutateJson: '{"v":2}' }));
                }
            };
            "#,
            "index.js",
        )
        .expect("reload v2");
        dispatch_metrics::reset();
        assert_eq!(
            host.dispatch_gateway_event(&gw_event("MESSAGE_CREATE", "{}"))
                .expect("old event removed"),
            GatewayInterceptOutcome::Pass
        );
        assert_eq!(dispatch_metrics::snapshot(), (0, 0));
        assert_eq!(
            host.dispatch_gateway_event(&gw_event("GUILD_CREATE", "{}"))
                .expect("new event active"),
            GatewayInterceptOutcome::MutateJson(r#"{"v":2}"#.to_owned())
        );

        // 5. Unload removes from index and releases Context / PluginHostState (no Arc cycle).
        let (weak_ctx, weak_state) = {
            let plugins = host.plugins.lock();
            let p = plugins.get("lifecycle-plugin").expect("loaded");
            (Arc::downgrade(&p.context), Arc::downgrade(&p.host_state))
        };
        host.unload_plugin("lifecycle-plugin").expect("unload");
        dispatch_metrics::reset();
        assert_eq!(
            host.dispatch_gateway_event(&gw_event("GUILD_CREATE", "{}"))
                .expect("dispatch after unload"),
            GatewayInterceptOutcome::Pass
        );
        assert_eq!(dispatch_metrics::snapshot(), (0, 0));
        assert!(weak_ctx.upgrade().is_none(), "context leaked after unload");
        assert!(weak_state.upgrade().is_none(), "host_state leaked after unload");
    }

    #[test]
    fn gateway_index_unmatched_scales_with_many_plugins_without_locking_plugins_or_listeners() {
        let host = make_host();
        let perms = PluginPermission::GATEWAY_LISTEN | PluginPermission::GATEWAY_MUTATE;

        for i in 0..25 {
            let id = format!("many-plugin-{i:02}");
            let m = make_manifest(&id, perms);
            let b = PermissionBroker::from_manifest(&m);
            let src = format!(
                r#"
                export default {{
                    start(ctx) {{
                        ctx.gateway.on("CUSTOM_EVENT_{i}", () => null);
                    }}
                }};
                "#
            );
            host.load_plugin(m, b, &src, "index.js").expect("load");
        }
        // Unload 5 plugins to verify unloaded plugins are never touched.
        for i in 0..5 {
            host.unload_plugin(&format!("many-plugin-{i:02}"))
                .expect("unload");
        }

        // Hold `host.plugins` AND every loaded plugin's `gateway_listeners` mutex on this thread
        // while dispatching an unmatched event. Because parking_lot::Mutex is non-reentrant, this
        // proves unmatched dispatch acquires zero locks on `JsHost::plugins` or `gateway_listeners`.
        let plugins_guard = host.plugins.lock();
        let listener_guards: Vec<_> = plugins_guard
            .values()
            .map(|p| p.host_state.gateway_listeners.lock())
            .collect();
        assert_eq!(listener_guards.len(), 20);

        dispatch_metrics::reset();
        let outcome = host
            .dispatch_gateway_event(&gw_event("PRESENCE_UPDATE", r#"{"status":"online"}"#))
            .expect("unmatched dispatch");
        assert_eq!(outcome, GatewayInterceptOutcome::Pass);
        assert_eq!(dispatch_metrics::snapshot(), (0, 0));

        drop(listener_guards);
        drop(plugins_guard);

        // Matched event for an active plugin still works, while unloaded plugin's event is ignored.
        dispatch_metrics::reset();
        assert_eq!(
            host.dispatch_gateway_event(&gw_event("CUSTOM_EVENT_0", "{}"))
                .expect("unloaded event"),
            GatewayInterceptOutcome::Pass
        );
        assert_eq!(dispatch_metrics::snapshot(), (0, 0));

        dispatch_metrics::reset();
        assert_eq!(
            host.dispatch_gateway_event(&gw_event("CUSTOM_EVENT_10", "{}"))
                .expect("active event"),
            GatewayInterceptOutcome::Pass
        );
        assert_eq!(dispatch_metrics::snapshot(), (1, 1));
    }
}
