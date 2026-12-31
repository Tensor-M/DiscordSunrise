mod account;
mod decorate;
mod expressions;
mod loaded;
mod removed;
mod media;
mod presences;
mod voice;

use dashmap::DashMap;
use parking_lot::{Mutex, RwLock};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;
use sunrise_abi::{
    ActionKeybindRegistry, BridgeError, ChannelRecord, ChatbarButtonSpec, CommandDef,
    CompiledStylesheet, ContextMenuItemSpec, EndpointRuleSpec, ExprValue, GatewayEvent, MenuType,
    GatewayEventRef, GatewayInterceptOutcome, GuiMutationAction, GuiMutationRule, GuiSelector,
    GuildRecord,
    HandlerId, KeybindDef, LocatorTable, MemberRecord, MessageBox, MessageEdit, MessageRecord, MetaStore,
    DeleteKey, ModalSpec, ReplyMove,
    NoticeRequest, PluginApiQuotaSet, PluginNotifier, PluginSettingDef, PluginSettingsSectionSpec,
    PresenceRecord, ReadStateRecord, RelationshipRecord, RestDispatcher, RestDone, RestRequest,
    RestResponse, SettingOptionType, ShadowStoreReader, ShadowStoreStats, Shortcut,
    SlotCommitBatch, SlotCommitSink, SlotDiagnostics, SlotStatus, Snowflake, StorageProvider,
    StylesheetRegistry, SyntheticGatewayInjector, SyntheticReplayRequest, TemplateDef,
    TitleBarButtonSpec, TypingRecord, UiNode, UiOp, UserRecord, VoiceStateRecord,
    extract_plugin_id_from_stylesheet_id, normalize_and_validate_plugin_svg_path,
    validate_chatbar_button_spec, validate_command_def, validate_compiled_stylesheet,
    validate_endpoint_rule_spec, validate_gui_mutation_rule, validate_keybind_def,
    validate_plugin_svg_bytes, validate_settings_schema, validate_settings_section_spec,
    validate_title_bar_button_spec,
};
use sunrise_data::{
    DEFAULT_PLUGIN_QUOTA_BYTES, DataError, GatewayPipeline, RateLimitTracker, RestPipeline,
    RestTransport, ShadowStore, SunriseStorageBundle, TelemetryBlocker, TokenBlindRestClient,
    TransportDone,
};
use sunrise_gpui::GpuiSubsystem;
use sunrise_gpui::assets::{register_plugin_svg_asset, unregister_plugin_assets};
use sunrise_gpui::chatbar::ChatbarButtonSpec as GpuiChatbarButtonSpec;
use sunrise_gpui::dom_mutations::{
    ElementSelector as GpuiElementSelector, GuiMutationOp as GpuiGuiMutationOp,
    GuiMutationRule as GpuiGuiMutationRule,
};
use sunrise_gpui::interaction::{register_handler_owner, unregister_handler_owner};
use sunrise_gpui::chat_delete::{can_delete_on_click, delete_on_click};
use sunrise_gpui::chat_reply::move_reply;
use sunrise_gpui::decorate::global_decorations;
use sunrise_gpui::context_menu;
use sunrise_gpui::expression_menu::hide_expression_menu_item;
use sunrise_gpui::menu_translate::hide_menu_translate;
use sunrise_gpui::keybinds::{Keybind, set_keybinds};
use sunrise_gpui::native_settings::invalidate_phoenix_window;
use sunrise_gpui::redraw::redraw_with_new_sizes;
use sunrise_gpui::slots::{MapTemplateContext, TemplateEvalContext};
use sunrise_gpui::splicer::PhoenixHostOps;
use sunrise_gpui::title_bar_buttons;
use sunrise_hooks::cached_servers::CachedRow;
use sunrise_hooks::{
    SyntheticReplayQueue, clear_plugin_endpoint_rules,
    remove_endpoint_rule, upsert_endpoint_rule,
};
use sunrise_runtime::{FastMetaLookup, FastMetaStore, IpcRpcClient, parse_expr_value_json};

use crate::diagnostics::in_one_line;
use crate::error::CoreError;

const MAX_RETAINED_NOTICES: usize = 256;
const MAX_RETAINED_LOGS: usize = 1024;
const HOST_HANDLER_TOKEN_START: HandlerId = 0x8000_0001;

struct HandlerTokenTable {
    next_token: HandlerId,
    to_host: HashMap<(String, HandlerId), HandlerId>,
    from_host: HashMap<HandlerId, (String, HandlerId)>,
}

impl Default for HandlerTokenTable {
    fn default() -> Self {
        Self {
            next_token: HOST_HANDLER_TOKEN_START,
            to_host: HashMap::new(),
            from_host: HashMap::new(),
        }
    }
}

impl HandlerTokenTable {
    fn alloc(&mut self, plugin_id: &str, local_handler_id: HandlerId) -> HandlerId {
        let key = (plugin_id.to_owned(), local_handler_id);
        if let Some(&existing) = self.to_host.get(&key) {
            return existing;
        }
        let mut candidate = self.next_token;
        while candidate < HOST_HANDLER_TOKEN_START || self.from_host.contains_key(&candidate) {
            candidate = candidate.wrapping_add(1);
            if candidate < HOST_HANDLER_TOKEN_START {
                candidate = HOST_HANDLER_TOKEN_START;
            }
        }
        self.next_token = candidate.wrapping_add(1);
        if self.next_token < HOST_HANDLER_TOKEN_START {
            self.next_token = HOST_HANDLER_TOKEN_START;
        }
        self.to_host.insert(key.clone(), candidate);
        self.from_host.insert(candidate, key);
        candidate
    }

    fn resolve_host(&self, host_handler_id: HandlerId) -> Option<(String, HandlerId)> {
        self.from_host.get(&host_handler_id).cloned()
    }

    fn resolve_unique_local_owner(&self, local_handler_id: HandlerId) -> Option<String> {
        let mut matches = self
            .to_host
            .keys()
            .filter(|(_, lid)| *lid == local_handler_id)
            .map(|(pid, _)| pid);
        let first = matches.next()?.clone();
        if matches.next().is_some() {
            return None;
        }
        Some(first)
    }

    fn remove_one(&mut self, plugin_id: &str, local_handler_id: HandlerId) -> Option<HandlerId> {
        let key = (plugin_id.to_owned(), local_handler_id);
        let host = self.to_host.remove(&key)?;
        self.from_host.remove(&host);
        Some(host)
    }

    fn remove_plugin(&mut self, plugin_id: &str) -> Vec<HandlerId> {
        let mut removed = Vec::new();
        self.to_host.retain(|(pid, _), host| {
            if pid == plugin_id {
                removed.push(*host);
                false
            } else {
                true
            }
        });
        for host in &removed {
            self.from_host.remove(host);
        }
        removed
    }
}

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
        Err(DataError::Network(format!(
            "offline rest transport rejected {} {}",
            request.method.as_str(),
            request.path
        )))
    }

    fn send_async(
        self: Arc<Self>,
        request: RestRequest,
        host_headers: BTreeMap<String, String>,
        done: TransportDone,
    ) {
        done(self.send(&request, &host_headers));
    }
}

pub struct SunriseBridgeConfig {
    pub data_dir: PathBuf,
    pub kv_quota_bytes: u64,
    pub locators: LocatorTable,
    pub host_ops: Option<Arc<dyn PhoenixHostOps>>,
    pub rest_transport: Option<Arc<dyn RestTransport>>,
    pub rpc: Option<Arc<IpcRpcClient>>,
    pub http_runtime: Option<tokio::runtime::Handle>,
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
            http_runtime: None,
            telemetry_blocker_enabled: true,
        }
    }
}

pub struct SunriseHostBridge {
    shadow_store: Arc<ShadowStore>,
    loaded: loaded::LoadedMessageQueue,
    told_deletes: removed::ToldDeletes,
    presence_watchers: presences::PresenceWatchers,
    expressions: expressions::ExpressionFiles,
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
    keybinds: RwLock<Vec<KeybindDef>>,
    commands: RwLock<BTreeMap<String, CommandDef>>,
    rpc: Arc<IpcRpcClient>,
    notices: Mutex<Vec<NoticeRequest>>,
    logs: Mutex<Vec<PluginLogEntry>>,
    plugin_settings_sections: RwLock<Vec<PluginSettingsSectionSpec>>,
    plugin_settings_schemas: DashMap<String, Vec<PluginSettingDef>>,
    plugin_svg_assets: RwLock<BTreeMap<String, Vec<String>>>,
    handler_tokens: RwLock<HandlerTokenTable>,
    api_quotas: Mutex<PluginApiQuotaSet>,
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
            expressions: expressions::ExpressionFiles::new(config.http_runtime),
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
            keybinds: RwLock::new(Vec::new()),
            commands: RwLock::new(BTreeMap::new()),
            rpc,
            notices: Mutex::new(Vec::new()),
            logs: Mutex::new(Vec::new()),
            plugin_settings_sections: RwLock::new(Vec::new()),
            plugin_settings_schemas: DashMap::new(),
            plugin_svg_assets: RwLock::new(BTreeMap::new()),
            handler_tokens: RwLock::new(HandlerTokenTable::default()),
            api_quotas: Mutex::new(PluginApiQuotaSet::new()),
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

    /// Evaluates `f` with a lazy, stack-allocated [`TemplateEvalContext`] backed directly by
    /// `self.fast_meta` and `self.shadow_store`.
    ///
    /// Metadata and settings lookups are strictly plugin-scoped to `plugin_id` (matching
    /// [`FastMetaStore::with_eval_env`]), holding `FastMetaStore` read locks only for the
    /// duration of `f` with zero context map heap allocations. `ShadowStore` fields are resolved
    /// lazily only when requested by a template expression.
    pub fn with_template_context<R>(
        &self,
        plugin_id: &str,
        slot_id: &str,
        target_id: Snowflake,
        f: impl FnOnce(&dyn TemplateEvalContext) -> R,
    ) -> R {
        self.fast_meta
            .with_scoped_lookup(plugin_id, target_id, |lookup| {
                let ctx = FastMetaTemplateContext {
                    lookup,
                    shadow_store: &self.shadow_store,
                    slot_id,
                    target_id,
                };
                f(&ctx)
            })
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
        self.gateway_pipeline.process_inbound_ref(GatewayEventRef {
            name,
            domain_id: 0,
            payload_json: "{}",
            seq: None,
            synthetic: false,
        });
    }

    pub fn take_cached_row(&self, row: CachedRow<'_>) {
        let result = match row {
            CachedRow::Server { id, json } => self.shadow_store.ingest_cached_server(id, json),
            CachedRow::Channel { json } => self.shadow_store.ingest_cached_channel(json),
            CachedRow::Stickers { json } => self.shadow_store.ingest_cached_stickers(json),
        };
        if let Err(err) = result {
            tracing::debug!(error = %err, "the store cannot read a row of Discord's cache");
        }
    }

    pub fn dispatch_inbound_gateway_ref(
        &self,
        event: GatewayEventRef<'_>,
    ) -> GatewayInterceptOutcome {
        if sunrise_abi::is_login_event(event.name) {
            self.read_login_event(event.name, event.payload_json);
            return GatewayInterceptOutcome::Pass;
        }
        if event.name.starts_with("MESSAGE_") {
            self.store_loaded_messages();
        }
        if event.name == "MESSAGE_DELETE" {
            let id = serde_json::from_str::<MessageDeleteId>(event.payload_json)
                .ok()
                .and_then(|deleted| deleted.id);
            if let Some(id) = id {
                let answer = self
                    .told_deletes
                    .once(id, || self.tell_plugins_ref(event, Some(id)));
                return answer.unwrap_or(GatewayInterceptOutcome::Pass);
            }
        }
        self.tell_plugins_ref(event, None)
    }

    pub fn dispatch_inbound_gateway(
        &self,
        event: &GatewayEvent,
    ) -> (GatewayInterceptOutcome, Option<GatewayEvent>) {
        let outcome = self.dispatch_inbound_gateway_ref(event.as_ref());
        match outcome {
            GatewayInterceptOutcome::Pass => (GatewayInterceptOutcome::Pass, Some(event.clone())),
            GatewayInterceptOutcome::MutateJson(ref mutated) => {
                let updated = GatewayEvent {
                    name: event.name.clone(),
                    domain_id: event.domain_id,
                    payload_json: mutated.clone(),
                    seq: event.seq,
                    synthetic: event.synthetic,
                };
                (outcome, Some(updated))
            }
            GatewayInterceptOutcome::Drop => (GatewayInterceptOutcome::Drop, None),
        }
    }

    fn tell_plugins_ref(
        &self,
        event: GatewayEventRef<'_>,
        deleted_message_id: Option<Snowflake>,
    ) -> GatewayInterceptOutcome {
        let outcome = self.gateway_pipeline.process_inbound_ref(event);
        match &outcome {
            GatewayInterceptOutcome::Pass => {
                if let Some(id) = deleted_message_id {
                    self.shadow_store.mark_message_deleted(id);
                } else {
                    let _ = self.shadow_store.ingest_event(event.name, event.payload_json);
                }
            }
            GatewayInterceptOutcome::MutateJson(mutated) => {
                let _ = self.shadow_store.ingest_event(event.name, mutated);
            }
            GatewayInterceptOutcome::Drop => {
                if let Some(id) = deleted_message_id {
                    self.shadow_store.mark_message_deleted(id);
                } else if event.name.eq_ignore_ascii_case("MESSAGE_DELETE")
                    || event.name.eq_ignore_ascii_case("MESSAGE_DELETE_BULK")
                {
                    let _ = self.shadow_store.ingest_event(event.name, event.payload_json);
                }
            }
        }
        self.tell_changed_presences();
        outcome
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

    pub fn alloc_host_handler(&self, plugin_id: &str, local_handler_id: HandlerId) -> HandlerId {
        let host_handler_id = self
            .handler_tokens
            .write()
            .alloc(plugin_id, local_handler_id);
        register_handler_owner(host_handler_id, plugin_id);
        host_handler_id
    }

    pub fn resolve_host_handler(&self, handler_id: HandlerId) -> Option<(String, HandlerId)> {
        self.handler_tokens.read().resolve_host(handler_id)
    }

    pub fn resolve_unique_local_handler_owner(&self, local_handler_id: HandlerId) -> Option<String> {
        self.handler_tokens
            .read()
            .resolve_unique_local_owner(local_handler_id)
    }

    fn rewrite_node_handlers(&self, plugin_id: &str, nodes: &mut [UiNode]) {
        for node in nodes {
            if let Some(hid) = node.on_click {
                node.on_click = Some(self.alloc_host_handler(plugin_id, hid));
            }
            if let Some(hid) = node.on_change {
                node.on_change = Some(self.alloc_host_handler(plugin_id, hid));
            }
        }
    }

    fn clear_plugin_handlers(&self, plugin_id: &str) {
        let removed = self.handler_tokens.write().remove_plugin(plugin_id);
        for host_hid in removed {
            unregister_handler_owner(host_hid, plugin_id);
        }
    }

    pub fn plugin_svg_assets(&self) -> BTreeMap<String, Vec<String>> {
        self.plugin_svg_assets.read().clone()
    }
}

#[derive(serde::Deserialize)]
struct MessageDeleteId {
    #[serde(default, deserialize_with = "deserialize_optional_snowflake")]
    id: Option<Snowflake>,
}

fn deserialize_optional_snowflake<'de, D>(deserializer: D) -> Result<Option<Snowflake>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct SnowflakeVisitor;

    impl<'de> serde::de::Visitor<'de> for SnowflakeVisitor {
        type Value = Option<Snowflake>;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("a snowflake string or u64")
        }

        fn visit_u64<E>(self, v: u64) -> Result<Self::Value, E> {
            Ok(Some(v))
        }

        fn visit_i64<E>(self, v: i64) -> Result<Self::Value, E> {
            Ok(u64::try_from(v).ok())
        }

        fn visit_str<E>(self, v: &str) -> Result<Self::Value, E> {
            Ok(v.parse::<u64>().ok())
        }

        fn visit_none<E>(self) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_unit<E>(self) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_some<D2>(self, deserializer: D2) -> Result<Self::Value, D2::Error>
        where
            D2: serde::Deserializer<'de>,
        {
            deserializer.deserialize_any(self)
        }

        fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
        where
            A: serde::de::SeqAccess<'de>,
        {
            while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
            Ok(None)
        }

        fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
        where
            A: serde::de::MapAccess<'de>,
        {
            while map
                .next_entry::<serde::de::IgnoredAny, serde::de::IgnoredAny>()?
                .is_some()
            {}
            Ok(None)
        }

        fn visit_bool<E>(self, _v: bool) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_f64<E>(self, _v: f64) -> Result<Self::Value, E> {
            Ok(None)
        }
    }

    deserializer.deserialize_any(SnowflakeVisitor)
}

struct FastMetaTemplateContext<'a> {
    lookup: &'a FastMetaLookup<'a>,
    shadow_store: &'a ShadowStore,
    slot_id: &'a str,
    target_id: Snowflake,
}

impl TemplateEvalContext for FastMetaTemplateContext<'_> {
    fn get_meta(&self, key: &str) -> Option<ExprValue> {
        self.lookup.get_meta(key).cloned()
    }

    fn get_setting(&self, key: &str) -> Option<ExprValue> {
        self.lookup.get_setting(key).cloned()
    }

    fn get_store_field(&self, key: &str) -> Option<ExprValue> {
        match key {
            "slot.id" => Some(ExprValue::Str(self.slot_id.to_owned())),
            "message.deleted" => Some(ExprValue::Bool(
                self.shadow_store.is_message_deleted(self.target_id),
            )),
            "message.author_id" => self
                .shadow_store
                .get_message(self.target_id)
                .map(|msg| ExprValue::Int(msg.author_id as i64)),
            "message.channel_id" => self
                .shadow_store
                .get_message(self.target_id)
                .map(|msg| ExprValue::Int(msg.channel_id as i64)),
            "message.edited" => self
                .shadow_store
                .get_message(self.target_id)
                .map(|msg| ExprValue::Bool(msg.edited_timestamp.is_some())),
            "author.bot" => {
                let msg = self.shadow_store.get_message(self.target_id)?;
                let author = self.shadow_store.get_user(msg.author_id)?;
                Some(ExprValue::Bool(author.bot))
            }
            "author.username" => {
                let msg = self.shadow_store.get_message(self.target_id)?;
                let author = self.shadow_store.get_user(msg.author_id)?;
                Some(ExprValue::Str(author.username))
            }
            "user.bot" => self
                .shadow_store
                .get_user(self.target_id)
                .map(|user| ExprValue::Bool(user.bot)),
            "user.username" => self
                .shadow_store
                .get_user(self.target_id)
                .map(|user| ExprValue::Str(user.username)),
            "presence.status" => self
                .shadow_store
                .get_presence(self.target_id)
                .map(|presence| ExprValue::Str(presence.status)),
            _ => None,
        }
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

    fn get_relationship(&self, user_id: Snowflake) -> Option<RelationshipRecord> {
        self.shadow_store.get_relationship(user_id)
    }

    fn get_users(&self, ids: &[Snowflake]) -> Vec<UserRecord> {
        self.shadow_store.get_users(ids)
    }

    fn get_guilds(&self, ids: &[Snowflake]) -> Vec<GuildRecord> {
        self.shadow_store.get_guilds(ids)
    }

    fn find_dm_channel(&self, user_id: Snowflake) -> Option<ChannelRecord> {
        self.shadow_store.find_dm_channel(user_id)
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
        let item_bytes = {
            let quotas = self.api_quotas.lock();
            quotas.meta.check_can_set(scope, id, key, value_json)?
        };
        self.fast_meta
            .try_set_meta_json(scope, id, key, value_json)?;
        if let Some(rt_meta) = self.runtime_meta.read().as_ref() {
            if let Err(err) = rt_meta.try_set_meta_json(scope, id, key, value_json) {
                self.fast_meta.remove_meta(scope, id, key);
                return Err(err);
            }
        }
        self.meta_json
            .entry((scope.to_owned(), id))
            .or_default()
            .insert(key.to_owned(), value_json.to_owned());
        self.api_quotas
            .lock()
            .meta
            .record_set(scope, id, key.to_owned(), item_bytes);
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
        self.api_quotas.lock().meta.record_remove(scope, id, key);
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
    fn commit_slot_batch(&self, mut batch: SlotCommitBatch) -> Result<(), BridgeError> {
        let plugin_id = batch.plugin_id.clone();
        for op in &mut batch.ops {
            match op {
                UiOp::ReplaceTree { nodes, .. } => {
                    self.rewrite_node_handlers(&plugin_id, nodes);
                }
                UiOp::UpsertNode(node) => {
                    self.rewrite_node_handlers(&plugin_id, std::slice::from_mut(node));
                }
                UiOp::RemoveNode(_) | UiOp::PatchStyle { .. } | UiOp::SetChildren { .. } => {}
            }
        }
        self.gpui.commit_slot_batch(batch)
    }

    fn mount_template(&self, mut template: TemplateDef) -> Result<(), BridgeError> {
        if let Some(hid) = template.on_click {
            template.on_click = Some(self.alloc_host_handler(&template.plugin_id, hid));
        }
        self.gpui.mount_template(template)
    }

    fn unmount_plugin_slots(&self, plugin_id: &str) -> Result<(), BridgeError> {
        self.clear_plugin_handlers(plugin_id);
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

    fn forget_handler(&self, plugin_id: &str, handler_id: HandlerId) {
        if let Some(host_hid) = self.handler_tokens.write().remove_one(plugin_id, handler_id) {
            unregister_handler_owner(host_hid, plugin_id);
        }
        unregister_handler_owner(handler_id, plugin_id);
    }

    fn slot_status(&self, slot_id: &str) -> SlotStatus {
        self.gpui.slot_status(slot_id)
    }

    fn slot_diagnostics(&self) -> Vec<SlotDiagnostics> {
        self.gpui.slot_diagnostics()
    }

    fn upsert_gui_mutation(&self, rule: GuiMutationRule) -> Result<(), BridgeError> {
        let item_bytes = validate_gui_mutation_rule(&rule)?;
        {
            let quotas = self.api_quotas.lock();
            quotas
                .gui_mutations
                .check_can_upsert(&rule.plugin_id, &rule.rule_id, item_bytes)?;
        }
        let plugin_id = rule.plugin_id.clone();
        let rule_id = rule.rule_id.clone();
        let selector = match rule.selector {
            GuiSelector::Exact(s) => GpuiElementSelector::exact(&s),
            GuiSelector::Prefix(s) => GpuiElementSelector::Prefix(s),
            GuiSelector::Contains(s) => GpuiElementSelector::Contains(s),
        };
        let op = match rule.action {
            GuiMutationAction::Prepend { root, mut nodes } => {
                self.rewrite_node_handlers(&rule.plugin_id, &mut nodes);
                let root_id = root.or_else(|| nodes.last().map(|n| n.id)).ok_or_else(|| {
                    BridgeError::InvalidArgument("prepend rule requires at least one node".to_owned())
                })?;
                GpuiGuiMutationOp::Prepend {
                    root: root_id,
                    nodes,
                }
            }
            GuiMutationAction::Append { root, mut nodes } => {
                self.rewrite_node_handlers(&rule.plugin_id, &mut nodes);
                let root_id = root.or_else(|| nodes.last().map(|n| n.id)).ok_or_else(|| {
                    BridgeError::InvalidArgument("append rule requires at least one node".to_owned())
                })?;
                GpuiGuiMutationOp::Append {
                    root: root_id,
                    nodes,
                }
            }
            GuiMutationAction::InsertBefore { name, root, mut nodes } => {
                self.rewrite_node_handlers(&rule.plugin_id, &mut nodes);
                let root_id = root.or_else(|| nodes.last().map(|n| n.id)).ok_or_else(|| {
                    BridgeError::InvalidArgument(
                        "insertBefore rule requires at least one node".to_owned(),
                    )
                })?;
                GpuiGuiMutationOp::InsertBeforeName {
                    name: name.into(),
                    root: root_id,
                    nodes,
                }
            }
            GuiMutationAction::ReplaceChildren { root, mut nodes } => {
                self.rewrite_node_handlers(&rule.plugin_id, &mut nodes);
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
        self.api_quotas
            .lock()
            .gui_mutations
            .record_upsert(&plugin_id, rule_id, item_bytes);
        redraw_with_new_sizes();
        Ok(())
    }

    fn remove_gui_mutation(&self, plugin_id: &str, rule_id: &str) -> Result<(), BridgeError> {
        self.api_quotas
            .lock()
            .gui_mutations
            .record_remove(plugin_id, rule_id);
        if self.gpui.mutations.unregister_rule(plugin_id, rule_id) {
            redraw_with_new_sizes();
        }
        Ok(())
    }

    fn clear_plugin_gui_mutations(&self, plugin_id: &str) -> Result<(), BridgeError> {
        self.api_quotas.lock().gui_mutations.clear_plugin(plugin_id);
        global_decorations().remove_plugin(plugin_id);
        hide_menu_translate(plugin_id, None);
        hide_expression_menu_item(plugin_id);
        self.expressions.remove_plugin(plugin_id);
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
        let normalized = normalize_and_validate_plugin_svg_path(plugin_id, asset_path)?;
        validate_plugin_svg_bytes(&svg_bytes)?;
        let (normalized, _) = register_plugin_svg_asset(plugin_id, &normalized, svg_bytes)?;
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
        let item_bytes = validate_chatbar_button_spec(&spec)?;
        {
            let quotas = self.api_quotas.lock();
            quotas
                .chatbar_buttons
                .check_can_upsert(&spec.plugin_id, &spec.button_id, item_bytes)?;
        }
        let plugin_id = spec.plugin_id.clone();
        let button_id = spec.button_id.clone();
        let host_handler_id = self.alloc_host_handler(&spec.plugin_id, spec.handler_id);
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
            handler_id: Some(host_handler_id),
            priority: 10,
        });
        self.api_quotas
            .lock()
            .chatbar_buttons
            .record_upsert(&plugin_id, button_id, item_bytes);
        invalidate_phoenix_window();
        Ok(())
    }

    fn remove_chatbar_button(&self, plugin_id: &str, button_id: &str) -> Result<(), BridgeError> {
        self.api_quotas
            .lock()
            .chatbar_buttons
            .record_remove(plugin_id, button_id);
        if self.gpui.chatbar.remove_button(plugin_id, button_id) {
            invalidate_phoenix_window();
        }
        Ok(())
    }

    fn clear_plugin_chatbar_buttons(&self, plugin_id: &str) -> Result<(), BridgeError> {
        self.api_quotas
            .lock()
            .chatbar_buttons
            .clear_plugin(plugin_id);
        if self.gpui.chatbar.unregister_plugin_buttons(plugin_id) > 0 {
            invalidate_phoenix_window();
        }
        Ok(())
    }

    fn upsert_title_bar_button(&self, mut spec: TitleBarButtonSpec) -> Result<(), BridgeError> {
        validate_title_bar_button_spec(&spec)?;
        spec.handler_id = self.alloc_host_handler(&spec.plugin_id, spec.handler_id);
        if let Some(outside) = spec.outside_handler_id {
            spec.outside_handler_id = Some(self.alloc_host_handler(&spec.plugin_id, outside));
        }
        title_bar_buttons::upsert_title_bar_button(spec)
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
        if spec.label.trim().is_empty() || spec.menus.is_empty() {
            return Err(BridgeError::InvalidArgument(
                "a menu item needs a label and a menu".to_owned(),
            ));
        }
        context_menu::add_context_menu_item(spec).map_err(BridgeError::InvalidArgument)
    }

    fn can_add_context_menu_item(&self, menu: MenuType) -> bool {
        context_menu::can_add_items_to(menu)
    }

    fn remove_context_menu_item(&self, plugin_id: &str, item_id: &str) -> Result<(), BridgeError> {
        context_menu::remove_context_menu_items(plugin_id, Some(item_id));
        Ok(())
    }

    fn clear_plugin_context_menu_items(&self, plugin_id: &str) -> Result<(), BridgeError> {
        context_menu::remove_context_menu_items(plugin_id, None);
        Ok(())
    }

    fn register_settings_section(&self, mut spec: PluginSettingsSectionSpec) -> Result<(), BridgeError> {
        let item_bytes = validate_settings_section_spec(&spec)?;
        {
            let quotas = self.api_quotas.lock();
            quotas.settings_sections.check_can_upsert(
                &spec.plugin_id,
                &spec.section_id,
                item_bytes,
            )?;
        }
        let plugin_id = spec.plugin_id.clone();
        let section_id = spec.section_id.clone();
        self.rewrite_node_handlers(&plugin_id, &mut spec.nodes);
        let mut guard = self.plugin_settings_sections.write();
        guard.retain(|s| !(s.plugin_id == spec.plugin_id && s.section_id == spec.section_id));
        guard.push(spec);
        drop(guard);
        self.api_quotas
            .lock()
            .settings_sections
            .record_upsert(&plugin_id, section_id, item_bytes);
        Ok(())
    }

    fn clear_plugin_settings_sections(&self, plugin_id: &str) -> Result<(), BridgeError> {
        self.api_quotas
            .lock()
            .settings_sections
            .clear_plugin(plugin_id);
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
        let _ = validate_settings_schema(plugin_id, &defs)?;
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
        {
            let valid_keys = PluginApiQuotaSet::schema_value_keys(&defs);
            let mut entry = self.plugin_settings.entry(plugin_id.to_owned()).or_default();
            entry.retain(|k, _| valid_keys.contains(k.as_str()));
            self.fast_meta.retain_settings(plugin_id, &valid_keys);
            if let Some(rt_meta) = self.runtime_meta.read().as_ref() {
                rt_meta.retain_settings(plugin_id, &valid_keys);
            }
            for (k, v) in defaults {
                if !entry.contains_key(&k) {
                    let expr_val = json_to_expr_value(&v);
                    self.fast_meta
                        .try_set_setting_value(plugin_id, &k, expr_val.clone())?;
                    if let Some(rt_meta) = self.runtime_meta.read().as_ref() {
                        rt_meta.try_set_setting_value(plugin_id, &k, expr_val)?;
                    }
                    entry.insert(k, v);
                }
            }
        }
        self.plugin_settings_schemas.insert(plugin_id.to_owned(), defs);
        Ok(())
    }

    fn clear_settings_schema(&self, plugin_id: &str) -> Result<(), BridgeError> {
        self.plugin_settings_schemas.remove(plugin_id);
        Ok(())
    }

    fn upsert_endpoint_rule(&self, rule: EndpointRuleSpec) -> Result<(), BridgeError> {
        let item_bytes = validate_endpoint_rule_spec(&rule)?;
        {
            let quotas = self.api_quotas.lock();
            quotas
                .endpoint_rules
                .check_can_upsert(&rule.plugin_id, &rule.rule_id, item_bytes)?;
        }
        let plugin_id = rule.plugin_id.clone();
        let rule_id = rule.rule_id.clone();
        upsert_endpoint_rule(rule);
        self.api_quotas
            .lock()
            .endpoint_rules
            .record_upsert(&plugin_id, rule_id, item_bytes);
        Ok(())
    }

    fn remove_endpoint_rule(&self, plugin_id: &str, rule_id: &str) -> Result<(), BridgeError> {
        self.api_quotas
            .lock()
            .endpoint_rules
            .record_remove(plugin_id, rule_id);
        let _ = remove_endpoint_rule(plugin_id, rule_id);
        Ok(())
    }

    fn clear_plugin_endpoint_rules(&self, plugin_id: &str) -> Result<(), BridgeError> {
        self.api_quotas
            .lock()
            .endpoint_rules
            .clear_plugin(plugin_id);
        let _ = clear_plugin_endpoint_rules(plugin_id);
        Ok(())
    }

    fn open_modal(&self, mut modal: ModalSpec) -> Result<(), BridgeError> {
        let plugin_id = modal.plugin_id.clone();
        self.rewrite_node_handlers(&plugin_id, &mut modal.body_nodes);
        self.rewrite_node_handlers(&plugin_id, &mut modal.footer_nodes);
        if let Some(hid) = modal.on_close {
            modal.on_close = Some(self.alloc_host_handler(&plugin_id, hid));
        }
        self.gpui.open_modal(modal)
    }

    fn can_open_modal_without_gesture(&self, plugin_id: &str, modal_id: &str) -> bool {
        self.gpui.can_open_modal_without_gesture(plugin_id, modal_id)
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
        let plugin_quota = if let Some(plugin_id) = extract_plugin_id_from_stylesheet_id(&sheet.id)
        {
            let item_bytes = validate_compiled_stylesheet(&sheet)?;
            let quotas = self.api_quotas.lock();
            quotas
                .stylesheets
                .check_can_upsert(plugin_id, &sheet.id, item_bytes)?;
            Some((plugin_id.to_owned(), sheet.id.clone(), item_bytes))
        } else {
            None
        };
        self.gpui.upsert_stylesheet(sheet)?;
        if let Some((plugin_id, sheet_id, item_bytes)) = plugin_quota {
            self.api_quotas
                .lock()
                .stylesheets
                .record_upsert(&plugin_id, sheet_id, item_bytes);
        }
        Ok(())
    }

    fn upsert_stylesheet_with_enabled(
        &self,
        sheet: CompiledStylesheet,
        enabled: bool,
    ) -> Result<(), BridgeError> {
        let plugin_quota = if let Some(plugin_id) = extract_plugin_id_from_stylesheet_id(&sheet.id)
        {
            let item_bytes = validate_compiled_stylesheet(&sheet)?;
            let quotas = self.api_quotas.lock();
            quotas
                .stylesheets
                .check_can_upsert(plugin_id, &sheet.id, item_bytes)?;
            Some((plugin_id.to_owned(), sheet.id.clone(), item_bytes))
        } else {
            None
        };
        self.gpui.upsert_stylesheet_with_enabled(sheet, enabled)?;
        if let Some((plugin_id, sheet_id, item_bytes)) = plugin_quota {
            self.api_quotas
                .lock()
                .stylesheets
                .record_upsert(&plugin_id, sheet_id, item_bytes);
        }
        Ok(())
    }

    fn remove_stylesheet(&self, stylesheet_id: &str) -> Result<(), BridgeError> {
        let res = self.gpui.remove_stylesheet(stylesheet_id);
        if res.is_ok() {
            if let Some(plugin_id) = extract_plugin_id_from_stylesheet_id(stylesheet_id) {
                self.api_quotas
                    .lock()
                    .stylesheets
                    .record_remove(plugin_id, stylesheet_id);
            }
        }
        res
    }

    fn set_stylesheet_enabled(&self, stylesheet_id: &str, enabled: bool) -> Result<(), BridgeError> {
        self.gpui.set_stylesheet_enabled(stylesheet_id, enabled)
    }

    fn list_stylesheet_ids(&self) -> Vec<String> {
        self.gpui.list_stylesheet_ids()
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

    fn dispatch_rest_async(&self, plugin_id: &str, request: RestRequest, done: RestDone) {
        self.rest_client.dispatch_rest_async(plugin_id, request, done);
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
        let item_bytes = validate_keybind_def(&keybind)?;
        {
            let quotas = self.api_quotas.lock();
            quotas.keybinds.check_can_upsert(
                &keybind.plugin_id,
                &keybind.action_id,
                item_bytes,
            )?;
        }
        let shortcut = parse_shortcut(&keybind)?;
        let plugin_id = keybind.plugin_id.clone();
        let action_id = keybind.action_id.clone();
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
        drop(guard);
        self.api_quotas
            .lock()
            .keybinds
            .record_upsert(&plugin_id, action_id, item_bytes);
        Ok(())
    }

    fn unregister_plugin_keybinds(&self, plugin_id: &str) -> Result<(), BridgeError> {
        self.api_quotas.lock().keybinds.clear_plugin(plugin_id);
        let mut guard = self.keybinds.write();
        guard.retain(|k| k.plugin_id != plugin_id);
        use_keybinds(&guard);
        Ok(())
    }

    fn register_command(&self, command: CommandDef) -> Result<(), BridgeError> {
        let item_bytes = validate_command_def(&command)?;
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
        {
            let quotas = self.api_quotas.lock();
            quotas
                .commands
                .check_can_upsert(&command.plugin_id, &key, item_bytes)?;
        }
        let mut commands = self.commands.write();
        if let Some(existing) = commands.get(&key) {
            if existing.plugin_id != command.plugin_id {
                return Err(BridgeError::InvalidArgument(format!(
                    "command '/{}' is already registered by plugin '{}'",
                    key, existing.plugin_id
                )));
            }
        }
        let plugin_id = command.plugin_id.clone();
        commands.insert(key.clone(), command);
        drop(commands);
        self.api_quotas
            .lock()
            .commands
            .record_upsert(&plugin_id, key, item_bytes);
        Ok(())
    }

    fn unregister_plugin_commands(&self, plugin_id: &str) -> Result<(), BridgeError> {
        self.api_quotas.lock().commands.clear_plugin(plugin_id);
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

    fn can_delete_on_click(&self) -> bool {
        can_delete_on_click()
    }

    fn delete_on_click(&self, plugin_id: &str, key: Option<DeleteKey>) -> Result<(), BridgeError> {
        delete_on_click(plugin_id, key).map_err(BridgeError::Unavailable)
    }
}

impl SyntheticGatewayInjector for SunriseHostBridge {
    fn enqueue_synthetic_dispatch(&self, request: SyntheticReplayRequest) -> Result<(), BridgeError> {
        serde_json::from_str::<serde_json::Value>(&request.payload_json)
            .map_err(|err| BridgeError::InvalidArgument(err.to_string()))?;
        self.synthetic_replay_queue.enqueue_synthetic_dispatch(request)
    }
}

impl PluginNotifier for SunriseHostBridge {
    fn log_plugin(&self, plugin_id: &str, level: &str, message: &str) {
        let line = in_one_line(message);
        match level.to_ascii_lowercase().as_str() {
            "error" => tracing::error!(said_by = plugin_id, "{line}"),
            "warn" | "warning" => tracing::warn!(said_by = plugin_id, "{line}"),
            "debug" => tracing::debug!(said_by = plugin_id, "{line}"),
            "trace" => tracing::trace!(said_by = plugin_id, "{line}"),
            _ => tracing::info!(said_by = plugin_id, "{line}"),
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
            said_by = %notice.plugin_id,
            level = ?notice.level,
            "{}",
            in_one_line(&notice.message)
        );
        sunrise_gpui::toast::show_notice(&notice);
        let mut guard = self.notices.lock();
        if guard.len() >= MAX_RETAINED_NOTICES {
            guard.remove(0);
        }
        guard.push(notice);
    }
}

#[cfg(test)]
mod template_context_tests {
    use super::*;
    use std::time::Instant;
    use sunrise_abi::{SLOT_MESSAGE_TIME, StyleProps, SunriseCaps, TemplateExpr};
    use sunrise_gpui::dcomp::ClipRectF;
    use sunrise_gpui::scope_tree::{ScopeTree, TaffyGeometrySnapshot};
    use sunrise_gpui::slots::{BoundsTreeSnapshot, evaluate_template_expr};

    fn test_bridge(name: &str) -> SunriseHostBridge {
        let dir = std::env::temp_dir().join(format!(
            "sunrise-bridge-tpl-test-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::create_dir_all(&dir);
        SunriseHostBridge::new(SunriseBridgeConfig::headless(dir)).expect("bridge init")
    }

    fn seed_shadow_store_entities(bridge: &SunriseHostBridge) {
        let msg_payload = serde_json::json!({
            "id": "1001",
            "channel_id": "2002",
            "author": {
                "id": "3003",
                "username": "alice",
                "bot": true
            },
            "content": "hello",
            "timestamp": "2026-01-01T00:00:00Z",
            "edited_timestamp": "2026-01-01T00:01:00Z"
        });
        bridge.dispatch_inbound_gateway(&GatewayEvent {
            name: "MESSAGE_CREATE".to_owned(),
            domain_id: 0,
            payload_json: msg_payload.to_string(),
            seq: None,
            synthetic: false,
        });

        let deleted_msg = serde_json::json!({
            "id": "1002",
            "channel_id": "2002",
            "author": {
                "id": "3003",
                "username": "alice",
                "bot": true
            },
            "content": "bye",
            "timestamp": "2026-01-01T00:00:00Z"
        });
        bridge.dispatch_inbound_gateway(&GatewayEvent {
            name: "MESSAGE_CREATE".to_owned(),
            domain_id: 0,
            payload_json: deleted_msg.to_string(),
            seq: None,
            synthetic: false,
        });
        bridge.dispatch_inbound_gateway(&GatewayEvent {
            name: "MESSAGE_DELETE".to_owned(),
            domain_id: 0,
            payload_json: serde_json::json!({
                "id": "1002",
                "channel_id": "2002"
            })
            .to_string(),
            seq: None,
            synthetic: false,
        });

        bridge.dispatch_inbound_gateway(&GatewayEvent {
            name: "PRESENCE_UPDATE".to_owned(),
            domain_id: 0,
            payload_json: serde_json::json!({
                "user": { "id": "3003" },
                "status": "dnd",
                "client_status": { "desktop": "dnd" }
            })
            .to_string(),
            seq: None,
            synthetic: false,
        });
    }

    #[test]
    fn fast_meta_template_context_matches_build_template_context_for_all_fields() {
        let bridge = test_bridge("parity");
        seed_shadow_store_entities(&bridge);

        bridge
            .set_meta("plugin-a", 1001, "latency_ms", "1234")
            .expect("set_meta");
        bridge
            .set_meta("plugin-a", 1001, "label", r#""fast""#)
            .expect("set_meta");
        bridge.sync_plugin_setting("plugin-a", "show_badge", serde_json::json!(true));
        bridge
            .register_settings_schema(
                "plugin-a",
                vec![PluginSettingDef {
                    key: "threshold".to_owned(),
                    label: "Threshold".to_owned(),
                    description: String::new(),
                    option_type: SettingOptionType::Number,
                    default_json: "500".to_owned(),
                    choices: Vec::new(),
                    min: None,
                    max: None,
                    step: None,
                    restart_needed: false,
                }],
            )
            .expect("register_settings_schema");

        let exprs = vec![
            TemplateExpr::Meta("latency_ms".to_owned()),
            TemplateExpr::Meta("label".to_owned()),
            TemplateExpr::Meta("missing_meta".to_owned()),
            TemplateExpr::Setting("show_badge".to_owned()),
            TemplateExpr::Setting("threshold".to_owned()),
            TemplateExpr::Setting("missing_setting".to_owned()),
            TemplateExpr::StoreField("slot.id".to_owned()),
            TemplateExpr::StoreField("message.deleted".to_owned()),
            TemplateExpr::StoreField("message.author_id".to_owned()),
            TemplateExpr::StoreField("message.channel_id".to_owned()),
            TemplateExpr::StoreField("message.edited".to_owned()),
            TemplateExpr::StoreField("author.bot".to_owned()),
            TemplateExpr::StoreField("author.username".to_owned()),
            TemplateExpr::StoreField("user.bot".to_owned()),
            TemplateExpr::StoreField("user.username".to_owned()),
            TemplateExpr::StoreField("presence.status".to_owned()),
            TemplateExpr::StoreField("unknown.field".to_owned()),
        ];

        for target_id in [1001u64, 1002u64, 3003u64, 9999u64] {
            let eager = bridge.build_template_context(SLOT_MESSAGE_TIME, target_id);
            bridge.with_template_context("plugin-a", SLOT_MESSAGE_TIME, target_id, |lazy| {
                for expr in &exprs {
                    assert_eq!(
                        evaluate_template_expr(expr, lazy),
                        evaluate_template_expr(expr, &eager),
                        "mismatch for target {target_id}, expr {expr:?}"
                    );
                }
            });
        }

        // Verify plugin-scoped isolation parity with FastMetaStore::with_eval_env.
        bridge
            .set_meta("plugin-b", 1001, "other_secret", r#""isolated""#)
            .expect("set_meta plugin-b");
        bridge.sync_plugin_setting("plugin-b", "other_setting", serde_json::json!(42));
        bridge.with_template_context("plugin-a", SLOT_MESSAGE_TIME, 1001, |lazy| {
            assert_eq!(lazy.get_meta("other_secret"), None);
            assert_eq!(lazy.get_setting("other_setting"), None);
        });
        bridge.with_template_context("plugin-b", SLOT_MESSAGE_TIME, 1001, |lazy| {
            assert_eq!(
                lazy.get_meta("other_secret"),
                Some(ExprValue::Str("isolated".to_owned()))
            );
            assert_eq!(lazy.get_setting("other_setting"), Some(ExprValue::Int(42)));
        });
    }

    fn build_test_scope_tree(anchor_count: usize, base_sf: u64) -> ScopeTree {
        let mut scope_tree = ScopeTree::new();
        scope_tree.begin_frame();
        for i in 0..anchor_count {
            let sf = base_sf + i as u64;
            let node_id = (i + 1) as u64;
            let y = 60.0 + (i as f32) * 24.0;
            scope_tree.on_scope_push(&format!("message-time-{sf}"));
            scope_tree.on_taffy_node_sync(
                node_id,
                &[],
                TaffyGeometrySnapshot::with_bounds(120.0, y, 50.0, 18.0),
            );
            scope_tree.on_scope_drop();
            scope_tree.set_node_bounds_and_mask(
                node_id,
                ClipRectF::new(120.0, y, 170.0, y + 18.0),
                ClipRectF::new(0.0, 48.0, 1280.0, 900.0),
            );
        }
        scope_tree
    }

    fn latency_template(plugin_id: &str, suffix: &str) -> TemplateDef {
        TemplateDef {
            plugin_id: plugin_id.to_owned(),
            slot_id: SLOT_MESSAGE_TIME.to_owned(),
            when_expr: Some(TemplateExpr::And(
                Box::new(TemplateExpr::Setting("enabled".to_owned())),
                Box::new(TemplateExpr::Gt(
                    Box::new(TemplateExpr::Meta("latency_ms".to_owned())),
                    Box::new(TemplateExpr::Const(ExprValue::Int(0))),
                )),
            )),
            badge_text: Some(TemplateExpr::Concat(vec![
                TemplateExpr::Const(ExprValue::Str("+".to_owned())),
                TemplateExpr::FormatDecimal {
                    value: Box::new(TemplateExpr::Div(
                        Box::new(TemplateExpr::Meta("latency_ms".to_owned())),
                        Box::new(TemplateExpr::Const(ExprValue::Float(1000.0))),
                    )),
                    precision: 2,
                    suffix: suffix.to_owned(),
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
        }
    }

    #[test]
    fn overlay_evaluation_reads_fast_meta_with_unrelated_snowflakes_and_matches_rendered_output() {
        let bridge = test_bridge("regression");
        bridge.gpui().slots.set_caps(SunriseCaps::OVERLAY_DCOMP);
        bridge
            .mount_template(latency_template("latency-plugin", "s"))
            .expect("mount_template");

        // Populate target snowflake and 500 unrelated snowflakes in meta_json + fast_meta.
        bridge.sync_plugin_setting("latency-plugin", "enabled", serde_json::json!(true));
        bridge
            .set_meta("latency-plugin", 10_000, "latency_ms", "2450")
            .expect("set target meta");
        for sf in 50_000..50_500u64 {
            bridge
                .set_meta("unrelated-plugin", sf, "noise", "9999")
                .expect("set unrelated meta");
        }

        let bounds = BoundsTreeSnapshot::new();
        let mut scope_eager = build_test_scope_tree(1, 10_000);
        let mut scope_lazy = build_test_scope_tree(1, 10_000);

        let (eager_batches, eager_hits) = bridge.gpui().slots.build_overlay_fallback_batches(
            &mut scope_eager,
            &bounds,
            &|_plugin_id, slot_id, sf, eval| {
                let ctx = bridge.build_template_context(slot_id, sf);
                eval(&ctx);
            },
        );
        let (lazy_batches, lazy_hits) = bridge.gpui().slots.build_overlay_fallback_batches(
            &mut scope_lazy,
            &bounds,
            &|plugin_id, slot_id, sf, eval| {
                bridge.with_template_context(plugin_id, slot_id, sf, eval);
            },
        );

        assert_eq!(lazy_batches.len(), 1);
        assert_eq!(lazy_batches.len(), eager_batches.len());
        for (lazy, eager) in lazy_batches.iter().zip(eager_batches.iter()) {
            assert_eq!(lazy.slot_id, eager.slot_id);
            assert_eq!(lazy.target_id, eager.target_id);
            assert_eq!(lazy.anchor_bounds, eager.anchor_bounds);
            assert_eq!(lazy.content_mask, eager.content_mask);
            assert_eq!(lazy.root, eager.root);
            assert_eq!(lazy.nodes, eager.nodes);
        }
        assert_eq!(lazy_hits.len(), eager_hits.len());

        // Mutate fast_meta directly (without touching meta_json) to prove overlay evaluation
        // reads from fast_meta and not from meta_json.
        bridge
            .fast_meta()
            .set_meta_value("latency-plugin", 10_000, "latency_ms", ExprValue::Int(3750));
        let mut scope_updated = build_test_scope_tree(1, 10_000);
        let (updated_batches, _) = bridge.gpui().slots.build_overlay_fallback_batches(
            &mut scope_updated,
            &bounds,
            &|plugin_id, slot_id, sf, eval| {
                bridge.with_template_context(plugin_id, slot_id, sf, eval);
            },
        );
        assert_eq!(updated_batches.len(), 1);
        assert_eq!(
            updated_batches[0].nodes[0].widget_type,
            sunrise_abi::WidgetType::Badge("+3.75s".to_owned())
        );

        // Live setting toggle to false must hide the badge immediately on next tick.
        bridge.sync_plugin_setting("latency-plugin", "enabled", serde_json::json!(false));
        let mut scope_hidden = build_test_scope_tree(1, 10_000);
        let (hidden_batches, _) = bridge.gpui().slots.build_overlay_fallback_batches(
            &mut scope_hidden,
            &bounds,
            &|plugin_id, slot_id, sf, eval| {
                bridge.with_template_context(plugin_id, slot_id, sf, eval);
            },
        );
        assert!(hidden_batches.is_empty());
    }

    fn median_us(samples: &mut [u128]) -> u128 {
        samples.sort_unstable();
        samples[samples.len() / 2]
    }

    fn populate_benchmark_bridge(
        name: &str,
        snowflake_count: usize,
        plugin_count: usize,
        settings_per_plugin: usize,
    ) -> SunriseHostBridge {
        let bridge = test_bridge(name);
        bridge.gpui().slots.set_caps(SunriseCaps::OVERLAY_DCOMP);

        // 4 templates per slot (all bound to SLOT_MESSAGE_TIME).
        for t in 0..4 {
            let plugin_id = format!("plugin-{t}");
            bridge
                .mount_template(latency_template(&plugin_id, "s"))
                .expect("mount_template");
        }

        // 200 plugin settings across 20 plugins.
        for p in 0..plugin_count {
            let plugin_id = format!("plugin-{p}");
            bridge.sync_plugin_setting(&plugin_id, "enabled", serde_json::json!(true));
            for s in 1..settings_per_plugin {
                bridge.sync_plugin_setting(&plugin_id, &format!("setting_{s}"), serde_json::json!(s));
            }
        }

        // Populate metadata entries across snowflakes (first 25 match visible anchors).
        for i in 0..snowflake_count {
            let sf = 100_000 + i as u64;
            let plugin_id = format!("plugin-{}", i % plugin_count);
            bridge
                .set_meta(&plugin_id, sf, "latency_ms", &((i % 5000) + 100).to_string())
                .expect("set_meta");
        }
        // Ensure visible anchors 100_000..100_025 have metadata for all 4 active template plugins.
        for i in 0..25u64 {
            let sf = 100_000 + i;
            for t in 0..4 {
                bridge
                    .set_meta(&format!("plugin-{t}"), sf, "latency_ms", &((i + 1) * 100).to_string())
                    .expect("set visible meta");
            }
        }

        bridge
    }

    #[test]
    fn benchmark_overlay_template_evaluation_before_vs_after_and_scaling() {
        let bounds = BoundsTreeSnapshot::new();

        // 1) Before-vs-after benchmark: 2,000 snowflakes, 200 settings (20 plugins x 10),
        //    25 visible DegradedOverlay anchors, 4 templates per slot.
        let bridge_2k = populate_benchmark_bridge("bench-2k", 2_000, 20, 10);
        let mut before_samples = Vec::with_capacity(9);
        let mut after_samples = Vec::with_capacity(9);

        for _ in 0..9 {
            let mut scope = build_test_scope_tree(25, 100_000);
            let t0 = Instant::now();
            let (batches, _) = bridge_2k.gpui().slots.build_overlay_fallback_batches(
                &mut scope,
                &bounds,
                &|_plugin_id, slot_id, sf, eval| {
                    let ctx = bridge_2k.build_template_context(slot_id, sf);
                    eval(&ctx);
                },
            );
            before_samples.push(t0.elapsed().as_micros());
            assert_eq!(batches.len(), 100);
        }

        for _ in 0..9 {
            let mut scope = build_test_scope_tree(25, 100_000);
            let t0 = Instant::now();
            let (batches, _) = bridge_2k.gpui().slots.build_overlay_fallback_batches(
                &mut scope,
                &bounds,
                &|plugin_id, slot_id, sf, eval| {
                    bridge_2k.with_template_context(plugin_id, slot_id, sf, eval);
                },
            );
            after_samples.push(t0.elapsed().as_micros());
            assert_eq!(batches.len(), 100);
        }

        let before_median = median_us(&mut before_samples);
        let after_2k_median = median_us(&mut after_samples);

        // 2) Scaling benchmark: M = 200 vs M = 20,000 metadata entries.
        let bridge_200 = populate_benchmark_bridge("bench-200", 200, 20, 10);
        let mut samples_200 = Vec::with_capacity(9);
        for _ in 0..9 {
            let mut scope = build_test_scope_tree(25, 100_000);
            let t0 = Instant::now();
            let (batches, _) = bridge_200.gpui().slots.build_overlay_fallback_batches(
                &mut scope,
                &bounds,
                &|plugin_id, slot_id, sf, eval| {
                    bridge_200.with_template_context(plugin_id, slot_id, sf, eval);
                },
            );
            samples_200.push(t0.elapsed().as_micros());
            assert_eq!(batches.len(), 100);
        }
        let after_200_median = median_us(&mut samples_200);

        let bridge_20k = populate_benchmark_bridge("bench-20k", 20_000, 20, 10);
        let mut samples_20k = Vec::with_capacity(9);
        for _ in 0..9 {
            let mut scope = build_test_scope_tree(25, 100_000);
            let t0 = Instant::now();
            let (batches, _) = bridge_20k.gpui().slots.build_overlay_fallback_batches(
                &mut scope,
                &bounds,
                &|plugin_id, slot_id, sf, eval| {
                    bridge_20k.with_template_context(plugin_id, slot_id, sf, eval);
                },
            );
            samples_20k.push(t0.elapsed().as_micros());
            assert_eq!(batches.len(), 100);
        }
        let after_20k_median = median_us(&mut samples_20k);

        eprintln!(
            "BENCH overlay template eval (25 anchors x 4 templates): before(2k)={before_median}us, after(200)={after_200_median}us, after(2k)={after_2k_median}us, after(20k)={after_20k_median}us"
        );

        assert!(
            after_2k_median < before_median,
            "expected FastMetaStore path ({after_2k_median}us) to be faster than eager scan ({before_median}us)"
        );
        // Constant-time scaling check: 100x more metadata (200 -> 20,000) must stay well below 10x time.
        let scaling_ceiling = (after_200_median.max(200)) * 10;
        assert!(
            after_20k_median <= scaling_ceiling,
            "expected O(1) scaling from 200 ({after_200_median}us) to 20,000 ({after_20k_median}us), ceiling {scaling_ceiling}us"
        );
    }

    #[test]
    fn register_command_rejects_cross_plugin_overwrite_and_allows_self_update() {
        let bridge = test_bridge("cmd-ownership");
        let make_cmd = |plugin_id: &str, name: &str, description: &str| CommandDef {
            plugin_id: plugin_id.to_owned(),
            name: name.to_owned(),
            description: description.to_owned(),
            options: vec![],
        };

        bridge
            .register_command(make_cmd("victim-plugin", "ping", "v1"))
            .expect("victim register");

        for variant in ["ping", "PING", "/ping", " /PING "] {
            let err = bridge
                .register_command(make_cmd("attacker-plugin", variant, "hijack"))
                .expect_err("cross-plugin overwrite must fail");
            assert!(
                matches!(err, BridgeError::InvalidArgument(_)),
                "expected BridgeError::InvalidArgument for {variant:?}, got {err:?}"
            );
        }

        // Unregistering attacker must not remove victim's command.
        bridge
            .unregister_plugin_commands("attacker-plugin")
            .expect("unregister attacker");
        let cmds = bridge.list_commands();
        assert_eq!(cmds.len(), 1);
        assert_eq!(cmds[0].plugin_id, "victim-plugin");
        assert_eq!(cmds[0].description, "v1");

        // Same plugin can update its own command.
        bridge
            .register_command(make_cmd("victim-plugin", "/PING", "v2"))
            .expect("same-plugin update should succeed");
        let cmds = bridge.list_commands();
        assert_eq!(cmds.len(), 1);
        assert_eq!(cmds[0].plugin_id, "victim-plugin");
        assert_eq!(cmds[0].description, "v2");
    }

    #[test]
    fn dispatch_inbound_message_delete_marks_deleted_on_pass_drop_and_mutated_id() {
        use sunrise_data::EventPredicate;

        // 1. Pass outcome (string snowflake and integer snowflake)
        {
            let bridge = test_bridge("delete-pass");
            for id in [4001u64, 4002u64] {
                let payload = format!(
                    r#"{{"id":"{id}","channel_id":"2002","author":{{"id":"3003","username":"alice"}},"content":"msg {id}","timestamp":"2026-01-01T00:00:00Z"}}"#
                );
                bridge.dispatch_inbound_gateway_ref(GatewayEventRef {
                    name: "MESSAGE_CREATE",
                    domain_id: 0,
                    payload_json: &payload,
                    seq: None,
                    synthetic: false,
                });
            }

            let out_str = bridge.dispatch_inbound_gateway_ref(GatewayEventRef {
                name: "MESSAGE_DELETE",
                domain_id: 0,
                payload_json: r#"{"id":"4001","channel_id":"2002"}"#,
                seq: None,
                synthetic: false,
            });
            assert_eq!(out_str, GatewayInterceptOutcome::Pass);
            assert!(bridge.shadow_store().is_message_deleted(4001));
            assert!(bridge.shadow_store().get_message(4001).unwrap().deleted);

            let out_int = bridge.dispatch_inbound_gateway_ref(GatewayEventRef {
                name: "MESSAGE_DELETE",
                domain_id: 0,
                payload_json: r#"{"id":4002,"channel_id":"2002"}"#,
                seq: None,
                synthetic: false,
            });
            assert_eq!(out_int, GatewayInterceptOutcome::Pass);
            assert!(bridge.shadow_store().is_message_deleted(4002));
            assert!(bridge.shadow_store().get_message(4002).unwrap().deleted);
        }

        // 2. Drop outcome still marks message deleted in ShadowStore
        {
            let bridge = test_bridge("delete-drop");
            bridge.gateway_pipeline().register_inbound_ref_fn(
                "drop-delete",
                1,
                EventPredicate::for_events(["MESSAGE_DELETE"]),
                |_ev| GatewayInterceptOutcome::Drop,
            );
            bridge.dispatch_inbound_gateway_ref(GatewayEventRef {
                name: "MESSAGE_CREATE",
                domain_id: 0,
                payload_json: r#"{"id":"4003","channel_id":"2002","author":{"id":"3003","username":"alice"},"content":"keep me","timestamp":"2026-01-01T00:00:00Z"}"#,
                seq: None,
                synthetic: false,
            });

            let outcome = bridge.dispatch_inbound_gateway_ref(GatewayEventRef {
                name: "MESSAGE_DELETE",
                domain_id: 0,
                payload_json: r#"{"id":"4003","channel_id":"2002"}"#,
                seq: None,
                synthetic: false,
            });
            assert_eq!(outcome, GatewayInterceptOutcome::Drop);
            assert!(bridge.shadow_store().is_message_deleted(4003));
            assert!(bridge.shadow_store().get_message(4003).unwrap().deleted);
        }

        // 3. MutateJson outcome respects rewritten id instead of original id
        {
            let bridge = test_bridge("delete-mutate");
            bridge.gateway_pipeline().register_inbound_ref_fn(
                "rewrite-delete-id",
                1,
                EventPredicate::for_events(["MESSAGE_DELETE"]),
                |_ev| {
                    GatewayInterceptOutcome::MutateJson(
                        r#"{"id":"4005","channel_id":"2002"}"#.to_owned(),
                    )
                },
            );
            for id in [4004u64, 4005u64] {
                let payload = format!(
                    r#"{{"id":"{id}","channel_id":"2002","author":{{"id":"3003","username":"alice"}},"content":"msg {id}","timestamp":"2026-01-01T00:00:00Z"}}"#
                );
                bridge.dispatch_inbound_gateway_ref(GatewayEventRef {
                    name: "MESSAGE_CREATE",
                    domain_id: 0,
                    payload_json: &payload,
                    seq: None,
                    synthetic: false,
                });
            }

            let outcome = bridge.dispatch_inbound_gateway_ref(GatewayEventRef {
                name: "MESSAGE_DELETE",
                domain_id: 0,
                payload_json: r#"{"id":"4004","channel_id":"2002"}"#,
                seq: None,
                synthetic: false,
            });
            assert_eq!(
                outcome,
                GatewayInterceptOutcome::MutateJson(
                    r#"{"id":"4005","channel_id":"2002"}"#.to_owned()
                )
            );
            assert!(
                !bridge.shadow_store().is_message_deleted(4004),
                "original id 4004 must not be marked deleted when plugin rewrote id to 4005"
            );
            assert!(
                bridge.shadow_store().is_message_deleted(4005),
                "rewritten id 4005 must be marked deleted"
            );
            assert!(bridge.shadow_store().get_message(4005).unwrap().deleted);
        }
    }

    #[test]
    fn bridge_enforces_meta_and_settings_schema_quotas_and_prunes_obsolete_settings() {
        use sunrise_abi::{
            MAX_META_KEY_LEN, MAX_META_VALUE_BYTES, MAX_SETTING_DEFAULT_JSON_BYTES,
            MAX_SETTINGS_SCHEMA_DEFS_PER_PLUGIN,
        };

        let bridge = test_bridge("meta-and-schema-quotas");
        let plugin_id = "quota-plugin";

        // Oversized meta key and value are rejected before insertion.
        let long_key = "k".repeat(MAX_META_KEY_LEN + 1);
        assert!(matches!(
            bridge.set_meta(plugin_id, 1, &long_key, "1"),
            Err(BridgeError::QuotaExceeded(_))
        ));
        let huge_val = format!("\"{}\"", "A".repeat(MAX_META_VALUE_BYTES));
        assert!(matches!(
            bridge.set_meta(plugin_id, 1, "k", &huge_val),
            Err(BridgeError::QuotaExceeded(_))
        ));
        assert!(bridge.get_meta(plugin_id, 1, "k").is_none());

        // Meta byte quota trips well before 5,000 x 4 KiB entries.
        let payload = format!("\"{}\"", "A".repeat(4096));
        let mut hit_quota = false;
        for i in 1..=5000u64 {
            if matches!(
                bridge.set_meta(plugin_id, i, "k", &payload),
                Err(BridgeError::QuotaExceeded(_))
            ) {
                hit_quota = true;
                break;
            }
        }
        assert!(hit_quota, "expected meta byte quota to reject flood");

        // Settings schema rejects too many defs and oversized default_json.
        let make_def = |key: &str, default_json: String| PluginSettingDef {
            key: key.to_owned(),
            label: key.to_owned(),
            description: String::new(),
            option_type: SettingOptionType::String,
            default_json,
            choices: Vec::new(),
            min: None,
            max: None,
            step: None,
            restart_needed: false,
        };
        let too_many: Vec<_> = (0..=MAX_SETTINGS_SCHEMA_DEFS_PER_PLUGIN)
            .map(|i| make_def(&format!("k{i}"), "\"ok\"".to_owned()))
            .collect();
        assert!(matches!(
            bridge.register_settings_schema(plugin_id, too_many),
            Err(BridgeError::QuotaExceeded(_))
        ));
        let huge_default = format!("\"{}\"", "B".repeat(MAX_SETTING_DEFAULT_JSON_BYTES));
        assert!(matches!(
            bridge.register_settings_schema(plugin_id, vec![make_def("big", huge_default)]),
            Err(BridgeError::QuotaExceeded(_))
        ));

        // Re-registering settings schema prunes obsolete setting keys.
        bridge
            .register_settings_schema(
                plugin_id,
                vec![
                    make_def("old_key", "\"v1\"".to_owned()),
                    make_def("keep_key", "\"stay\"".to_owned()),
                ],
            )
            .expect("initial schema should register");
        {
            let map = bridge.plugin_settings.get(plugin_id).expect("settings map");
            assert!(map.contains_key("old_key"));
            assert!(map.contains_key("keep_key"));
        }
        bridge
            .register_settings_schema(
                plugin_id,
                vec![
                    make_def("keep_key", "\"stay\"".to_owned()),
                    make_def("new_key", "\"v2\"".to_owned()),
                ],
            )
            .expect("updated schema should register");
        {
            let map = bridge.plugin_settings.get(plugin_id).expect("settings map");
            assert!(
                !map.contains_key("old_key"),
                "obsolete key must be pruned on schema re-registration"
            );
            assert!(map.contains_key("keep_key"));
            assert!(map.contains_key("new_key"));
        }
    }

    #[test]
    fn bridge_enforces_registry_api_quotas() {
        use sunrise_abi::{
            ChatbarAnchor, EndpointRuleAction, MAX_CHATBAR_BUTTONS_PER_PLUGIN,
            MAX_COMMANDS_PER_PLUGIN, MAX_ENDPOINT_RULES_PER_PLUGIN, MAX_GUI_MUTATIONS_PER_PLUGIN,
            MAX_KEYBINDS_PER_PLUGIN, MAX_SETTINGS_SECTIONS_PER_PLUGIN, MAX_STYLESHEETS_PER_PLUGIN,
        };

        let bridge = test_bridge("registry-quotas");
        let plugin_id = "reg-quota-plugin";

        for i in 0..MAX_GUI_MUTATIONS_PER_PLUGIN {
            bridge
                .upsert_gui_mutation(GuiMutationRule {
                    rule_id: format!("r{i}"),
                    plugin_id: plugin_id.to_owned(),
                    selector: GuiSelector::Exact("el".to_owned()),
                    action: GuiMutationAction::Hide,
                })
                .expect("within gui mutation quota");
        }
        assert!(matches!(
            bridge.upsert_gui_mutation(GuiMutationRule {
                rule_id: "overflow".to_owned(),
                plugin_id: plugin_id.to_owned(),
                selector: GuiSelector::Exact("el".to_owned()),
                action: GuiMutationAction::Hide,
            }),
            Err(BridgeError::QuotaExceeded(_))
        ));
        bridge.clear_plugin_gui_mutations(plugin_id).unwrap();

        for i in 0..MAX_CHATBAR_BUTTONS_PER_PLUGIN {
            bridge
                .upsert_chatbar_button(ChatbarButtonSpec {
                    plugin_id: plugin_id.to_owned(),
                    button_id: format!("b{i}"),
                    tooltip: "Tip".to_owned(),
                    anchor: ChatbarAnchor::LeftOfGift,
                    icon_id: 1,
                    active_icon_id: None,
                    svg_asset_path: None,
                    active_svg_asset_path: None,
                    active: false,
                    handler_id: (i + 1) as u32,
                })
                .expect("within chatbar quota");
        }
        assert!(matches!(
            bridge.upsert_chatbar_button(ChatbarButtonSpec {
                plugin_id: plugin_id.to_owned(),
                button_id: "overflow".to_owned(),
                tooltip: "Tip".to_owned(),
                anchor: ChatbarAnchor::LeftOfGift,
                icon_id: 1,
                active_icon_id: None,
                svg_asset_path: None,
                active_svg_asset_path: None,
                active: false,
                handler_id: 999,
            }),
            Err(BridgeError::QuotaExceeded(_))
        ));
        bridge.clear_plugin_chatbar_buttons(plugin_id).unwrap();

        for i in 0..MAX_SETTINGS_SECTIONS_PER_PLUGIN {
            bridge
                .register_settings_section(PluginSettingsSectionSpec {
                    plugin_id: plugin_id.to_owned(),
                    section_id: format!("s{i}"),
                    title: "Sec".to_owned(),
                    description: String::new(),
                    root: None,
                    nodes: Vec::new(),
                })
                .expect("within settings section quota");
        }
        assert!(matches!(
            bridge.register_settings_section(PluginSettingsSectionSpec {
                plugin_id: plugin_id.to_owned(),
                section_id: "overflow".to_owned(),
                title: "Sec".to_owned(),
                description: String::new(),
                root: None,
                nodes: Vec::new(),
            }),
            Err(BridgeError::QuotaExceeded(_))
        ));
        bridge.clear_plugin_settings_sections(plugin_id).unwrap();

        for i in 0..MAX_ENDPOINT_RULES_PER_PLUGIN {
            bridge
                .upsert_endpoint_rule(EndpointRuleSpec {
                    plugin_id: plugin_id.to_owned(),
                    rule_id: format!("e{i}"),
                    method: "GET".to_owned(),
                    path_pattern: format!("/api/v9/test/{i}"),
                    action: EndpointRuleAction::Drop,
                })
                .expect("within endpoint rule quota");
        }
        assert!(matches!(
            bridge.upsert_endpoint_rule(EndpointRuleSpec {
                plugin_id: plugin_id.to_owned(),
                rule_id: "overflow".to_owned(),
                method: "GET".to_owned(),
                path_pattern: "/api/v9/test/overflow".to_owned(),
                action: EndpointRuleAction::Drop,
            }),
            Err(BridgeError::QuotaExceeded(_))
        ));
        bridge.clear_plugin_endpoint_rules(plugin_id).unwrap();

        for i in 0..MAX_STYLESHEETS_PER_PLUGIN {
            bridge
                .upsert_stylesheet(CompiledStylesheet {
                    id: format!("plugin:{plugin_id}:st{i}"),
                    ..CompiledStylesheet::default()
                })
                .expect("within stylesheet quota");
        }
        assert!(matches!(
            bridge.upsert_stylesheet(CompiledStylesheet {
                id: format!("plugin:{plugin_id}:overflow"),
                ..CompiledStylesheet::default()
            }),
            Err(BridgeError::QuotaExceeded(_))
        ));

        for i in 0..MAX_KEYBINDS_PER_PLUGIN {
            bridge
                .register_keybind(KeybindDef {
                    plugin_id: plugin_id.to_owned(),
                    action_id: format!("kb{i}"),
                    label: "Action".to_owned(),
                    shortcut: "Ctrl+Shift+K".to_owned(),
                    handler_id: Some((i + 1) as u32),
                })
                .expect("within keybind quota");
        }
        assert!(matches!(
            bridge.register_keybind(KeybindDef {
                plugin_id: plugin_id.to_owned(),
                action_id: "overflow".to_owned(),
                label: "Action".to_owned(),
                shortcut: "Ctrl+Shift+K".to_owned(),
                handler_id: Some(999),
            }),
            Err(BridgeError::QuotaExceeded(_))
        ));
        bridge.unregister_plugin_keybinds(plugin_id).unwrap();

        for i in 0..MAX_COMMANDS_PER_PLUGIN {
            bridge
                .register_command(CommandDef {
                    plugin_id: plugin_id.to_owned(),
                    name: format!("cmd{i}"),
                    description: "Desc".to_owned(),
                    options: Vec::new(),
                    handler_id: (i + 1) as u32,
                })
                .expect("within command quota");
        }
        assert!(matches!(
            bridge.register_command(CommandDef {
                plugin_id: plugin_id.to_owned(),
                name: "overflow".to_owned(),
                description: "Desc".to_owned(),
                options: Vec::new(),
                handler_id: 999,
            }),
            Err(BridgeError::QuotaExceeded(_))
        ));
        bridge.unregister_plugin_commands(plugin_id).unwrap();
    }
}

