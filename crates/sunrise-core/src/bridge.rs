mod account;
mod decorate;
mod loaded;
mod removed;
mod media;
mod presences;
mod voice;

use dashmap::DashMap;
use parking_lot::{Mutex, RwLock};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use sunrise_abi::{
    ActionKeybindRegistry, BridgeError, ChannelRecord, ChatbarButtonSpec, CommandDef,
    CompiledStylesheet, ContextMenuItemSpec, EndpointRuleSpec, ExprValue, GatewayEvent,
    GatewayInterceptOutcome, GuiMutationAction, GuiMutationRule, GuiSelector, GuildRecord,
    KeybindDef, LocatorTable, MemberRecord, MessageBox, MessageEdit, MessageRecord, MetaStore,
    ModalSpec, ReplyMove,
    NoticeRequest, PluginNotifier, PluginSettingDef, PluginSettingsSectionSpec, PresenceRecord,
    ReadStateRecord, RelationshipRecord, RestDispatcher, RestRequest, RestResponse,
    SettingOptionType, ShadowStoreReader, ShadowStoreStats, Shortcut, SlotCommitBatch, SlotCommitSink, SlotDiagnostics,
    SlotStatus, Snowflake, StorageProvider, StylesheetRegistry, SyntheticGatewayInjector,
    SyntheticReplayRequest, TemplateDef, TitleBarButtonSpec, TypingRecord, UiNode, UiOp, UserRecord,
    VoiceStateRecord,
};
use sunrise_data::{
    DEFAULT_PLUGIN_QUOTA_BYTES, DataError, GatewayPipeline, RateLimitTracker, RestPipeline,
    RestTransport, ShadowStore, SunriseStorageBundle, TelemetryBlocker, TokenBlindRestClient,
};
use sunrise_gpui::GpuiSubsystem;
use sunrise_gpui::assets::{register_plugin_svg_asset, unregister_plugin_assets};
use sunrise_gpui::chatbar::ChatbarButtonSpec as GpuiChatbarButtonSpec;
use sunrise_gpui::dom_mutations::{
    ElementSelector as GpuiElementSelector, GuiMutationOp as GpuiGuiMutationOp,
    GuiMutationRule as GpuiGuiMutationRule,
};
use sunrise_gpui::interaction::register_handler_owner;
use sunrise_gpui::chat_reply::move_reply;
use sunrise_gpui::decorate::global_decorations;
use sunrise_gpui::keybinds::{Keybind, set_keybinds};
use sunrise_gpui::native_settings::invalidate_phoenix_window;
use sunrise_gpui::redraw::redraw_with_new_sizes;
use sunrise_gpui::slots::MapTemplateContext;
use sunrise_gpui::splicer::{ContextMenuItem as GpuiContextMenuItem, PhoenixHostOps};
use sunrise_gpui::title_bar_buttons;
use sunrise_hooks::cached_servers::CachedRow;
use sunrise_hooks::{
    ActionCtorFn, ActionListRegistrar, SyntheticReplayQueue, clear_plugin_endpoint_rules,
    remove_endpoint_rule, upsert_endpoint_rule,
};
use sunrise_runtime::{FastMetaStore, IpcRpcClient, parse_expr_value_json};

use crate::error::CoreError;

const MAX_RETAINED_NOTICES: usize = 256;
const MAX_RETAINED_LOGS: usize = 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginLogEntry {
    pub plugin_id: String,
    pub level: String,
    pub message: String,
}

pub struct OfflineRestTransport;

impl RestTransport for OfflineRestTransport {
    fn send(
        &self,
        request: &RestRequest,
        _host_headers: &BTreeMap<String, String>,
    ) -> Result<RestResponse, DataError> {
        Err(DataError::Proxy(format!(
            "offline rest transport rejected {} {}",
            request.method.as_str(),
            request.path
        )))
    }
}

pub struct SunriseBridgeConfig {
    pub data_dir: PathBuf,
    pub kv_quota_bytes: u64,
    pub locators: LocatorTable,
    pub host_ops: Option<Arc<dyn PhoenixHostOps>>,
    pub rest_transport: Option<Arc<dyn RestTransport>>,
    pub rpc: Option<Arc<IpcRpcClient>>,
    pub live_gateway_replay: bool,
    pub telemetry_blocker_enabled: bool,
}

impl SunriseBridgeConfig {
    pub fn headless(data_dir: impl Into<PathBuf>) -> Self {
        let mut locators = LocatorTable::default();
        locators.set_caps(sunrise_abi::SunriseCaps::all());
        Self {
            data_dir: data_dir.into(),
            kv_quota_bytes: DEFAULT_PLUGIN_QUOTA_BYTES,
            locators,
            host_ops: None,
            rest_transport: None,
            rpc: None,
            live_gateway_replay: false,
            telemetry_blocker_enabled: true,
        }
    }
}

pub struct SunriseHostBridge {
    shadow_store: Arc<ShadowStore>,
    loaded: loaded::LoadedMessageQueue,
    told_deletes: removed::ToldDeletes,
    presence_watchers: presences::PresenceWatchers,
    meta_json: DashMap<(String, Snowflake), BTreeMap<String, String>>,
    fast_meta: Arc<FastMetaStore>,
    runtime_meta: RwLock<Option<Arc<FastMetaStore>>>,
    plugin_settings: DashMap<String, BTreeMap<String, serde_json::Value>>,
    gpui: Arc<GpuiSubsystem>,
    storage: Arc<SunriseStorageBundle>,
    telemetry_blocker: Arc<TelemetryBlocker>,
    rest_pipeline: Arc<RestPipeline>,
    rate_limits: Arc<RateLimitTracker>,
    rest_client: Arc<TokenBlindRestClient>,
    gateway_pipeline: Arc<GatewayPipeline>,
    synthetic_replay_queue: SyntheticReplayQueue,
    live_gateway_replay: AtomicBool,
    action_registrar: RwLock<Option<Arc<ActionListRegistrar>>>,
    keybinds: RwLock<Vec<KeybindDef>>,
    commands: RwLock<BTreeMap<String, CommandDef>>,
    rpc: Arc<IpcRpcClient>,
    notices: Mutex<Vec<NoticeRequest>>,
    logs: Mutex<Vec<PluginLogEntry>>,
    plugin_settings_sections: RwLock<Vec<PluginSettingsSectionSpec>>,
    plugin_settings_schemas: DashMap<String, Vec<PluginSettingDef>>,
    plugin_svg_assets: RwLock<BTreeMap<String, Vec<String>>>,
    stylesheet_owners: RwLock<BTreeMap<String, Option<String>>>,
}

impl SunriseHostBridge {
    pub fn new(config: SunriseBridgeConfig) -> Result<Self, CoreError> {
        let shadow_store = Arc::new(ShadowStore::new());
        let fast_meta = Arc::new(FastMetaStore::new());
        let gpui = Arc::new(GpuiSubsystem::new(config.locators, config.host_ops));
        let storage = Arc::new(SunriseStorageBundle::open(
            &config.data_dir,
            config.kv_quota_bytes,
        )?);
        let telemetry_blocker = Arc::new(TelemetryBlocker::new());
        telemetry_blocker.set_enabled(config.telemetry_blocker_enabled);
        let rest_pipeline = Arc::new(RestPipeline::with_telemetry_blocker(
            telemetry_blocker.clone(),
        ));
        let rate_limits = Arc::new(RateLimitTracker::new());
        let transport: Arc<dyn RestTransport> = config
            .rest_transport
            .unwrap_or_else(|| Arc::new(OfflineRestTransport));
        let rest_client = Arc::new(TokenBlindRestClient::new(
            transport,
            rest_pipeline.clone(),
            rate_limits.clone(),
        ));
        let gateway_pipeline = Arc::new(GatewayPipeline::default());
        let synthetic_replay_queue = SyntheticReplayQueue::global();
        let rpc = config.rpc.unwrap_or_else(|| Arc::new(IpcRpcClient::auto()));

        Ok(Self {
            shadow_store,
            loaded: loaded::LoadedMessageQueue::default(),
            told_deletes: removed::ToldDeletes::default(),
            presence_watchers: presences::PresenceWatchers::default(),
            meta_json: DashMap::new(),
            fast_meta,
            runtime_meta: RwLock::new(None),
            plugin_settings: DashMap::new(),
            gpui,
            storage,
            telemetry_blocker,
            rest_pipeline,
            rate_limits,
            rest_client,
            gateway_pipeline,
            synthetic_replay_queue,
            live_gateway_replay: AtomicBool::new(config.live_gateway_replay),
            action_registrar: RwLock::new(None),
            keybinds: RwLock::new(Vec::new()),
            commands: RwLock::new(BTreeMap::new()),
            rpc,
            notices: Mutex::new(Vec::new()),
            logs: Mutex::new(Vec::new()),
            plugin_settings_sections: RwLock::new(Vec::new()),
            plugin_settings_schemas: DashMap::new(),
            plugin_svg_assets: RwLock::new(BTreeMap::new()),
            stylesheet_owners: RwLock::new(BTreeMap::new()),
        })
    }

    pub fn shadow_store(&self) -> &Arc<ShadowStore> {
        &self.shadow_store
    }

    pub fn fast_meta(&self) -> &Arc<FastMetaStore> {
        &self.fast_meta
    }

    pub fn gpui(&self) -> &Arc<GpuiSubsystem> {
        &self.gpui
    }

    pub fn storage(&self) -> &Arc<SunriseStorageBundle> {
        &self.storage
    }

    pub fn telemetry_blocker(&self) -> &Arc<TelemetryBlocker> {
        &self.telemetry_blocker
    }

    pub fn rest_pipeline(&self) -> &Arc<RestPipeline> {
        &self.rest_pipeline
    }

    pub fn rate_limits(&self) -> &Arc<RateLimitTracker> {
        &self.rate_limits
    }

    pub fn rest_client(&self) -> &Arc<TokenBlindRestClient> {
        &self.rest_client
    }

    pub fn gateway_pipeline(&self) -> &Arc<GatewayPipeline> {
        &self.gateway_pipeline
    }

    pub fn synthetic_replay_queue(&self) -> &SyntheticReplayQueue {
        &self.synthetic_replay_queue
    }

    pub fn rpc(&self) -> &Arc<IpcRpcClient> {
        &self.rpc
    }

    pub fn attach_runtime_meta(&self, meta: Arc<FastMetaStore>) {
        for entry in self.plugin_settings.iter() {
            for (key, value) in entry.value() {
                meta.set_setting_value(entry.key(), key, json_to_expr_value(value));
            }
        }
        for entry in self.meta_json.iter() {
            let (scope, id) = entry.key();
            for (key, value_json) in entry.value() {
                meta.set_meta_json(scope, *id, key, value_json);
            }
        }
        *self.runtime_meta.write() = Some(meta);
    }

    pub fn attach_action_registrar(&self, registrar: Arc<ActionListRegistrar>) {
        *self.action_registrar.write() = Some(registrar);
    }

    pub fn register_native_action(&self, ctor: ActionCtorFn) -> Result<(), CoreError> {
        let guard = self.action_registrar.read();
        let Some(registrar) = guard.as_ref() else {
            return Err(CoreError::NotInitialized);
        };
        registrar.register_action(ctor)?;
        Ok(())
    }

    pub fn set_live_gateway_replay(&self, enabled: bool) {
        self.live_gateway_replay.store(enabled, Ordering::Release);
    }

    pub fn sync_plugin_setting(&self, plugin_id: &str, key: &str, value: serde_json::Value) {
        let expr_val = json_to_expr_value(&value);
        self.plugin_settings
            .entry(plugin_id.to_owned())
            .or_default()
            .insert(key.to_owned(), value);
        self.fast_meta
            .set_setting_value(plugin_id, key, expr_val.clone());
        if let Some(rt_meta) = self.runtime_meta.read().as_ref() {
            rt_meta.set_setting_value(plugin_id, key, expr_val);
        }
    }

    pub fn get_plugin_settings(&self, plugin_id: &str) -> BTreeMap<String, serde_json::Value> {
        self.plugin_settings
            .get(plugin_id)
            .map(|m| m.value().clone())
            .unwrap_or_default()
    }

    pub fn build_template_context(&self, slot_id: &str, target_id: Snowflake) -> MapTemplateContext {
        let mut ctx = MapTemplateContext::default();
        for entry in self.meta_json.iter() {
            if entry.key().1 == target_id {
                for (k, raw_json) in entry.value() {
                    ctx.meta.insert(k.clone(), parse_expr_value_json(raw_json));
                }
            }
        }
        for entry in self.plugin_settings.iter() {
            for (k, v) in entry.value() {
                ctx.settings.insert(k.clone(), json_to_expr_value(v));
            }
        }
        ctx.store_fields.insert(
            "message.deleted".to_owned(),
            ExprValue::Bool(self.shadow_store.is_message_deleted(target_id)),
        );
        if let Some(msg) = self.shadow_store.get_message(target_id) {
            ctx.store_fields.insert(
                "message.author_id".to_owned(),
                ExprValue::Int(msg.author_id as i64),
            );
            ctx.store_fields.insert(
                "message.channel_id".to_owned(),
                ExprValue::Int(msg.channel_id as i64),
            );
            ctx.store_fields.insert(
                "message.edited".to_owned(),
                ExprValue::Bool(msg.edited_timestamp.is_some()),
            );
            if let Some(author) = self.shadow_store.get_user(msg.author_id) {
                ctx.store_fields
                    .insert("author.bot".to_owned(), ExprValue::Bool(author.bot));
                ctx.store_fields.insert(
                    "author.username".to_owned(),
                    ExprValue::Str(author.username),
                );
            }
        }
        if let Some(user) = self.shadow_store.get_user(target_id) {
            ctx.store_fields
                .insert("user.bot".to_owned(), ExprValue::Bool(user.bot));
            ctx.store_fields
                .insert("user.username".to_owned(), ExprValue::Str(user.username));
        }
        if let Some(presence) = self.shadow_store.get_presence(target_id) {
            ctx.store_fields.insert(
                "presence.status".to_owned(),
                ExprValue::Str(presence.status),
            );
        }
        ctx.store_fields
            .insert("slot.id".to_owned(), ExprValue::Str(slot_id.to_owned()));
        ctx
    }

    pub fn read_login_event(&self, name: &str, json: &str) {
        if let Err(err) = self.shadow_store.ingest_event(name, json) {
            tracing::warn!(error = %err, event = name, "the store cannot read what Discord got at login");
        }
        self.tell_changed_presences();
        self.gateway_pipeline.process_inbound(&GatewayEvent {
            name: name.to_owned(),
            domain_id: 0,
            payload_json: "{}".to_owned(),
            seq: None,
            synthetic: false,
        });
    }

    pub fn take_cached_row(&self, row: CachedRow<'_>) {
        let result = match row {
            CachedRow::Server { id, json } => self.shadow_store.ingest_cached_server(id, json),
            CachedRow::Channel { json } => self.shadow_store.ingest_cached_channel(json),
        };
        if let Err(err) = result {
            tracing::debug!(error = %err, "the store cannot read a row of Discord's cache");
        }
    }

    pub fn dispatch_inbound_gateway(
        &self,
        event: &GatewayEvent,
    ) -> (GatewayInterceptOutcome, Option<GatewayEvent>) {
        if sunrise_abi::is_login_event(&event.name) {
            self.read_login_event(&event.name, &event.payload_json);
            return (GatewayInterceptOutcome::Pass, Some(event.clone()));
        }
        if event.name.starts_with("MESSAGE_") {
            self.store_loaded_messages();
        }
        if event.name == "MESSAGE_DELETE" {
            let deleted = serde_json::from_str::<serde_json::Value>(&event.payload_json).ok();
            let id = deleted.and_then(|deleted| deleted["id"].as_str()?.parse().ok());
            if let Some(id) = id {
                let answer = self.told_deletes.once(id, || self.tell_plugins(event));
                return answer.unwrap_or_else(|| (GatewayInterceptOutcome::Pass, Some(event.clone())));
            }
        }
        self.tell_plugins(event)
    }

    fn tell_plugins(
        &self,
        event: &GatewayEvent,
    ) -> (GatewayInterceptOutcome, Option<GatewayEvent>) {
        let (outcome, effective) = self.gateway_pipeline.process_inbound(event);
        match &effective {
            Some(ev) => {
                let _ = self.shadow_store.ingest_gateway_event(ev);
            }
            None => {
                if event.name.eq_ignore_ascii_case("MESSAGE_DELETE")
                    || event.name.eq_ignore_ascii_case("MESSAGE_DELETE_BULK")
                {
                    let _ = self.shadow_store.ingest_gateway_event(event);
                }
            }
        }
        self.tell_changed_presences();
        (outcome, effective)
    }

    pub fn notices(&self) -> Vec<NoticeRequest> {
        self.notices.lock().clone()
    }

    pub fn plugin_logs(&self) -> Vec<PluginLogEntry> {
        self.logs.lock().clone()
    }

    pub fn keybinds(&self) -> Vec<KeybindDef> {
        self.keybinds.read().clone()
    }

    pub fn plugin_settings_sections(&self) -> Vec<PluginSettingsSectionSpec> {
        self.plugin_settings_sections.read().clone()
    }

    pub fn plugin_settings_schemas(&self, plugin_id: &str) -> Option<Vec<PluginSettingDef>> {
        self.plugin_settings_schemas
            .get(plugin_id)
            .map(|r| r.value().clone())
    }

    fn register_node_owners(plugin_id: &str, nodes: &[UiNode]) {
        for node in nodes {
            if let Some(hid) = node.on_click {
                register_handler_owner(hid, plugin_id);
            }
            if let Some(hid) = node.on_change {
                register_handler_owner(hid, plugin_id);
            }
        }
    }

    pub fn plugin_svg_assets(&self) -> BTreeMap<String, Vec<String>> {
        self.plugin_svg_assets.read().clone()
    }
}

pub fn json_to_expr_value(v: &serde_json::Value) -> ExprValue {
    match v {
        serde_json::Value::Null => ExprValue::Null,
        serde_json::Value::Bool(b) => ExprValue::Bool(*b),
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                ExprValue::Int(i)
            } else if let Some(f) = n.as_f64() {
                ExprValue::Float(f)
            } else {
                ExprValue::Null
            }
        }
        serde_json::Value::String(s) => ExprValue::Str(s.clone()),
        other => ExprValue::Str(other.to_string()),
    }
}

impl ShadowStoreReader for SunriseHostBridge {
    fn get_user(&self, user_id: Snowflake) -> Option<UserRecord> {
        self.shadow_store.get_user(user_id)
    }

    fn get_guild(&self, guild_id: Snowflake) -> Option<GuildRecord> {
        self.shadow_store.get_guild(guild_id)
    }

    fn get_channel(&self, channel_id: Snowflake) -> Option<ChannelRecord> {
        self.shadow_store.get_channel(channel_id)
    }

    fn get_member(&self, guild_id: Snowflake, user_id: Snowflake) -> Option<MemberRecord> {
        self.shadow_store.get_member(guild_id, user_id)
    }

    fn get_message(&self, message_id: Snowflake) -> Option<MessageRecord> {
        self.shadow_store.get_message(message_id)
    }

    fn get_voice_state(&self, user_id: Snowflake) -> Option<VoiceStateRecord> {
        self.shadow_store.get_voice_state(user_id)
    }

    fn current_call(&self) -> Option<sunrise_abi::CurrentCall> {
        self.shadow_store.current_call()
    }

    fn get_presence(&self, user_id: Snowflake) -> Option<PresenceRecord> {
        self.shadow_store.get_presence(user_id)
    }

    fn list_presences(&self) -> Vec<PresenceRecord> {
        self.shadow_store.list_presences()
    }

    fn get_relationships(&self) -> Vec<RelationshipRecord> {
        self.shadow_store.get_relationships()
    }

    fn is_message_deleted(&self, message_id: Snowflake) -> bool {
        self.shadow_store.is_message_deleted(message_id)
    }

    fn get_message_edits(&self, message_id: Snowflake) -> Vec<MessageEdit> {
        self.shadow_store.get_message_edits(message_id)
    }

    fn current_user_id(&self) -> Option<Snowflake> {
        self.shadow_store.current_user_id()
    }

    fn get_read_state(&self, channel_id: Snowflake) -> Option<ReadStateRecord> {
        self.shadow_store.get_read_state(channel_id)
    }

    fn get_typing(&self, channel_id: Snowflake) -> Vec<TypingRecord> {
        self.shadow_store.get_typing(channel_id)
    }

    fn stats(&self) -> ShadowStoreStats {
        self.shadow_store.stats()
    }
}

impl MetaStore for SunriseHostBridge {
    fn get_meta(&self, scope: &str, id: Snowflake, key: &str) -> Option<String> {
        self.meta_json
            .get(&(scope.to_owned(), id))
            .and_then(|map| map.get(key).cloned())
    }

    fn set_meta(
        &self,
        scope: &str,
        id: Snowflake,
        key: &str,
        value_json: &str,
    ) -> Result<(), BridgeError> {
        self.meta_json
            .entry((scope.to_owned(), id))
            .or_default()
            .insert(key.to_owned(), value_json.to_owned());
        self.fast_meta.set_meta_json(scope, id, key, value_json);
        if let Some(rt_meta) = self.runtime_meta.read().as_ref() {
            rt_meta.set_meta_json(scope, id, key, value_json);
        }
        Ok(())
    }

    fn remove_meta(&self, scope: &str, id: Snowflake, key: &str) -> Result<(), BridgeError> {
        if let Some(mut entry) = self.meta_json.get_mut(&(scope.to_owned(), id)) {
            entry.remove(key);
        }
        self.fast_meta.remove_meta(scope, id, key);
        if let Some(rt_meta) = self.runtime_meta.read().as_ref() {
            rt_meta.remove_meta(scope, id, key);
        }
        Ok(())
    }

    fn snapshot_meta(&self, scope: &str, id: Snowflake) -> BTreeMap<String, String> {
        self.meta_json
            .get(&(scope.to_owned(), id))
            .map(|entry| entry.value().clone())
            .unwrap_or_default()
    }
}

impl SlotCommitSink for SunriseHostBridge {
    fn commit_slot_batch(&self, batch: SlotCommitBatch) -> Result<(), BridgeError> {
        for op in &batch.ops {
            match op {
                UiOp::ReplaceTree { nodes, .. } => {
                    Self::register_node_owners(&batch.plugin_id, nodes);
                }
                UiOp::UpsertNode(node) => {
                    Self::register_node_owners(&batch.plugin_id, std::slice::from_ref(node));
                }
                UiOp::RemoveNode(_) | UiOp::PatchStyle { .. } | UiOp::SetChildren { .. } => {}
            }
        }
        self.gpui.commit_slot_batch(batch)
    }

    fn mount_template(&self, template: TemplateDef) -> Result<(), BridgeError> {
        if let Some(hid) = template.on_click {
            register_handler_owner(hid, &template.plugin_id);
        }
        self.gpui.mount_template(template)
    }

    fn unmount_plugin_slots(&self, plugin_id: &str) -> Result<(), BridgeError> {
        self.gpui.unmount_plugin_slots(plugin_id)
    }

    fn unmount_slot_target(
        &self,
        plugin_id: &str,
        slot_id: &str,
        target_id: Option<Snowflake>,
    ) -> Result<(), BridgeError> {
        self.gpui.unmount_slot_target(plugin_id, slot_id, target_id)
    }

    fn slot_status(&self, slot_id: &str) -> SlotStatus {
        self.gpui.slot_status(slot_id)
    }

    fn slot_diagnostics(&self) -> Vec<SlotDiagnostics> {
        self.gpui.slot_diagnostics()
    }

    fn upsert_gui_mutation(&self, rule: GuiMutationRule) -> Result<(), BridgeError> {
        let selector = match rule.selector {
            GuiSelector::Exact(s) => GpuiElementSelector::exact(&s),
            GuiSelector::Prefix(s) => GpuiElementSelector::Prefix(s),
            GuiSelector::Contains(s) => GpuiElementSelector::Contains(s),
        };
        let op = match rule.action {
            GuiMutationAction::Prepend { root, nodes } => {
                Self::register_node_owners(&rule.plugin_id, &nodes);
                let root_id = root.or_else(|| nodes.last().map(|n| n.id)).ok_or_else(|| {
                    BridgeError::InvalidArgument("prepend rule requires at least one node".to_owned())
                })?;
                GpuiGuiMutationOp::Prepend {
                    root: root_id,
                    nodes,
                }
            }
            GuiMutationAction::Append { root, nodes } => {
                Self::register_node_owners(&rule.plugin_id, &nodes);
                let root_id = root.or_else(|| nodes.last().map(|n| n.id)).ok_or_else(|| {
                    BridgeError::InvalidArgument("append rule requires at least one node".to_owned())
                })?;
                GpuiGuiMutationOp::Append {
                    root: root_id,
                    nodes,
                }
            }
            GuiMutationAction::ReplaceChildren { root, nodes } => {
                Self::register_node_owners(&rule.plugin_id, &nodes);
                let root_id = root.or_else(|| nodes.last().map(|n| n.id)).ok_or_else(|| {
                    BridgeError::InvalidArgument(
                        "replaceChildren rule requires at least one node".to_owned(),
                    )
                })?;
                GpuiGuiMutationOp::ReplaceChildren {
                    root: root_id,
                    nodes,
                }
            }
            GuiMutationAction::RemoveChildren => GpuiGuiMutationOp::Remove,
            GuiMutationAction::Hide => GpuiGuiMutationOp::Hide,
            GuiMutationAction::PatchStyle { style } => GpuiGuiMutationOp::PatchStyle { style },
        };
        self.gpui.mutations.register_rule(GpuiGuiMutationRule {
            rule_id: rule.rule_id,
            plugin_id: rule.plugin_id,
            selector,
            op,
            priority: 0,
            enabled: true,
        });
        redraw_with_new_sizes();
        Ok(())
    }

    fn remove_gui_mutation(&self, plugin_id: &str, rule_id: &str) -> Result<(), BridgeError> {
        let owned = self
            .gpui
            .mutations
            .list_rules()
            .into_iter()
            .any(|r| r.rule_id == rule_id && r.plugin_id == plugin_id);
        if owned && self.gpui.mutations.unregister_rule(rule_id) {
            redraw_with_new_sizes();
        }
        Ok(())
    }

    fn clear_plugin_gui_mutations(&self, plugin_id: &str) -> Result<(), BridgeError> {
        global_decorations().remove_plugin(plugin_id);
        self.presence_watchers.remove_plugin(plugin_id);
        if self.gpui.mutations.unregister_plugin_rules(plugin_id) > 0 {
            redraw_with_new_sizes();
        }
        Ok(())
    }

    fn register_svg_asset(
        &self,
        plugin_id: &str,
        asset_path: &str,
        svg_bytes: Vec<u8>,
    ) -> Result<(), BridgeError> {
        if asset_path.trim().is_empty() || svg_bytes.is_empty() {
            return Err(BridgeError::InvalidArgument(
                "svg asset path and bytes must not be empty".to_owned(),
            ));
        }
        let (normalized, _) = register_plugin_svg_asset(plugin_id, asset_path, svg_bytes)
            .map_err(BridgeError::InvalidArgument)?;
        let mut assets = self.plugin_svg_assets.write();
        let entry = assets.entry(plugin_id.to_owned()).or_default();
        if !entry.iter().any(|p| p == &normalized) {
            entry.push(normalized);
        }
        Ok(())
    }

    fn unregister_plugin_svg_assets(&self, plugin_id: &str) -> Result<(), BridgeError> {
        let _ = unregister_plugin_assets(plugin_id);
        self.plugin_svg_assets.write().remove(plugin_id);
        Ok(())
    }

    fn upsert_chatbar_button(&self, spec: ChatbarButtonSpec) -> Result<(), BridgeError> {
        register_handler_owner(spec.handler_id, &spec.plugin_id);
        let label = spec
            .tooltip
            .split(':')
            .next()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&spec.button_id)
            .to_owned();
        self.gpui.chatbar.upsert_button(GpuiChatbarButtonSpec {
            id: spec.button_id,
            plugin_id: spec.plugin_id,
            label,
            tooltip: spec.tooltip,
            anchor: spec.anchor,
            icon_id: spec.icon_id,
            active_icon_id: spec.active_icon_id,
            svg_asset_path: spec.svg_asset_path,
            active_svg_asset_path: spec.active_svg_asset_path,
            active: spec.active,
            handler_id: Some(spec.handler_id),
            priority: 10,
        });
        invalidate_phoenix_window();
        Ok(())
    }

    fn remove_chatbar_button(&self, plugin_id: &str, button_id: &str) -> Result<(), BridgeError> {
        let owned = self
            .gpui
            .chatbar
            .list_buttons()
            .into_iter()
            .any(|b| b.id == button_id && b.plugin_id == plugin_id);
        if owned && self.gpui.chatbar.remove_button(button_id) {
            invalidate_phoenix_window();
        }
        Ok(())
    }

    fn clear_plugin_chatbar_buttons(&self, plugin_id: &str) -> Result<(), BridgeError> {
        if self.gpui.chatbar.unregister_plugin_buttons(plugin_id) > 0 {
            invalidate_phoenix_window();
        }
        Ok(())
    }

    fn upsert_title_bar_button(&self, spec: TitleBarButtonSpec) -> Result<(), BridgeError> {
        register_handler_owner(spec.handler_id, &spec.plugin_id);
        if let Some(outside) = spec.outside_handler_id {
            register_handler_owner(outside, &spec.plugin_id);
        }
        title_bar_buttons::upsert_title_bar_button(spec);
        Ok(())
    }

    fn remove_title_bar_button(&self, plugin_id: &str, button_id: &str) -> Result<(), BridgeError> {
        title_bar_buttons::remove_title_bar_button(plugin_id, button_id);
        Ok(())
    }

    fn clear_plugin_title_bar_buttons(&self, plugin_id: &str) -> Result<(), BridgeError> {
        title_bar_buttons::clear_title_bar_buttons(plugin_id);
        Ok(())
    }

    fn add_context_menu_item(&self, spec: ContextMenuItemSpec) -> Result<(), BridgeError> {
        register_handler_owner(spec.handler_id, &spec.plugin_id);
        self.gpui
            .splicer
            .register_context_menu_item(GpuiContextMenuItem {
                id: spec.item_id,
                plugin_id: spec.plugin_id,
                label: spec.label,
                danger: spec.danger,
                handler_id: spec.handler_id,
            });
        Ok(())
    }

    fn clear_plugin_context_menu_items(&self, plugin_id: &str) -> Result<(), BridgeError> {
        self.gpui.splicer.unregister_plugin_menu_items(plugin_id);
        Ok(())
    }

    fn register_settings_section(&self, spec: PluginSettingsSectionSpec) -> Result<(), BridgeError> {
        Self::register_node_owners(&spec.plugin_id, &spec.nodes);
        let mut guard = self.plugin_settings_sections.write();
        guard.retain(|s| !(s.plugin_id == spec.plugin_id && s.section_id == spec.section_id));
        guard.push(spec);
        Ok(())
    }

    fn clear_plugin_settings_sections(&self, plugin_id: &str) -> Result<(), BridgeError> {
        self.plugin_settings_sections
            .write()
            .retain(|s| s.plugin_id != plugin_id);
        Ok(())
    }

    fn register_settings_schema(
        &self,
        plugin_id: &str,
        defs: Vec<PluginSettingDef>,
    ) -> Result<(), BridgeError> {
        let mut defaults = BTreeMap::new();
        // A button has no value, only something to do.
        let with_value = defs
            .iter()
            .filter(|d| d.option_type != SettingOptionType::Button);
        for def in with_value {
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(&def.default_json) {
                defaults.insert(def.key.clone(), val);
            }
        }
        let mut entry = self.plugin_settings.entry(plugin_id.to_owned()).or_default();
        for (k, v) in defaults {
            entry.entry(k).or_insert(v);
        }
        drop(entry);
        self.plugin_settings_schemas.insert(plugin_id.to_owned(), defs);
        Ok(())
    }

    fn clear_settings_schema(&self, plugin_id: &str) -> Result<(), BridgeError> {
        self.plugin_settings_schemas.remove(plugin_id);
        Ok(())
    }

    fn upsert_endpoint_rule(&self, rule: EndpointRuleSpec) -> Result<(), BridgeError> {
        upsert_endpoint_rule(rule);
        Ok(())
    }

    fn remove_endpoint_rule(&self, plugin_id: &str, rule_id: &str) -> Result<(), BridgeError> {
        let _ = remove_endpoint_rule(plugin_id, rule_id);
        Ok(())
    }

    fn clear_plugin_endpoint_rules(&self, plugin_id: &str) -> Result<(), BridgeError> {
        let _ = clear_plugin_endpoint_rules(plugin_id);
        Ok(())
    }

    fn open_modal(&self, modal: ModalSpec) -> Result<(), BridgeError> {
        Self::register_node_owners(&modal.plugin_id, &modal.body_nodes);
        Self::register_node_owners(&modal.plugin_id, &modal.footer_nodes);
        if let Some(hid) = modal.on_close {
            register_handler_owner(hid, &modal.plugin_id);
        }
        self.gpui.open_modal(modal)
    }

    fn close_modal(&self, plugin_id: &str, modal_id: Option<&str>) -> Result<(), BridgeError> {
        self.gpui.close_modal(plugin_id, modal_id)
    }

    fn clear_plugin_modals(&self, plugin_id: &str) -> Result<(), BridgeError> {
        self.gpui.clear_plugin_modals(plugin_id)
    }
}

impl StylesheetRegistry for SunriseHostBridge {
    fn upsert_stylesheet(&self, sheet: CompiledStylesheet) -> Result<(), BridgeError> {
        let id = sheet.id.clone();
        self.gpui.upsert_stylesheet(sheet)?;
        self.stylesheet_owners.write().entry(id).or_insert(None);
        Ok(())
    }

    fn remove_stylesheet(&self, stylesheet_id: &str) -> Result<(), BridgeError> {
        self.gpui.remove_stylesheet(stylesheet_id)?;
        self.stylesheet_owners.write().remove(stylesheet_id);
        Ok(())
    }

    fn set_stylesheet_enabled(&self, stylesheet_id: &str, enabled: bool) -> Result<(), BridgeError> {
        self.gpui.set_stylesheet_enabled(stylesheet_id, enabled)
    }

    fn list_stylesheet_ids(&self) -> Vec<String> {
        self.gpui.list_stylesheet_ids()
    }

    fn upsert_plugin_stylesheet(
        &self,
        plugin_id: &str,
        mut sheet: CompiledStylesheet,
    ) -> Result<String, BridgeError> {
        let raw_id = sheet.id.trim().to_owned();
        let scoped_id = sunrise_abi::scope_plugin_stylesheet_id(plugin_id, &raw_id)?;
        {
            let owners = self.stylesheet_owners.read();
            if let Some(owner) = owners.get(&raw_id) {
                if owner.as_deref() != Some(plugin_id) {
                    return Err(BridgeError::PermissionDenied(format!(
                        "plugin '{plugin_id}' cannot overwrite stylesheet '{raw_id}'"
                    )));
                }
            }
            if let Some(owner) = owners.get(&scoped_id) {
                if owner.as_deref() != Some(plugin_id) {
                    return Err(BridgeError::PermissionDenied(format!(
                        "plugin '{plugin_id}' cannot overwrite stylesheet '{scoped_id}'"
                    )));
                }
            }
        }
        sheet.id = scoped_id.clone();
        self.gpui.upsert_stylesheet(sheet)?;
        self.stylesheet_owners
            .write()
            .insert(scoped_id.clone(), Some(plugin_id.to_owned()));
        Ok(scoped_id)
    }

    fn remove_plugin_stylesheet(
        &self,
        plugin_id: &str,
        stylesheet_id: &str,
    ) -> Result<(), BridgeError> {
        let raw_id = stylesheet_id.trim();
        let scoped_id = sunrise_abi::scope_plugin_stylesheet_id(plugin_id, raw_id)?;
        {
            let owners = self.stylesheet_owners.read();
            if let Some(owner) = owners.get(raw_id) {
                if owner.as_deref() != Some(plugin_id) {
                    return Err(BridgeError::PermissionDenied(format!(
                        "plugin '{plugin_id}' cannot remove stylesheet '{raw_id}'"
                    )));
                }
            }
            if let Some(owner) = owners.get(&scoped_id) {
                if owner.as_deref() != Some(plugin_id) {
                    return Err(BridgeError::PermissionDenied(format!(
                        "plugin '{plugin_id}' cannot remove stylesheet '{scoped_id}'"
                    )));
                }
            }
        }
        self.gpui.remove_stylesheet(&scoped_id)?;
        self.stylesheet_owners.write().remove(&scoped_id);
        Ok(())
    }

    fn set_plugin_stylesheet_enabled(
        &self,
        plugin_id: &str,
        stylesheet_id: &str,
        enabled: bool,
    ) -> Result<(), BridgeError> {
        let raw_id = stylesheet_id.trim();
        let scoped_id = sunrise_abi::scope_plugin_stylesheet_id(plugin_id, raw_id)?;
        {
            let owners = self.stylesheet_owners.read();
            if let Some(owner) = owners.get(raw_id) {
                if owner.as_deref() != Some(plugin_id) {
                    return Err(BridgeError::PermissionDenied(format!(
                        "plugin '{plugin_id}' cannot toggle stylesheet '{raw_id}'"
                    )));
                }
            }
            if let Some(owner) = owners.get(&scoped_id) {
                if owner.as_deref() != Some(plugin_id) {
                    return Err(BridgeError::PermissionDenied(format!(
                        "plugin '{plugin_id}' cannot toggle stylesheet '{scoped_id}'"
                    )));
                }
            }
        }
        self.gpui.set_stylesheet_enabled(&scoped_id, enabled)
    }
}

impl StorageProvider for SunriseHostBridge {
    fn kv_get(&self, namespace: &str, key: &str) -> Result<Option<String>, BridgeError> {
        self.storage.kv_get(namespace, key)
    }

    fn kv_set(
        &self,
        namespace: &str,
        key: &str,
        value_json: &str,
        ttl_secs: Option<u64>,
    ) -> Result<(), BridgeError> {
        self.storage.kv_set(namespace, key, value_json, ttl_secs)
    }

    fn kv_delete(&self, namespace: &str, key: &str) -> Result<(), BridgeError> {
        self.storage.kv_delete(namespace, key)
    }

    fn kv_list_keys(&self, namespace: &str, prefix: &str) -> Result<Vec<String>, BridgeError> {
        self.storage.kv_list_keys(namespace, prefix)
    }

    fn kv_bytes_used(&self, namespace: &str) -> Result<u64, BridgeError> {
        self.storage.kv_bytes_used(namespace)
    }

    fn config_get(&self, plugin_id: &str) -> Result<Option<String>, BridgeError> {
        self.storage.config_get(plugin_id)
    }

    fn config_set(&self, plugin_id: &str, config_json: &str) -> Result<(), BridgeError> {
        self.storage.config_set(plugin_id, config_json)
    }

    fn secret_get(&self, namespace: &str, key: &str) -> Result<Option<String>, BridgeError> {
        self.storage.secret_get(namespace, key)
    }

    fn secret_set(&self, namespace: &str, key: &str, value: &str) -> Result<(), BridgeError> {
        self.storage.secret_set(namespace, key, value)
    }

    fn secret_delete(&self, namespace: &str, key: &str) -> Result<(), BridgeError> {
        self.storage.secret_delete(namespace, key)
    }
}

impl RestDispatcher for SunriseHostBridge {
    fn dispatch_rest(
        &self,
        plugin_id: &str,
        request: RestRequest,
    ) -> Result<RestResponse, BridgeError> {
        self.rest_client.dispatch_rest(plugin_id, request)
    }
}

fn parse_shortcut(keybind: &KeybindDef) -> Result<Shortcut, BridgeError> {
    keybind.shortcut.parse().map_err(|err| {
        BridgeError::InvalidArgument(format!("shortcut \"{}\": {err}", keybind.shortcut))
    })
}

/// Plugins built before shortcuts did anything have no handler. Discord keeps their keys.
fn use_keybinds(keybinds: &[KeybindDef]) {
    let keybinds = keybinds.iter().filter_map(|keybind| {
        Some(Keybind {
            plugin_id: keybind.plugin_id.clone(),
            handler_id: keybind.handler_id?,
            shortcut: parse_shortcut(keybind).ok()?,
        })
    });
    set_keybinds(keybinds.collect());
}

impl ActionKeybindRegistry for SunriseHostBridge {
    fn register_keybind(&self, keybind: KeybindDef) -> Result<(), BridgeError> {
        let shortcut = parse_shortcut(&keybind)?;
        let mut guard = self.keybinds.write();
        let is_same = |k: &KeybindDef| {
            k.plugin_id == keybind.plugin_id && k.action_id == keybind.action_id
        };
        let other = guard
            .iter()
            .take_while(|k| !is_same(k))
            .find(|k| k.handler_id.is_some() && parse_shortcut(k).ok() == Some(shortcut));
        if let Some(other) = other {
            let message = format!(
                "{} already belongs to {}, so it does nothing here",
                keybind.shortcut, other.plugin_id
            );
            self.log_plugin(&keybind.plugin_id, "warn", &message);
        }
        match guard.iter().position(is_same) {
            Some(at) => guard[at] = keybind,
            None => guard.push(keybind),
        }
        use_keybinds(&guard);
        Ok(())
    }

    fn unregister_plugin_keybinds(&self, plugin_id: &str) -> Result<(), BridgeError> {
        let mut guard = self.keybinds.write();
        guard.retain(|k| k.plugin_id != plugin_id);
        use_keybinds(&guard);
        Ok(())
    }

    fn register_command(&self, command: CommandDef) -> Result<(), BridgeError> {
        let key = command
            .name
            .trim()
            .trim_start_matches('/')
            .to_ascii_lowercase();
        if key.is_empty() {
            return Err(BridgeError::InvalidArgument(
                "command name must not be empty".to_owned(),
            ));
        }
        self.commands.write().insert(key, command);
        Ok(())
    }

    fn unregister_plugin_commands(&self, plugin_id: &str) -> Result<(), BridgeError> {
        self.commands
            .write()
            .retain(|_, c| c.plugin_id != plugin_id);
        Ok(())
    }

    fn list_commands(&self) -> Vec<CommandDef> {
        self.commands.read().values().cloned().collect()
    }
}

impl MessageBox for SunriseHostBridge {
    fn move_reply(&self, reply: ReplyMove) -> Result<(), BridgeError> {
        if move_reply(reply) {
            return Ok(());
        }
        Err(BridgeError::Unavailable(
            "replies cannot be started in this version of Discord".to_owned(),
        ))
    }
}

impl SyntheticGatewayInjector for SunriseHostBridge {
    fn enqueue_synthetic_dispatch(&self, request: SyntheticReplayRequest) -> Result<(), BridgeError> {
        let live_res = if self.live_gateway_replay.load(Ordering::Acquire) {
            Some(self.synthetic_replay_queue.enqueue_synthetic_dispatch(request.clone()))
        } else {
            let _ = self.synthetic_replay_queue.enqueue_synthetic_dispatch(request.clone());
            None
        };
        self.gateway_pipeline.enqueue_synthetic_dispatch(request)?;
        if let Some(res) = live_res {
            res?;
        }
        Ok(())
    }
}

impl PluginNotifier for SunriseHostBridge {
    fn log_plugin(&self, plugin_id: &str, level: &str, message: &str) {
        match level.to_ascii_lowercase().as_str() {
            "error" => tracing::error!(plugin = plugin_id, "{message}"),
            "warn" | "warning" => tracing::warn!(plugin = plugin_id, "{message}"),
            "debug" => tracing::debug!(plugin = plugin_id, "{message}"),
            "trace" => tracing::trace!(plugin = plugin_id, "{message}"),
            _ => tracing::info!(plugin = plugin_id, "{message}"),
        }
        let mut guard = self.logs.lock();
        if guard.len() >= MAX_RETAINED_LOGS {
            guard.remove(0);
        }
        guard.push(PluginLogEntry {
            plugin_id: plugin_id.to_owned(),
            level: level.to_owned(),
            message: message.to_owned(),
        });
    }

    fn show_notice(&self, notice: NoticeRequest) {
        tracing::info!(
            plugin = %notice.plugin_id,
            level = ?notice.level,
            "{}",
            notice.message
        );
        sunrise_gpui::toast::show_notice(&notice);
        let mut guard = self.notices.lock();
        if guard.len() >= MAX_RETAINED_NOTICES {
            guard.remove(0);
        }
        guard.push(notice);
    }
}
