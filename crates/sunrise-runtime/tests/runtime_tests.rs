use parking_lot::Mutex;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::io::Cursor;
use std::sync::Arc;
use std::time::{Duration, Instant};
use sunrise_abi::ui::{
    ChatbarButtonSpec, ContextMenuItemSpec, GuiMutationRule, PluginSettingsSectionSpec,
    TitleBarButtonSpec,
};
use sunrise_abi::{
    MAX_MEDIA_WATCHERS_PER_PLUGIN, MAX_PRESENCE_WATCHERS_PER_PLUGIN, MediaAbilities, MediaApp,
    MediaCommand, MediaState, RepeatMode,
};
use sunrise_abi::{
    ActivityRecord, BindTarget, BridgeError, ChannelRecord, CommandDef, CommandOption,
    CommandOptionType, CompiledStylesheet, EndpointRuleAction, EndpointRuleSpec, ExprValue,
    GatewayEvent, GatewayInterceptOutcome, GuildRecord, HttpMethod, HydrationLevel, MenuTarget, MenuType, IntrinsicSize,
    KeybindDef, MemberRecord, MessageEdit, MessageRecord, ModalSpec, MotionPreset, NoticeRequest,
    OwnedUiEvent, PluginManifest, PluginPermission, PluginSettingDef, PresenceRecord,
    ReadStateRecord, RelationshipRecord, RestRequest, RestResponse, ScrollPolicy,
    SettingOptionType, SettingSelectChoice, ShadowStoreReader, SlotCommitBatch, SlotStatus,
    Snowflake, StyleProps, TemplateDef, TemplateExpr, TypingRecord, UiEvent, UiNode, UiOp,
    StorageProvider, UserRecord, VoiceStateRecord, WidgetType,
};
use sunrise_runtime::{
    ActivityAssets, ActivityPayload, ActivityTimestamps, CommandRegistry, ExtendedOptionType,
    ExternalFetchHandler, FetchDone, IPC_OP_FRAME, IPC_OP_HANDSHAKE, IpcRpcClient, JsHostConfig,
    MAX_CORE_PACKED_STRING_BYTES, PermissionBroker, PluginSettingSchema, RuntimeConfig,
    RuntimeError, SlotEvalResult, SlotEvaluator, SunriseRuntime, TemplateScratch, WasmHostConfig,
    WasmPluginInfo,
    compute_aot_cache_key, decode_ipc_frame, encode_ipc_frame, generate_settings_form,
    generate_settings_form_from_defs,
};
#[cfg(feature = "ts-strip")]
use sunrise_runtime::{is_ts_strip_enabled, strip_typescript};

struct CountingAlloc;

thread_local! {
    static THREAD_ALLOC_COUNT: Cell<usize> = const { Cell::new(0) };
    static THREAD_PEAK_ALLOC_BYTES: Cell<usize> = const { Cell::new(0) };
}

unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let _ = THREAD_ALLOC_COUNT.try_with(|c| c.set(c.get() + 1));
        let _ = THREAD_PEAK_ALLOC_BYTES.try_with(|p| {
            if layout.size() > p.get() {
                p.set(layout.size());
            }
        });
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static GLOBAL_ALLOC: CountingAlloc = CountingAlloc;

struct TestBridge {
    users: Mutex<BTreeMap<Snowflake, UserRecord>>,
    guilds: Mutex<BTreeMap<Snowflake, GuildRecord>>,
    channels: Mutex<BTreeMap<Snowflake, ChannelRecord>>,
    relationships: Mutex<Vec<RelationshipRecord>>,
    messages: Mutex<BTreeMap<Snowflake, MessageRecord>>,
    deleted: Mutex<BTreeMap<Snowflake, bool>>,
    meta: Mutex<BTreeMap<(String, Snowflake, String), String>>,
    kv: Mutex<BTreeMap<(String, String), String>>,
    secrets: Mutex<BTreeMap<(String, String), String>>,
    styles: Mutex<BTreeMap<String, CompiledStylesheet>>,
    style_enabled: Mutex<BTreeMap<String, bool>>,
    templates: Mutex<Vec<TemplateDef>>,
    batches: Mutex<Vec<SlotCommitBatch>>,
    drawn_rows: Mutex<BTreeMap<Snowflake, Option<u32>>>,
    commands: Mutex<Vec<CommandDef>>,
    keybinds: Mutex<Vec<KeybindDef>>,
    reply_moves: Mutex<Vec<sunrise_abi::ReplyMove>>,
    delete_key: Mutex<Option<sunrise_abi::DeleteKey>>,
    account_actions: Mutex<Vec<sunrise_abi::AccountAction>>,
    shows_activity: Mutex<Option<bool>>,
    media_watches: Mutex<Vec<u32>>,
    fail_media_watch: std::sync::atomic::AtomicBool,
    media_commands: Mutex<Vec<MediaCommand>>,
    media_heard: Mutex<Vec<u32>>,
    presence_watch_calls: Mutex<Vec<(String, u32)>>,
    presence_unwatch_calls: Mutex<Vec<(String, u32)>>,
    read_requests: Mutex<Vec<sunrise_abi::MarkAllRead>>,
    expression_menu: Mutex<Option<sunrise_abi::ExpressionMenuItem>>,
    added_expressions: Mutex<Vec<sunrise_abi::AddExpression>>,
    volume_calls: Mutex<Vec<String>>,
    notices: Mutex<Vec<NoticeRequest>>,
    logs: Mutex<Vec<(String, String, String)>>,
    replays: Mutex<Vec<sunrise_abi::SyntheticReplayRequest>>,
    slot_status_map: Mutex<BTreeMap<String, SlotStatus>>,
    last_rest: Mutex<Option<RestRequest>>,
    rest_hook: Mutex<Option<Arc<dyn Fn(&RestRequest) + Send + Sync>>>,
    gui_rules: Mutex<Vec<GuiMutationRule>>,
    svg_assets: Mutex<BTreeMap<(String, String), Vec<u8>>>,
    chatbar_buttons: Mutex<Vec<ChatbarButtonSpec>>,
    title_bar_buttons: Mutex<Vec<TitleBarButtonSpec>>,
    context_menu_items: Mutex<Vec<ContextMenuItemSpec>>,
    settings_sections: Mutex<Vec<PluginSettingsSectionSpec>>,
    settings_schemas: Mutex<BTreeMap<String, Vec<PluginSettingDef>>>,
    opened_modals: Mutex<Vec<ModalSpec>>,
    settings_page_active: std::sync::atomic::AtomicBool,
    unmounted_targets: Mutex<Vec<(String, String, Option<Snowflake>)>>,
    endpoint_rules: Mutex<Vec<EndpointRuleSpec>>,
    decorator_calls: Mutex<Vec<String>>,
    decorator_places: Mutex<Vec<sunrise_abi::DecorationPlace>>,
}

impl Default for TestBridge {
    fn default() -> Self {
        Self {
            users: Mutex::new(BTreeMap::new()),
            guilds: Mutex::new(BTreeMap::new()),
            channels: Mutex::new(BTreeMap::new()),
            relationships: Mutex::new(Vec::new()),
            messages: Mutex::new(BTreeMap::new()),
            deleted: Mutex::new(BTreeMap::new()),
            meta: Mutex::new(BTreeMap::new()),
            kv: Mutex::new(BTreeMap::new()),
            secrets: Mutex::new(BTreeMap::new()),
            styles: Mutex::new(BTreeMap::new()),
            style_enabled: Mutex::new(BTreeMap::new()),
            templates: Mutex::new(Vec::new()),
            batches: Mutex::new(Vec::new()),
            drawn_rows: Mutex::default(),
            commands: Mutex::new(Vec::new()),
            keybinds: Mutex::new(Vec::new()),
            reply_moves: Mutex::new(Vec::new()),
            delete_key: Mutex::new(None),
            account_actions: Mutex::new(Vec::new()),
            shows_activity: Mutex::new(None),
            media_watches: Mutex::new(Vec::new()),
            fail_media_watch: std::sync::atomic::AtomicBool::new(false),
            media_commands: Mutex::new(Vec::new()),
            media_heard: Mutex::new(Vec::new()),
            presence_watch_calls: Mutex::new(Vec::new()),
            presence_unwatch_calls: Mutex::new(Vec::new()),
            read_requests: Mutex::new(Vec::new()),
            expression_menu: Mutex::new(None),
            added_expressions: Mutex::new(Vec::new()),
            volume_calls: Mutex::new(Vec::new()),
            notices: Mutex::new(Vec::new()),
            logs: Mutex::new(Vec::new()),
            replays: Mutex::new(Vec::new()),
            slot_status_map: Mutex::new(BTreeMap::new()),
            last_rest: Mutex::new(None),
            rest_hook: Mutex::new(None),
            gui_rules: Mutex::new(Vec::new()),
            svg_assets: Mutex::new(BTreeMap::new()),
            chatbar_buttons: Mutex::new(Vec::new()),
            title_bar_buttons: Mutex::new(Vec::new()),
            context_menu_items: Mutex::new(Vec::new()),
            settings_sections: Mutex::new(Vec::new()),
            settings_schemas: Mutex::new(BTreeMap::new()),
            opened_modals: Mutex::new(Vec::new()),
            settings_page_active: std::sync::atomic::AtomicBool::new(false),
            unmounted_targets: Mutex::new(Vec::new()),
            endpoint_rules: Mutex::new(Vec::new()),
            decorator_calls: Mutex::new(Vec::new()),
            decorator_places: Mutex::new(Vec::new()),
        }
    }
}

impl ShadowStoreReader for TestBridge {
    fn get_user(&self, user_id: Snowflake) -> Option<UserRecord> {
        self.users.lock().get(&user_id).cloned()
    }
    fn get_guild(&self, guild_id: Snowflake) -> Option<GuildRecord> {
        let guilds = self.guilds.lock();
        if !guilds.is_empty() {
            return guilds.get(&guild_id).cloned();
        }
        Some(GuildRecord {
            id: 1,
            name: "Sunrise".to_owned(),
            icon: None,
            owner_id: 42,
            member_count: 100,
            features: Vec::new(),
            roles: BTreeMap::new(),
            hydration: HydrationLevel::Full,
        })
    }
    fn get_channel(&self, channel_id: Snowflake) -> Option<ChannelRecord> {
        let channels = self.channels.lock();
        if !channels.is_empty() {
            return channels.get(&channel_id).cloned();
        }
        Some(ChannelRecord {
            id: channel_id,
            guild_id: Some(1),
            channel_type: 0,
            name: Some("general".to_owned()),
            topic: None,
            position: Some(0),
            parent_id: None,
            nsfw: false,
            last_message_id: None,
            recipient_ids: Vec::new(),
        })
    }
    fn get_member(&self, _guild_id: Snowflake, _user_id: Snowflake) -> Option<MemberRecord> {
        None
    }
    fn get_message(&self, message_id: Snowflake) -> Option<MessageRecord> {
        self.messages.lock().get(&message_id).cloned()
    }
    fn get_voice_state(&self, _user_id: Snowflake) -> Option<VoiceStateRecord> {
        None
    }
    fn get_presence(&self, _user_id: Snowflake) -> Option<PresenceRecord> {
        Some(PresenceRecord {
            user_id: 42,
            guild_id: Some(1),
            status: "online".to_owned(),
            desktop_status: Some("online".to_owned()),
            mobile_status: None,
            web_status: None,
            embedded_status: None,
            vr_status: None,
            activities: vec![ActivityRecord {
                name: "Rust".to_owned(),
                activity_type: 0,
                details: None,
                state: None,
                start_ms: None,
                end_ms: None,
            }],
        })
    }
    fn get_relationships(&self) -> Vec<RelationshipRecord> {
        self.relationships.lock().clone()
    }
    fn find_dm_channel(&self, user_id: Snowflake) -> Option<ChannelRecord> {
        self.channels
            .lock()
            .values()
            .find(|ch| ch.channel_type == 1 && ch.guild_id.is_none() && ch.recipient_ids.contains(&user_id))
            .cloned()
    }
    fn is_message_deleted(&self, message_id: Snowflake) -> bool {
        self.deleted.lock().get(&message_id).copied().unwrap_or(false)
    }
    fn get_message_edits(&self, _message_id: Snowflake) -> Vec<MessageEdit> {
        Vec::new()
    }
    fn current_user_id(&self) -> Option<Snowflake> {
        Some(42)
    }
    fn get_read_state(&self, _channel_id: Snowflake) -> Option<ReadStateRecord> {
        None
    }
    fn get_typing(&self, _channel_id: Snowflake) -> Vec<TypingRecord> {
        Vec::new()
    }
}

impl sunrise_abi::MetaStore for TestBridge {
    fn get_meta(&self, scope: &str, id: Snowflake, key: &str) -> Option<String> {
        self.meta
            .lock()
            .get(&(scope.to_owned(), id, key.to_owned()))
            .cloned()
    }
    fn set_meta(&self, scope: &str, id: Snowflake, key: &str, value_json: &str) -> Result<(), BridgeError> {
        self.meta
            .lock()
            .insert((scope.to_owned(), id, key.to_owned()), value_json.to_owned());
        Ok(())
    }
    fn remove_meta(&self, scope: &str, id: Snowflake, key: &str) -> Result<(), BridgeError> {
        self.meta
            .lock()
            .remove(&(scope.to_owned(), id, key.to_owned()));
        Ok(())
    }
    fn snapshot_meta(&self, scope: &str, id: Snowflake) -> BTreeMap<String, String> {
        self.meta
            .lock()
            .iter()
            .filter(|((s, i, _), _)| s == scope && *i == id)
            .map(|((_, _, k), v)| (k.clone(), v.clone()))
            .collect()
    }
    fn clear_meta_scope(&self, scope: &str) -> Result<(), BridgeError> {
        self.meta.lock().retain(|(s, _, _), _| s != scope);
        Ok(())
    }
}

impl sunrise_abi::SlotCommitSink for TestBridge {
    fn commit_slot_batch(&self, batch: SlotCommitBatch) -> Result<(), BridgeError> {
        self.batches.lock().push(batch);
        Ok(())
    }
    fn mount_template(&self, template: TemplateDef) -> Result<(), BridgeError> {
        self.templates.lock().push(template);
        Ok(())
    }
    fn unmount_plugin_slots(&self, plugin_id: &str) -> Result<(), BridgeError> {
        self.templates.lock().retain(|t| t.plugin_id != plugin_id);
        self.batches.lock().retain(|b| b.plugin_id != plugin_id);
        Ok(())
    }
    fn unmount_slot_target(
        &self,
        plugin_id: &str,
        slot_id: &str,
        target_id: Option<Snowflake>,
    ) -> Result<(), BridgeError> {
        self.unmounted_targets
            .lock()
            .push((plugin_id.to_owned(), slot_id.to_owned(), target_id));
        match target_id {
            Some(tid) => self
                .batches
                .lock()
                .retain(|b| !(b.plugin_id == plugin_id && b.slot_id == slot_id && b.target_id == tid)),
            None => self
                .batches
                .lock()
                .retain(|b| !(b.plugin_id == plugin_id && b.slot_id == slot_id)),
        }
        Ok(())
    }
    fn slot_status(&self, slot_id: &str) -> SlotStatus {
        self.slot_status_map
            .lock()
            .get(slot_id)
            .copied()
            .unwrap_or(SlotStatus::ActiveNative)
    }
    fn upsert_gui_mutation(&self, rule: GuiMutationRule) -> Result<(), BridgeError> {
        let mut g = self.gui_rules.lock();
        g.retain(|r| !(r.plugin_id == rule.plugin_id && r.rule_id == rule.rule_id));
        g.push(rule);
        Ok(())
    }
    fn remove_gui_mutation(&self, plugin_id: &str, rule_id: &str) -> Result<(), BridgeError> {
        self.gui_rules
            .lock()
            .retain(|r| !(r.plugin_id == plugin_id && r.rule_id == rule_id));
        Ok(())
    }
    fn clear_plugin_gui_mutations(&self, plugin_id: &str) -> Result<(), BridgeError> {
        self.gui_rules.lock().retain(|r| r.plugin_id != plugin_id);
        Ok(())
    }
    fn register_svg_asset(
        &self,
        plugin_id: &str,
        asset_path: &str,
        svg_bytes: Vec<u8>,
    ) -> Result<(), BridgeError> {
        self.svg_assets
            .lock()
            .insert((plugin_id.to_owned(), asset_path.to_owned()), svg_bytes);
        Ok(())
    }
    fn unregister_plugin_svg_assets(&self, plugin_id: &str) -> Result<(), BridgeError> {
        self.svg_assets.lock().retain(|(p, _), _| p != plugin_id);
        Ok(())
    }
    fn upsert_chatbar_button(&self, button: ChatbarButtonSpec) -> Result<(), BridgeError> {
        let mut g = self.chatbar_buttons.lock();
        g.retain(|b| !(b.plugin_id == button.plugin_id && b.button_id == button.button_id));
        g.push(button);
        Ok(())
    }
    fn remove_chatbar_button(&self, plugin_id: &str, button_id: &str) -> Result<(), BridgeError> {
        self.chatbar_buttons
            .lock()
            .retain(|b| !(b.plugin_id == plugin_id && b.button_id == button_id));
        Ok(())
    }
    fn clear_plugin_chatbar_buttons(&self, plugin_id: &str) -> Result<(), BridgeError> {
        self.chatbar_buttons.lock().retain(|b| b.plugin_id != plugin_id);
        Ok(())
    }
    fn upsert_title_bar_button(&self, button: TitleBarButtonSpec) -> Result<(), BridgeError> {
        let mut buttons = self.title_bar_buttons.lock();
        buttons.retain(|b| b.plugin_id != button.plugin_id || b.button_id != button.button_id);
        buttons.push(button);
        Ok(())
    }
    fn remove_title_bar_button(&self, plugin_id: &str, button_id: &str) -> Result<(), BridgeError> {
        let mut buttons = self.title_bar_buttons.lock();
        buttons.retain(|b| b.plugin_id != plugin_id || b.button_id != button_id);
        Ok(())
    }
    fn clear_plugin_title_bar_buttons(&self, plugin_id: &str) -> Result<(), BridgeError> {
        self.title_bar_buttons.lock().retain(|b| b.plugin_id != plugin_id);
        Ok(())
    }
    fn add_context_menu_item(&self, item: ContextMenuItemSpec) -> Result<(), BridgeError> {
        self.context_menu_items.lock().push(item);
        Ok(())
    }
    fn can_add_context_menu_item(&self, menu: MenuType) -> bool {
        menu == MenuType::User
    }
    fn remove_context_menu_item(&self, plugin_id: &str, item_id: &str) -> Result<(), BridgeError> {
        self.context_menu_items
            .lock()
            .retain(|item| (item.plugin_id.as_str(), item.item_id.as_str()) != (plugin_id, item_id));
        Ok(())
    }
    fn clear_plugin_context_menu_items(&self, plugin_id: &str) -> Result<(), BridgeError> {
        self.context_menu_items.lock().retain(|i| i.plugin_id != plugin_id);
        Ok(())
    }
    fn register_settings_section(
        &self,
        section: PluginSettingsSectionSpec,
    ) -> Result<(), BridgeError> {
        self.settings_sections.lock().push(section);
        Ok(())
    }
    fn clear_plugin_settings_sections(&self, plugin_id: &str) -> Result<(), BridgeError> {
        self.settings_sections.lock().retain(|s| s.plugin_id != plugin_id);
        Ok(())
    }
    fn register_settings_schema(
        &self,
        plugin_id: &str,
        defs: Vec<PluginSettingDef>,
    ) -> Result<(), BridgeError> {
        self.settings_schemas.lock().insert(plugin_id.to_owned(), defs);
        Ok(())
    }
    fn clear_settings_schema(&self, plugin_id: &str) -> Result<(), BridgeError> {
        self.settings_schemas.lock().remove(plugin_id);
        Ok(())
    }
    fn open_modal(&self, modal: ModalSpec) -> Result<(), BridgeError> {
        let mut g = self.opened_modals.lock();
        g.retain(|m| !(m.plugin_id == modal.plugin_id && m.modal_id == modal.modal_id));
        g.push(modal);
        Ok(())
    }
    fn can_open_modal_without_gesture(&self, plugin_id: &str, modal_id: &str) -> bool {
        if self.settings_page_active.load(std::sync::atomic::Ordering::Acquire) {
            return true;
        }
        self.opened_modals
            .lock()
            .last()
            .is_some_and(|m| m.plugin_id == plugin_id && m.modal_id == modal_id)
    }
    fn close_modal(&self, plugin_id: &str, modal_id: Option<&str>) -> Result<(), BridgeError> {
        let mut g = self.opened_modals.lock();
        match modal_id {
            Some(id) => g.retain(|m| !(m.plugin_id == plugin_id && m.modal_id == id)),
            None => g.retain(|m| m.plugin_id != plugin_id),
        }
        Ok(())
    }
    fn clear_plugin_modals(&self, plugin_id: &str) -> Result<(), BridgeError> {
        self.opened_modals.lock().retain(|m| m.plugin_id != plugin_id);
        Ok(())
    }
    fn upsert_endpoint_rule(&self, rule: EndpointRuleSpec) -> Result<(), BridgeError> {
        let mut g = self.endpoint_rules.lock();
        g.retain(|r| !(r.plugin_id == rule.plugin_id && r.rule_id == rule.rule_id));
        g.push(rule);
        Ok(())
    }
    fn remove_endpoint_rule(&self, plugin_id: &str, rule_id: &str) -> Result<(), BridgeError> {
        self.endpoint_rules
            .lock()
            .retain(|r| !(r.plugin_id == plugin_id && r.rule_id == rule_id));
        Ok(())
    }
    fn clear_plugin_endpoint_rules(&self, plugin_id: &str) -> Result<(), BridgeError> {
        self.endpoint_rules
            .lock()
            .retain(|r| r.plugin_id != plugin_id);
        Ok(())
    }
}

impl sunrise_abi::StylesheetRegistry for TestBridge {
    fn upsert_stylesheet(&self, sheet: CompiledStylesheet) -> Result<(), BridgeError> {
        let id = sheet.id.clone();
        self.styles.lock().insert(id.clone(), sheet);
        self.style_enabled.lock().insert(id, true);
        Ok(())
    }
    fn remove_stylesheet(&self, stylesheet_id: &str) -> Result<(), BridgeError> {
        self.styles.lock().remove(stylesheet_id);
        self.style_enabled.lock().remove(stylesheet_id);
        Ok(())
    }
    fn set_stylesheet_enabled(&self, stylesheet_id: &str, enabled: bool) -> Result<(), BridgeError> {
        if self.styles.lock().contains_key(stylesheet_id) {
            self.style_enabled
                .lock()
                .insert(stylesheet_id.to_owned(), enabled);
        }
        Ok(())
    }
    fn list_stylesheet_ids(&self) -> Vec<String> {
        self.styles.lock().keys().cloned().collect()
    }
}

impl sunrise_abi::StorageProvider for TestBridge {
    fn kv_get(&self, namespace: &str, key: &str) -> Result<Option<String>, BridgeError> {
        Ok(self.kv.lock().get(&(namespace.to_owned(), key.to_owned())).cloned())
    }
    fn kv_set(&self, namespace: &str, key: &str, value_json: &str, _ttl_secs: Option<u64>) -> Result<(), BridgeError> {
        self.kv
            .lock()
            .insert((namespace.to_owned(), key.to_owned()), value_json.to_owned());
        Ok(())
    }
    fn kv_delete(&self, namespace: &str, key: &str) -> Result<(), BridgeError> {
        self.kv.lock().remove(&(namespace.to_owned(), key.to_owned()));
        Ok(())
    }
    fn kv_list_keys(&self, namespace: &str, prefix: &str) -> Result<Vec<String>, BridgeError> {
        Ok(self
            .kv
            .lock()
            .keys()
            .filter(|(ns, k)| ns == namespace && k.starts_with(prefix))
            .map(|(_, k)| k.clone())
            .collect())
    }
    fn kv_bytes_used(&self, namespace: &str) -> Result<u64, BridgeError> {
        Ok(self
            .kv
            .lock()
            .iter()
            .filter(|((ns, _), _)| ns == namespace)
            .map(|((_, k), v)| (k.len() + v.len()) as u64)
            .sum())
    }
    fn config_get(&self, _plugin_id: &str) -> Result<Option<String>, BridgeError> {
        Ok(None)
    }
    fn config_set(&self, _plugin_id: &str, _config_json: &str) -> Result<(), BridgeError> {
        Ok(())
    }
    fn secret_get(&self, namespace: &str, key: &str) -> Result<Option<String>, BridgeError> {
        Ok(self
            .secrets
            .lock()
            .get(&(namespace.to_owned(), key.to_owned()))
            .cloned())
    }
    fn secret_set(&self, namespace: &str, key: &str, value: &str) -> Result<(), BridgeError> {
        self.secrets
            .lock()
            .insert((namespace.to_owned(), key.to_owned()), value.to_owned());
        Ok(())
    }
    fn secret_delete(&self, namespace: &str, key: &str) -> Result<(), BridgeError> {
        self.secrets
            .lock()
            .remove(&(namespace.to_owned(), key.to_owned()));
        Ok(())
    }
}

impl sunrise_abi::RestDispatcher for TestBridge {
    fn dispatch_rest(&self, _plugin_id: &str, request: RestRequest) -> Result<RestResponse, BridgeError> {
        *self.last_rest.lock() = Some(request.clone());
        let hook = self.rest_hook.lock().clone();
        if let Some(hook) = hook {
            hook(&request);
        }
        Ok(RestResponse {
            status: 200,
            headers: BTreeMap::from([
                ("content-type".to_owned(), "application/json".to_owned()),
                ("set-cookie".to_owned(), "secret=1".to_owned()),
            ]),
            body: format!("{{\"path\":\"{}\"}}", request.path),
        })
    }
}

impl sunrise_abi::ActionKeybindRegistry for TestBridge {
    fn register_keybind(&self, keybind: KeybindDef) -> Result<(), BridgeError> {
        self.keybinds.lock().push(keybind);
        Ok(())
    }
    fn unregister_plugin_keybinds(&self, plugin_id: &str) -> Result<(), BridgeError> {
        self.keybinds.lock().retain(|k| k.plugin_id != plugin_id);
        Ok(())
    }
    fn register_command(&self, command: CommandDef) -> Result<(), BridgeError> {
        self.commands.lock().push(command);
        Ok(())
    }
    fn unregister_plugin_commands(&self, plugin_id: &str) -> Result<(), BridgeError> {
        self.commands.lock().retain(|c| c.plugin_id != plugin_id);
        Ok(())
    }
    fn list_commands(&self) -> Vec<CommandDef> {
        self.commands.lock().clone()
    }
}

impl sunrise_abi::MessageBox for TestBridge {
    fn move_reply(&self, reply: sunrise_abi::ReplyMove) -> Result<(), BridgeError> {
        self.reply_moves.lock().push(reply);
        Ok(())
    }

    fn can_delete_on_click(&self) -> bool {
        true
    }

    fn delete_on_click(
        &self,
        _plugin_id: &str,
        key: Option<sunrise_abi::DeleteKey>,
    ) -> Result<(), BridgeError> {
        *self.delete_key.lock() = key;
        Ok(())
    }
}

impl sunrise_abi::Expressions for TestBridge {
    fn show_expression_menu_item(
        &self,
        item: sunrise_abi::ExpressionMenuItem,
    ) -> Result<(), BridgeError> {
        *self.expression_menu.lock() = Some(item);
        Ok(())
    }

    fn hide_expression_menu_item(&self, plugin_id: &str) {
        self.expression_menu.lock().take_if(|item| item.plugin_id == plugin_id);
    }

    fn expression_servers(&self) -> Vec<sunrise_abi::ExpressionServer> {
        vec![sunrise_abi::ExpressionServer {
            id: 1_300_000_000_000_000_001,
            name: "Cats".to_owned(),
            icon: None,
        }]
    }

    fn add_expression(&self, request: sunrise_abi::AddExpression) -> Result<(), BridgeError> {
        self.added_expressions.lock().push(request);
        Ok(())
    }
}

impl sunrise_abi::AccountActions for TestBridge {
    fn run_account_action(&self, action: sunrise_abi::AccountAction) -> Result<(), BridgeError> {
        self.account_actions.lock().push(action);
        Ok(())
    }

    fn shows_activity(&self) -> Option<bool> {
        *self.shows_activity.lock()
    }

    fn mark_all_read(&self, request: sunrise_abi::MarkAllRead) -> Result<(), BridgeError> {
        self.read_requests.lock().push(request);
        Ok(())
    }
}

impl sunrise_abi::RowDecorator for TestBridge {
    fn can_show_menu_translate(&self) -> bool {
        true
    }
    fn show_menu_translate(&self, plugin_id: &str, handler_id: u32) -> Result<(), BridgeError> {
        self.decorator_calls.lock().push(format!("menu:{plugin_id}:{handler_id}"));
        Ok(())
    }
    fn hide_menu_translate(&self, plugin_id: &str, handler_id: u32) -> Result<(), BridgeError> {
        self.decorator_calls.lock().push(format!("no-menu:{plugin_id}:{handler_id}"));
        Ok(())
    }
    fn add_decorator(&self, spec: sunrise_abi::DecoratorSpec) -> Result<(), BridgeError> {
        self.decorator_places.lock().push(spec.place.clone());
        self.decorator_calls
            .lock()
            .push(format!("add:{}:{}", spec.plugin_id, spec.handler_id));
        Ok(())
    }
    fn set_decorations(
        &self,
        plugin_id: &str,
        handler_id: u32,
        drawn: Vec<sunrise_abi::Decoration>,
    ) -> Result<(), BridgeError> {
        let clickable = drawn.iter().map(|row| (row.id, row.nodes.iter().find_map(|node| node.on_click)));
        self.drawn_rows.lock().extend(clickable);
        self.decorator_calls
            .lock()
            .push(format!("set:{plugin_id}:{handler_id}"));
        Ok(())
    }
    fn refresh_decorations(
        &self,
        plugin_id: &str,
        handler_id: u32,
        _ids: Option<Vec<Snowflake>>,
    ) -> Result<(), BridgeError> {
        self.decorator_calls
            .lock()
            .push(format!("refresh:{plugin_id}:{handler_id}"));
        Ok(())
    }
    fn remove_decorator(&self, plugin_id: &str, handler_id: u32) -> Result<(), BridgeError> {
        self.decorator_calls
            .lock()
            .push(format!("remove:{plugin_id}:{handler_id}"));
        Ok(())
    }
}

impl sunrise_abi::PresenceFeed for TestBridge {
    fn watch_presences(&self, plugin_id: &str, handler_id: u32) -> Result<(), BridgeError> {
        self.presence_watch_calls
            .lock()
            .push((plugin_id.to_owned(), handler_id));
        Ok(())
    }

    fn unwatch_presences(&self, plugin_id: &str, handler_id: u32) {
        self.presence_unwatch_calls
            .lock()
            .push((plugin_id.to_owned(), handler_id));
    }
}

impl sunrise_abi::LoadedMessages for TestBridge {
    fn loaded_messages(&self, channel_id: Option<Snowflake>) -> Result<Vec<Arc<str>>, BridgeError> {
        let messages = [(400, r#"{"id":"1","channel_id":"400"}"#), (401, r#"{"id":"2","channel_id":"401"}"#)];
        Ok(messages
            .into_iter()
            .filter(|(channel, _)| channel_id.is_none_or(|id| id == *channel))
            .map(|(_, json)| json.into())
            .collect())
    }
    fn loaded_message(&self, id: Snowflake) -> Option<Arc<str>> {
        (id == 1).then(|| r#"{"id":"1"}"#.into())
    }
    fn keep_message(&self, plugin_id: &str, id: Snowflake) -> bool {
        self.logs.lock().push((plugin_id.to_owned(), "keep".to_owned(), id.to_string()));
        id == 1
    }
    fn forget_messages(&self, plugin_id: &str, id: Option<Snowflake>) {
        self.logs.lock().push((plugin_id.to_owned(), "forget".to_owned(), format!("{id:?}")));
    }
}

impl sunrise_abi::MediaControl for TestBridge {
    fn watch_media(&self, _app: MediaApp, _plugin_id: &str, watch: u32) -> Result<(), BridgeError> {
        if self
            .fail_media_watch
            .load(std::sync::atomic::Ordering::Acquire)
        {
            return Err(BridgeError::QuotaExceeded("injected media watch failure".to_owned()));
        }
        self.media_watches.lock().push(watch);
        Ok(())
    }

    fn unwatch_media(&self, watch: u32) {
        self.media_watches.lock().retain(|known| *known != watch);
    }

    fn media_heard(&self, _plugin_id: &str, watch: u32) {
        self.media_heard.lock().push(watch);
    }

    fn media_state(&self, _app: MediaApp) -> Option<MediaState> {
        Some(MediaState {
            title: "Test Song".to_owned(),
            artist: "Test Artist".to_owned(),
            album: String::new(),
            cover: None,
            playing: true,
            position_ms: 1000.0,
            at_ms: 0.0,
            duration_ms: 60_000.0,
            rate: 1.0,
            can: MediaAbilities::default(),
            shuffle: None,
            repeat: Some(RepeatMode::One),
            volume: Some(0.5),
        })
    }

    fn control_media(&self, _app: MediaApp, command: MediaCommand) -> Result<(), BridgeError> {
        self.media_commands.lock().push(command);
        Ok(())
    }
}

impl sunrise_abi::VoiceVolume for TestBridge {
    fn voice_volume(&self, source: sunrise_abi::VoiceSource) -> Result<Option<f32>, BridgeError> {
        Ok(match source {
            sunrise_abi::VoiceSource::Person(_) => Some(150.0),
            sunrise_abi::VoiceSource::Stream(_) => None,
        })
    }
    fn set_voice_volume(&self, source: sunrise_abi::VoiceSource, percent: f32) -> Result<(), BridgeError> {
        self.volume_calls.lock().push(format!("{source:?} {percent}"));
        Ok(())
    }
    fn raise_volume_limit(
        &self,
        plugin_id: &str,
        handler_id: u32,
        limit: sunrise_abi::VolumeLimit,
    ) -> Result<u32, BridgeError> {
        let sunrise_abi::VolumeLimit { max, saved } = limit;
        let mut calls = self.volume_calls.lock();
        calls.push(format!("raise {plugin_id} {handler_id} {max} {:?} {:?}", saved.people, saved.streams));
        Ok(calls.len() as u32)
    }
    fn volume_boosts(&self) -> sunrise_abi::VoiceBoosts {
        sunrise_abi::VoiceBoosts {
            people: [(42, 250.0)].into(),
            streams: BTreeMap::new(),
        }
    }
    fn restore_volume_limit(&self, raised: u32) {
        self.volume_calls.lock().push(format!("restore {raised}"));
    }
}

impl sunrise_abi::SyntheticGatewayInjector for TestBridge {
    fn enqueue_synthetic_dispatch(&self, request: sunrise_abi::SyntheticReplayRequest) -> Result<(), BridgeError> {
        self.replays.lock().push(request);
        Ok(())
    }
}

impl sunrise_abi::PluginNotifier for TestBridge {
    fn log_plugin(&self, plugin_id: &str, level: &str, message: &str) {
        self.logs
            .lock()
            .push((plugin_id.to_owned(), level.to_owned(), message.to_owned()));
    }
    fn show_notice(&self, notice: NoticeRequest) {
        self.notices.lock().push(notice);
    }
}

struct StubFetcher;

static HELD: Mutex<Vec<FetchDone>> = Mutex::new(Vec::new());

impl ExternalFetchHandler for StubFetcher {
    fn fetch(
        &self,
        _plugin_id: &str,
        url: &str,
        _options_json: Option<&str>,
        _allow_private_ips: bool,
        done: FetchDone,
    ) {
        if url.contains("/held/") {
            HELD.lock().push(done);
            return;
        }
        let answer = match url.contains("broken") {
            true => Err("the server is broken".to_owned()),
            false => Ok(format!("{{\"ok\":true,\"url\":\"{url}\"}}")),
        };
        std::thread::spawn(move || done(answer));
    }
}

fn manifest(id: &str, builtin: bool, permissions: PluginPermission) -> PluginManifest {
    PluginManifest {
        id: id.to_owned(),
        name: id.to_owned(),
        version: "1.0.0".to_owned(),
        description: "test plugin".to_owned(),
        authors: vec!["dev".to_owned()],
        entry: "index.js".to_owned(),
        builtin,
        is_wasm: false,
        permissions,
        subscribed_events: vec!["*".to_owned()],
    }
}

fn make_runtime() -> (SunriseRuntime, Arc<TestBridge>, Arc<Mutex<Vec<sunrise_runtime::IpcFrame>>>) {
    let mut config = RuntimeConfig::default();
    config.js.watchdog_timeout_ms = 1_000;
    make_runtime_with(config)
}

fn make_runtime_with(
    config: RuntimeConfig,
) -> (SunriseRuntime, Arc<TestBridge>, Arc<Mutex<Vec<sunrise_runtime::IpcFrame>>>) {
    let bridge = Arc::new(TestBridge::default());
    bridge.users.lock().insert(
        42,
        UserRecord {
            id: 42,
            username: "tensor".to_owned(),
            discriminator: "0001".to_owned(),
            global_name: Some("Tensor".to_owned()),
            avatar: None,
            bot: false,
            public_flags: 0,
        },
    );
    let (rpc, frames) = IpcRpcClient::mock();
    let rpc = Arc::new(rpc);
    rpc.connect("1234567890").expect("mock rpc connect");
    let runtime = SunriseRuntime::new(
        config,
        bridge.clone(),
        rpc,
        Some(Arc::new(StubFetcher)),
    )
    .expect("runtime init");
    (runtime, bridge, frames)
}

const ACCOUNT_PLUGIN: &str = r#"
export default {
    id: "account-js",
    name: "AccountJS",
    start(ctx) {
        const change = (where, on) => {
            try {
                ctx.host.account.setShowActivity(on);
                ctx.storage.set(where, "done");
            } catch (error) {
                ctx.storage.set(where, String(error));
            }
        };
        change("start", true);
        ctx.slots.onEvent(1, () => {
            change("first", false);
            change("second", true);
        });
        ctx.slots.onEvent(2, () => {
            for (const where of ["read", "read again"]) {
                try {
                    ctx.host.account.markAllRead(true, false, 9);
                    ctx.storage.set(where, "done");
                } catch (error) {
                    ctx.storage.set(where, String(error));
                }
            }
        });
        ctx.gateway.on("MESSAGE_CREATE", () => change("message", true));
    }
};
"#;

const LISTENING_PLUGIN: &str = r#"
export default {
    start(ctx) {
        const account = ctx.host.account;
        const save = (state) => ctx.storage.set("state", `${account.getShowActivity()} ${state}`);
        const listener = account.onShowActivityChange(save);
        ctx.slots.onEvent(1, () => account.offShowActivityChange(listener));
    }
};
"#;

fn load_account_plugin(scopes: &[&str]) -> (SunriseRuntime, Arc<TestBridge>) {
    load_account_source(scopes, ACCOUNT_PLUGIN)
}

fn load_account_source(scopes: &[&str], source: &str) -> (SunriseRuntime, Arc<TestBridge>) {
    let (runtime, bridge, _) = make_runtime();
    let broker = PermissionBroker::from_scopes("account-js", scopes).expect("broker");
    let manifest = manifest("account-js", true, broker.permissions());
    runtime
        .load_js_plugin_with_broker(manifest, broker, source, "account.js")
        .expect("load account plugin");
    (runtime, bridge)
}

const EXPRESSIONS_PLUGIN: &str = r#"
export default {
    start(ctx) {
        const { expressions } = ctx.host;
        expressions.showMenuItem("Clone Emoji", "Clone Sticker", 3);
        const [server] = JSON.parse(expressions.servers());
        const emoji = JSON.stringify({ kind: "emoji", id: "1300000000000000300", animated: true });
        const add = (key) => {
            try {
                expressions.add(server.id, emoji, "wave", 9);
                ctx.storage.set(key, "done");
            } catch (error) {
                ctx.storage.set(key, String(error));
            }
        };
        add("start");
        ctx.slots.onEvent(1, () => { add("first"); add("second"); });
        ctx.slots.onEvent(2, () => expressions.hideMenuItem());
    }
};
"#;

#[test]
fn an_emoji_is_only_added_after_a_click() {
    let scopes = ["expressions:add", "storage:kv", "ui:slots"];
    let (runtime, bridge) = load_account_source(&scopes, EXPRESSIONS_PLUGIN);
    let result = |key: &str| {
        let saved = bridge.kv.lock().get(&("account-js".to_owned(), key.to_owned())).cloned();
        saved.unwrap_or_default()
    };
    let item = bridge.expression_menu.lock().clone().expect("the item is in the menu");
    assert_eq!((item.emoji_label.as_str(), item.handler_id), ("Clone Emoji", 3));
    assert!(result("start").contains("once for each click"), "{}", result("start"));

    let host = runtime.js_host();
    host.dispatch_ui_event("account-js", 1, &UiEvent::Click).expect("click");
    assert!(result("first").contains("done"));
    assert!(result("second").contains("once for each click"));
    let expression = sunrise_abi::Expression {
        kind: sunrise_abi::ExpressionKind::Emoji,
        id: 1_300_000_000_000_000_300,
        is_animated: true,
    };
    let added = sunrise_abi::AddExpression {
        plugin_id: "account-js".to_owned(),
        handler_id: 9,
        server: 1_300_000_000_000_000_001,
        expression,
        name: "wave".to_owned(),
    };
    assert_eq!(std::mem::take(&mut *bridge.added_expressions.lock()), [added]);

    host.dispatch_ui_event("account-js", 2, &UiEvent::Click).expect("click");
    assert!(bridge.expression_menu.lock().is_none());

    let (_, bridge) = load_account_source(
        &["account:actions", "storage:kv", "ui:slots"],
        r#"export default { start(ctx) {
            try { ctx.host.expressions.servers(); }
            catch (error) { ctx.storage.set("start", String(error)); }
        } };"#,
    );
    let refused = bridge.kv.lock().values().next().cloned().unwrap_or_default();
    assert!(refused.contains("ADD_EXPRESSIONS"), "{refused}");
}

#[test]
fn an_account_action_needs_a_click_of_its_own() {
    let (runtime, bridge) =
        load_account_plugin(&["account:actions", "storage:kv", "ui:slots", "gateway:listen"]);
    let result = |key: &str| {
        let saved = bridge.kv.lock().get(&("account-js".to_owned(), key.to_owned())).cloned();
        saved.unwrap_or_default()
    };
    let is_refused = |key: &str| result(key).contains("once for each click");
    assert!(is_refused("start"), "{}", result("start"));

    for event in [UiEvent::Dismiss, UiEvent::Input("on".to_owned())] {
        runtime.dispatch_ui_event("account-js", 1, event).expect("event");
        assert!(is_refused("first"), "{}", result("first"));
    }
    assert!(bridge.account_actions.lock().is_empty());

    for clicks in 1..=2 {
        runtime.dispatch_ui_event("account-js", 1, UiEvent::Click).expect("click");
        assert_eq!(result("first"), "done");
        assert!(is_refused("second"), "{}", result("second"));
        assert_eq!(
            *bridge.account_actions.lock(),
            vec![sunrise_abi::AccountAction::ShowActivity(false); clicks]
        );
    }

    runtime
        .dispatch_gateway_event(&GatewayEvent {
            name: "MESSAGE_CREATE".to_owned(),
            domain_id: 0,
            payload_json: "{}".to_owned(),
            seq: Some(1),
            synthetic: false,
        })
        .expect("message");
    assert!(is_refused("message"), "{}", result("message"));
    assert_eq!(bridge.account_actions.lock().len(), 2);
}

#[test]
fn plugins_hear_whether_the_activity_is_shown() {
    let scopes = ["account:actions", "storage:kv", "ui:slots"];
    let (runtime, bridge) = load_account_source(&scopes, LISTENING_PLUGIN);
    let tell = |state: Option<bool>| {
        *bridge.shows_activity.lock() = state;
        runtime.js_host().notify_shows_activity(state);
        let kv = bridge.kv.lock();
        kv.get(&("account-js".to_owned(), "state".to_owned())).cloned().unwrap_or_default()
    };
    assert_eq!(tell(Some(true)), "true true");
    assert_eq!(tell(Some(false)), "false false");
    assert_eq!(tell(None).split(' ').next_back(), Some("null"));
    runtime.dispatch_ui_event("account-js", 1, UiEvent::Click).expect("click");
    assert_eq!(tell(Some(true)).split(' ').next_back(), Some("null"));
}

#[test]
fn an_account_action_needs_the_permission() {
    let calls = ["setShowActivity(true)", "getShowActivity()", "onShowActivityChange(() => {})"];
    let tries = calls.map(|call| {
        format!("try {{ ctx.host.account.{call}; }} catch (error) {{ errors.push(String(error)); }}")
    });
    let source = format!(
        "export default {{ start(ctx) {{ const errors = []; {} ctx.storage.set('errors', errors.join('|')); }} }};",
        tries.join(" ")
    );
    let (_runtime, bridge) = load_account_source(&["storage:kv"], &source);
    let kv = bridge.kv.lock();
    let errors = &kv[&("account-js".to_owned(), "errors".to_owned())];
    for name in ["setShowActivity", "getShowActivity", "onShowActivityChange"] {
        assert!(errors.contains(&format!("account.{name}")), "{errors}");
    }
    assert!(!errors.contains("once for each click"), "{errors}");
    assert!(bridge.account_actions.lock().is_empty());
}

#[test]
fn deleting_on_click_needs_the_permission_and_ends_with_the_plugin() {
    let source = "export default { start(ctx) {
        ctx.slots.onEvent(1, () => ctx.chat.deleteOnClick('delete'));
        try { ctx.chat.deleteOnClick('space'); } catch (error) { ctx.storage.set('space', String(error)); }
        try { ctx.chat.deleteOnClick('backspace'); } catch (error) { ctx.storage.set('error', String(error)); }
    } };";
    let saved = |bridge: &TestBridge, key: &str| {
        bridge.kv.lock().get(&("account-js".to_owned(), key.to_owned())).cloned()
    };
    let (_runtime, bridge) = load_account_source(&["storage:kv", "ui:slots"], source);
    assert!(saved(&bridge, "error").is_some_and(|error| error.contains("chat.deleteOnClick")));
    assert_eq!(*bridge.delete_key.lock(), None);

    let (runtime, bridge) =
        load_account_source(&["storage:kv", "ui:slots", "message:delete"], source);
    assert_eq!(saved(&bridge, "error"), None);
    assert!(saved(&bridge, "space").is_some());
    assert_eq!(*bridge.delete_key.lock(), Some(sunrise_abi::DeleteKey::Backspace));
    runtime.dispatch_ui_event("account-js", 1, UiEvent::Click).expect("click");
    assert_eq!(*bridge.delete_key.lock(), Some(sunrise_abi::DeleteKey::Delete));
    runtime.unload_plugin("account-js").expect("unload");
    assert_eq!(*bridge.delete_key.lock(), None);
}

const MEDIA_PLUGIN: &str = r#"
export default {
    id: "media-js",
    name: "MediaJS",
    start(ctx) {
        const save = (key, value) => ctx.storage.set(key, JSON.stringify(value));
        const attempt = (key, run) => {
            try { save(key, run() ?? "done"); } catch (error) { save(key, String(error)); }
        };
        attempt("other", () => ctx.media.current("chrome"));
        attempt("seekWithoutTime", () => ctx.media.control("spotify", "seek"));
        attempt("first", () => {
            const id = ctx.media.watch("spotify", () => {
                save("news", JSON.parse(ctx.media.current("spotify")));
                ctx.media.heard(id);
            });
            return id;
        });
        attempt("second", () => ctx.media.watch("spotify", () => save("wrong", true)));
        ctx.slots.onEvent(1, () => ctx.media.unwatch(JSON.parse(ctx.storage.get("second"))));
        attempt("seek", () => ctx.media.control("spotify", "seek", 1500));
        attempt("repeat", () => ctx.media.control("spotify", "repeat", 2));
        attempt("volume", () => ctx.media.control("spotify", "volume", 7));
    }
};
"#;

#[test]
fn plugins_follow_and_control_a_known_player() {
    let (runtime, bridge, _) = make_runtime();
    let load = |scopes: &[&str]| {
        let broker = PermissionBroker::from_scopes("media-js", scopes).expect("broker");
        let manifest = manifest("media-js", true, broker.permissions());
        runtime
            .load_js_plugin_with_broker(manifest, broker, MEDIA_PLUGIN, "media.js")
            .expect("load media plugin");
    };
    let saved = |key: &str| -> serde_json::Value {
        let saved = bridge.kv.lock().get(&("media-js".to_owned(), key.to_owned())).cloned();
        saved.map_or(serde_json::Value::Null, |json| serde_json::from_str(&json).unwrap())
    };

    load(&["storage:kv", "ui:slots"]);
    assert!(saved("first").to_string().contains("permission denied"), "{}", saved("first"));
    assert!(bridge.media_watches.lock().is_empty());
    assert!(bridge.media_commands.lock().is_empty());

    load(&["storage:kv", "ui:slots", "media:control"]);
    assert!(saved("other").to_string().contains("does not know a player"));
    assert!(saved("seekWithoutTime").to_string().contains("needs a number"));
    assert_eq!(
        *bridge.media_commands.lock(),
        [
            MediaCommand::Seek(1500.0),
            MediaCommand::Repeat(RepeatMode::All),
            MediaCommand::Volume(1.0),
        ]
    );
    let watches = bridge.media_watches.lock().clone();
    assert_eq!(watches.len(), 2, "controlling a player it follows starts nothing new");

    let news = || UiEvent::Input(String::new());
    runtime.dispatch_ui_event("media-js", watches[0], news()).expect("news");
    assert_eq!(saved("news")["title"], "Test Song");
    assert_eq!(saved("news")["repeat"], "one");
    assert!(saved("wrong").is_null());
    assert_eq!(*bridge.media_heard.lock(), watches[..1]);

    runtime.dispatch_ui_event("media-js", 1, UiEvent::Click).expect("click");
    assert_eq!(*bridge.media_watches.lock(), watches[..1]);
    runtime.reload_js_plugin("media-js", MEDIA_PLUGIN, "media.js").expect("reload");
    let after_reload = bridge.media_watches.lock().clone();
    assert_eq!(after_reload.len(), 2, "the ones of the old version are gone");
    assert!(!after_reload.contains(&watches[0]));
    runtime.unload_plugin("media-js").expect("unload");
    assert!(bridge.media_watches.lock().is_empty());
}

#[test]
fn media_heard_requires_permission_and_watch_ownership() {
    let (runtime, bridge, _) = make_runtime();

    let owner_src = r#"
export default {
    id: "owner-plugin",
    name: "OwnerPlugin",
    start(ctx) {
        const id = ctx.media.watch("spotify", () => {});
        ctx.storage.set("watch_id", String(id));
        ctx.slots.onEvent(1, () => ctx.media.heard(id));
        ctx.slots.onEvent(2, () => {
            ctx.media.unwatch(id);
            ctx.media.heard(id);
        });
    }
};
"#;
    let owner_broker =
        PermissionBroker::from_scopes("owner-plugin", &["storage:kv", "ui:slots", "media:control"])
            .expect("owner broker");
    let owner_manifest = manifest("owner-plugin", true, owner_broker.permissions());
    runtime
        .load_js_plugin_with_broker(owner_manifest, owner_broker, owner_src, "owner.js")
        .expect("load owner plugin");

    let watch_id: u32 = bridge
        .kv
        .lock()
        .get(&("owner-plugin".to_owned(), "watch_id".to_owned()))
        .expect("owner saved watch_id")
        .parse()
        .expect("numeric watch_id");

    // 1. An unprivileged plugin without media:control is rejected and cannot trigger bridge.media_heard.
    let unpriv_src = format!(
        r#"
export default {{
    id: "unprivileged-plugin",
    name: "UnprivilegedPlugin",
    start(ctx) {{
        try {{
            ctx.media.heard({watch_id});
            ctx.storage.set("result", "ok");
        }} catch (err) {{
            ctx.storage.set("result", String(err));
        }}
    }}
}};
"#
    );
    let unpriv_broker =
        PermissionBroker::from_scopes("unprivileged-plugin", &["storage:kv"]).expect("unpriv broker");
    let unpriv_manifest = manifest("unprivileged-plugin", true, unpriv_broker.permissions());
    runtime
        .load_js_plugin_with_broker(unpriv_manifest, unpriv_broker, &unpriv_src, "unpriv.js")
        .expect("load unprivileged plugin");

    let unpriv_result = bridge
        .kv
        .lock()
        .get(&("unprivileged-plugin".to_owned(), "result".to_owned()))
        .cloned()
        .unwrap_or_default();
    assert!(
        unpriv_result.contains("permission denied"),
        "expected permission denied, got: {unpriv_result}"
    );
    assert!(
        !bridge.media_heard.lock().contains(&watch_id),
        "unprivileged plugin must not trigger bridge.media_heard"
    );

    // 2. A second plugin with media:control cannot acknowledge owner-plugin's watch.
    let other_src = format!(
        r#"
export default {{
    id: "other-media-plugin",
    name: "OtherMediaPlugin",
    start(ctx) {{
        try {{
            ctx.media.heard({watch_id});
            ctx.storage.set("result", "ok");
        }} catch (err) {{
            ctx.storage.set("result", String(err));
        }}
    }}
}};
"#
    );
    let other_broker =
        PermissionBroker::from_scopes("other-media-plugin", &["storage:kv", "media:control"])
            .expect("other broker");
    let other_manifest = manifest("other-media-plugin", true, other_broker.permissions());
    runtime
        .load_js_plugin_with_broker(other_manifest, other_broker, &other_src, "other.js")
        .expect("load other media plugin");

    let other_result = bridge
        .kv
        .lock()
        .get(&("other-media-plugin".to_owned(), "result".to_owned()))
        .cloned()
        .unwrap_or_default();
    assert_eq!(other_result, "ok", "non-owned watch should be a silent no-op");
    assert!(
        !bridge.media_heard.lock().contains(&watch_id),
        "other plugin with media:control must not trigger bridge.media_heard for another plugin's watch"
    );

    // 3. The owning plugin can still acknowledge its own watch.
    runtime
        .dispatch_ui_event("owner-plugin", 1, UiEvent::Click)
        .expect("owner heard");
    assert_eq!(*bridge.media_heard.lock(), [watch_id]);

    // 4. Calling media.heard after media.unwatch is a silent no-op (in-flight teardown edge case).
    runtime
        .dispatch_ui_event("owner-plugin", 2, UiEvent::Click)
        .expect("owner unwatch then heard");
    assert_eq!(*bridge.media_heard.lock(), [watch_id]);
}

const VOLUME_PLUGIN: &str = r#"
export default {
    id: "volume-js",
    name: "VolumeJS",
    start(ctx) {
        const voice = ctx.host.voice;
        voice.raiseLimit(JSON.stringify({ max: 300, saved: { people: { "42": 250 } } }), 7, () => {
            ctx.storage.set("boosts", voice.boosts());
        });
        voice.setVolume("42", true, 80);
        ctx.storage.set("volumes", JSON.stringify([
            voice.getVolume("42", false),
            voice.getVolume("42", true) ?? null,
        ]));
    }
};
"#;

fn load_volume_plugin(scopes: &[&str]) -> (SunriseRuntime, Arc<TestBridge>, Result<(), RuntimeError>) {
    let (runtime, bridge, _) = make_runtime();
    let broker = PermissionBroker::from_scopes("volume-js", scopes).expect("broker");
    let manifest = manifest("volume-js", true, broker.permissions());
    let loaded = runtime.load_js_plugin_with_broker(manifest, broker, VOLUME_PLUGIN, "volume.js");
    (runtime, bridge, loaded)
}

#[test]
fn a_raised_volume_limit_goes_back_with_its_plugin() {
    let (runtime, bridge, loaded) = load_volume_plugin(&["voice:volume", "storage:kv"]);
    loaded.expect("load volume plugin");
    let saved = |key: &str| bridge.kv.lock().get(&("volume-js".to_owned(), key.to_owned())).cloned();
    let raise = "raise volume-js 7 300 {42: 250.0} {}";
    assert_eq!(*bridge.volume_calls.lock(), [raise, "Stream(42) 80"]);
    assert_eq!(saved("volumes").as_deref(), Some("[150,null]"));

    let changed = UiEvent::Input(String::new());
    runtime.dispatch_ui_event("volume-js", 7, changed).expect("changed boosts");
    assert_eq!(saved("boosts").as_deref(), Some(r#"{"people":{"42":250.0},"streams":{}}"#));

    bridge.volume_calls.lock().clear();
    runtime
        .js_host()
        .reload_plugin("volume-js", VOLUME_PLUGIN, "volume.js")
        .expect("reload");
    assert_eq!(*bridge.volume_calls.lock(), [raise, "Stream(42) 80", "restore 1"]);
    bridge.volume_calls.lock().clear();
    runtime.js_host().unload_plugin("volume-js").expect("unload");
    assert_eq!(*bridge.volume_calls.lock(), ["restore 1"]);
}

#[test]
fn volumes_need_the_permission() {
    let (_runtime, bridge, loaded) = load_volume_plugin(&["storage:kv"]);
    assert!(loaded.is_err());
    assert!(bridge.volume_calls.lock().is_empty());
}

#[test]
fn voice_boosts_needs_the_permission() {
    let (runtime, bridge, _) = make_runtime();
    let broker = PermissionBroker::from_scopes("zero-perm-plugin", &[]).expect("broker");
    assert!(broker.permissions().is_empty());
    let manifest = manifest("zero-perm-plugin", true, broker.permissions());
    let src = r#"
export default {
    id: "zero-perm-plugin",
    name: "ZeroPerm",
    start(ctx) {
        const raw = ctx.host.voice.boosts();
        ctx.log("info", "BOOSTS_OK=" + raw);
    }
};
"#;
    let err = runtime
        .load_js_plugin_with_broker(manifest, broker, src, "zero-perm.js")
        .expect_err("voice.boosts must require VOICE_VOLUME");
    let msg = err.to_string();
    assert!(msg.contains("permission denied"), "unexpected error: {msg}");
    assert!(msg.contains("VOICE_VOLUME"), "unexpected error: {msg}");
    assert!(msg.contains("voice.boosts"), "unexpected error: {msg}");
    assert!(bridge.logs.lock().is_empty());
}

#[test]
fn voice_boosts_succeeds_with_permission() {
    let (runtime, bridge, _) = make_runtime();
    let broker = PermissionBroker::from_scopes("boosts-reader", &["voice:volume"]).expect("broker");
    let manifest = manifest("boosts-reader", true, broker.permissions());
    let src = r#"
export default {
    id: "boosts-reader",
    name: "BoostsReader",
    start(ctx) {
        ctx.log("info", ctx.host.voice.boosts());
    }
};
"#;
    runtime
        .load_js_plugin_with_broker(manifest, broker, src, "boosts-reader.js")
        .expect("voice.boosts should succeed with VOICE_VOLUME");
    assert_eq!(
        *bridge.logs.lock(),
        [(
            "boosts-reader".to_owned(),
            "info".to_owned(),
            r#"{"people":{"42":250.0},"streams":{}}"#.to_owned(),
        )]
    );
}

#[test]
fn quickjs_full_host_surface_and_esm_virtual_module() {
    let (runtime, bridge, frames) = make_runtime();
    assert!(!runtime.wasm_host().is_initialized());

    runtime.js_host().register_virtual_module(
        "@sunrise/sdk",
        "export function definePlugin(def) { return def; }",
    );

    let src = r#"
import { definePlugin } from "@sunrise/sdk";
export default definePlugin({
    id: "latency-js",
    name: "LatencyJS",
    start(ctx) {
        const caps = ctx.host.capabilities();
        ctx.log("info", "caps:" + caps.length);
        const u = JSON.parse(ctx.store.getUser("42"));
        ctx.meta.set("", "9001", "latencyMs", "2450");
        ctx.meta.set("", "9001", "user", JSON.stringify(u.username));
        ctx.storage.set("seen", "true");
        ctx.secrets.set("apiKey", "tok-123");
        ctx.styles.add("lat-css", "--text-normal: #ffffff;", 1);
        ctx.keybinds.register(JSON.stringify({
            action_id: "lat.toggle",
            plugin_id: "",
            label: "Toggle Latency",
            shortcut: "Ctrl+Shift+L"
        }));
        ctx.chat.moveReply(JSON.stringify({ to: "older", ping: false }));
        ctx.rpc.setActivity(JSON.stringify({
            details: "Testing",
            state: "Sunrise"
        }));
        ctx.notices.show("success", "loaded", 2000);
        ctx.slots.mountTemplate(JSON.stringify({
            plugin_id: "",
            slot_id: "message.time",
            when_expr: { Gte: [{ Meta: "latencyMs" }, { Const: { Int: 1000 } }] },
            badge_text: { FormatDecimal: { value: { Div: [{ Meta: "latencyMs" }, { Const: { Float: 1000.0 } }] }, precision: 1, suffix: "s" } },
            fg_expr: null,
            bg_expr: null,
            classes: ["latency"],
            style: {},
            on_click: null
        }));
        ctx.commands.register(JSON.stringify({
            plugin_id: "",
            name: "ping",
            description: "check latency",
            options: [{ name: "label", description: "tag", option_type: "String", required: false }]
        }), function(invJson) {
            const inv = JSON.parse(invJson);
            const args = JSON.parse(inv.args_json);
            return JSON.stringify({ ok: true, reply_text: "pong:" + (args.label || "default"), send_content: null });
        });
        ctx.gateway.on("MESSAGE_CREATE", function(evtJson) {
            const evt = JSON.parse(evtJson);
            if (evt.payload_json.indexOf("DROPME") !== -1) {
                return JSON.stringify("Drop");
            }
            if (evt.payload_json.indexOf("OLD") !== -1) {
                return JSON.stringify({ MutateJson: evt.payload_json.replace("OLD", "NEW") });
            }
            return JSON.stringify("Pass");
        });
        ctx.rest.onRequest(function(reqJson) {
            const req = JSON.parse(reqJson);
            if (req.path.indexOf("/typing") !== -1) return false;
            return null;
        });
        ctx.rest.send("GET", "/users/@me", "{}", null).then(function(raw) {
            const restResp = JSON.parse(raw);
            ctx.storage.set("lastRest", JSON.stringify(restResp));
        });
        ctx.gateway.replay("MESSAGE_UPDATE", "{\"id\":\"9001\"}");
    }
});
"#;

    let broker = PermissionBroker::from_scopes(
        "latency-js",
        &[
            "store:read",
            "gateway:mutate",
            "gateway:replay",
            "rest:send",
            "rest:intercept",
            "ui:slots",
            "styles:write",
            "storage:kv",
            "storage:secrets",
            "commands",
            "keybinds",
            "local:ipc",
            "message:box",
        ],
    )
    .expect("broker");

    runtime
        .load_js_plugin_with_broker(
            manifest("latency-js", true, broker.permissions()),
            broker,
            src,
            "latency.js",
        )
        .expect("load esm plugin");
    runtime.js_host().answer_promises("latency-js");

    assert!(!runtime.wasm_host().is_initialized());
    assert_eq!(bridge.kv.lock().get(&("latency-js".to_owned(), "seen".to_owned())).map(String::as_str), Some("true"));
    assert_eq!(bridge.secrets.lock().get(&("latency-js".to_owned(), "apiKey".to_owned())).map(String::as_str), Some("tok-123"));
    assert!(bridge.styles.lock().contains_key("plugin:latency-js:lat-css"));
    assert_eq!(bridge.keybinds.lock().len(), 1);
    assert_eq!(
        *bridge.reply_moves.lock(),
        [sunrise_abi::ReplyMove {
            to: sunrise_abi::ReplyTo::Older,
            ping: false,
        }]
    );
    assert_eq!(bridge.notices.lock().len(), 1);
    assert_eq!(bridge.replays.lock().len(), 1);
    assert!(frames.lock().len() >= 2);
    assert_eq!(frames.lock()[0].opcode, IPC_OP_HANDSHAKE);
    assert_eq!(frames.lock()[1].opcode, IPC_OP_FRAME);

    let last_rest_json = bridge.kv.lock().get(&("latency-js".to_owned(), "lastRest".to_owned())).cloned().expect("rest saved");
    assert!(!last_rest_json.contains("set-cookie"));

    let evaluated = runtime.slots().evaluate_slot("message.time", 9001, Some(bridge.as_ref()));
    assert_eq!(evaluated.len(), 1);
    match &evaluated[0] {
        SlotEvalResult::Template(t) => assert_eq!(t.text, "2.5s"),
        _ => panic!("expected template result"),
    }

    let drop_out = runtime
        .dispatch_gateway_event(&GatewayEvent {
            name: "MESSAGE_CREATE".to_owned(),
            domain_id: 0,
            payload_json: "{\"content\":\"DROPME\"}".to_owned(),
            seq: Some(1),
            synthetic: false,
        })
        .expect("gw drop");
    assert_eq!(drop_out, GatewayInterceptOutcome::Drop);

    let mut_out = runtime
        .dispatch_gateway_event(&GatewayEvent {
            name: "MESSAGE_CREATE".to_owned(),
            domain_id: 0,
            payload_json: "{\"content\":\"OLD\"}".to_owned(),
            seq: Some(2),
            synthetic: false,
        })
        .expect("gw mutate");
    assert_eq!(mut_out, GatewayInterceptOutcome::MutateJson("{\"content\":\"NEW\"}".to_owned()));

    let typing_req = RestRequest {
        method: HttpMethod::Post,
        path: "/channels/123/typing".to_owned(),
        headers: BTreeMap::new(),
        body: None,
    };
    assert!(runtime.dispatch_rest_request(&typing_req).expect("rest intercept").is_none());

    let cmd_out = runtime
        .execute_command("/ping fast", Some(10), Some(1))
        .expect("cmd exec")
        .expect("cmd matched");
    assert!(cmd_out.ok);
    assert_eq!(cmd_out.reply_text.as_deref(), Some("pong:fast"));
}

#[test]
fn slash_commands_get_ids_that_javascript_does_not_round() {
    let (runtime, _bridge, _frames) = make_runtime();
    let source = r#"
        globalThis.__sunrise_register({
            start(ctx) {
                ctx.commands.register(
                    JSON.stringify({
                        plugin_id: "where", name: "where", description: "Where", options: []
                    }),
                    (raw) => {
                        const inv = JSON.parse(raw);
                        const reply_text = `${inv.guild_id}/${inv.channel_id}`;
                        return JSON.stringify({ ok: true, reply_text, send_content: null });
                    }
                );
            }
        });
    "#;
    runtime
        .load_js_plugin(manifest("where", false, PluginPermission::COMMANDS), source, "where.js")
        .expect("load where");
    let run = |channel_id, guild_id| {
        let result = runtime.execute_command("/where", channel_id, guild_id);
        result.unwrap().unwrap().reply_text.unwrap()
    };
    assert_eq!(
        run(Some(1_300_000_000_000_000_001), Some(1_300_000_000_000_000_003)),
        "1300000000000000003/1300000000000000001"
    );
    assert_eq!(run(None, None), "null/null");
}

#[test]
fn wasm_plugins_can_declare_choices() {
    use sunrise_abi::CommandChoiceValue;
    use sunrise_runtime::wasm_host::sunrise::plugin::types;

    let values = [
        types::CommandChoiceValue::Text("add".to_owned()),
        types::CommandChoiceValue::Integer(-3),
        types::CommandChoiceValue::Number(0.5),
    ];
    let option = CommandOption::from(types::CommandOption {
        name: "what".to_owned(),
        description: "What to do".to_owned(),
        option_type: "Number".to_owned(),
        required: true,
        choices: values
            .map(|value| types::CommandChoice {
                name: "a".to_owned(),
                value,
            })
            .to_vec(),
    });
    assert_eq!((option.option_type, option.required), (CommandOptionType::Number, true));
    let values: Vec<_> = option.choices.into_iter().map(|choice| choice.value).collect();
    assert_eq!(
        values,
        [
            CommandChoiceValue::String("add".to_owned()),
            CommandChoiceValue::Integer(-3),
            CommandChoiceValue::Number(0.5),
        ]
    );
}

#[test]
fn commands_of_core_wasm_plugins_run() {
    let wasm_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../plugins/wasm-code-highlight/target/wasm32-unknown-unknown/release/sunrise_wasm_code_highlight.wasm");
    let bytes = std::fs::read(&wasm_path).expect("built wasm plugin");
    let (runtime, bridge, _frames) = make_runtime();
    let load = |scopes: &[&str]| {
        let broker = PermissionBroker::from_scopes("code-highlight", scopes).expect("broker");
        runtime.wasm_host().load_wasm_plugin_bytes(broker, &bytes).expect("load");
    };
    let info = WasmPluginInfo::read(&bytes).expect("info");
    assert_eq!((info.id.as_str(), info.permissions.len()), ("code-highlight", 0));
    load(&["ui:slots"]);
    assert!(runtime.find_command("/highlight").is_none(), "it has no permission");
    assert!(bridge.logs.lock().iter().any(|(_, level, text)| level == "warn" && text.contains("COMMANDS")));

    load(&["ui:slots", "commands"]);
    let def = runtime.find_command("/highlight").expect("highlight");
    assert_eq!(def.plugin_id, "code-highlight");
    assert_eq!(bridge.commands.lock().as_slice(), std::slice::from_ref(&def));
    let choices: Vec<_> = def.options[1].choices.iter().map(|choice| choice.name.as_str()).collect();
    assert_eq!(choices, ["Rust", "JavaScript", "TypeScript", "JSON", "Python", "CSS", "Bash"]);

    let run = |text: &str| runtime.execute_command(text, Some(10), None).map(|result| result.expect("a result"));
    for (text, ok, reply) in [
        ("/highlight code:let x = 1; language:Rust", true, "highlighted 1 block(s) (Rust: 10 chars)"),
        ("/highlight language:bash code:echo \"hé\"", true, "highlighted 1 block(s) (Bash: 10 chars)"),
        ("/highlight code:```py\nx = 1\n```", true, "highlighted 1 block(s) (Python: 5 chars)"),
        ("/highlight code:let x = 1;", false, "Choose a language or use a code block"),
    ] {
        let result = run(text).expect(text);
        assert_eq!((result.ok, result.reply_text.as_deref()), (ok, Some(reply)), "{text}");
    }
    assert!(matches!(run("/highlight code:x language:Cobol"), Err(RuntimeError::Command(_))));

    runtime.unload_plugin("code-highlight").expect("unload");
    assert!(runtime.find_command("/highlight").is_none());
    assert!(bridge.commands.lock().is_empty());
    assert!(runtime.execute_command("/highlight code:x", None, None).expect("no error").is_none());
}

fn build_command_component() -> Vec<u8> {
    compile_wat_component(include_str!("command_plugin.wat"))
}

#[test]
fn commands_of_component_plugins_run() {
    let bytes = build_command_component();
    let (runtime, bridge, _frames) = make_runtime();
    let load = |scopes: &[&str]| {
        let broker = PermissionBroker::from_scopes("echo", scopes).expect("broker");
        runtime.wasm_host().load_wasm_plugin_bytes(broker, &bytes)
    };
    let info = WasmPluginInfo::read(&bytes).expect("info");
    assert_eq!((info.id.as_str(), info.permissions), ("echo", vec!["rest:send".to_owned()]));
    let err = load(&["ui:slots"]).err().expect("it has no permission").to_string();
    assert!(err.contains("missing permission"), "{err}");
    assert!(runtime.list_commands().is_empty());

    load(&["commands"]).expect("load");
    let run = |channel_id, guild_id| runtime.execute_command("/echo times:Twice", channel_id, guild_id);
    let result = run(Some(10), Some(1)).expect("run").expect("a result");
    assert!(result.ok);
    assert_eq!(result.reply_text.as_deref(), Some("echo"));
    assert_eq!(result.send_content.as_deref(), Some(r#"{"times":2}"#));
    assert!(!run(None, None).expect("run").expect("a result").ok);
    assert!(matches!(runtime.execute_command("/echo", None, None), Err(RuntimeError::Command(_))));

    for (channel_id, cause) in [(13, "unreachable"), (14, "took too long")] {
        load(&["commands"]).expect("load again");
        assert_eq!(bridge.commands.lock().len(), 1);
        let err = run(Some(channel_id), None).expect_err("it stops");
        assert!(matches!(&err, RuntimeError::Wasm(text) if text.contains(cause)), "{err}");
        let err = run(Some(10), None).expect_err("it crashed").to_string();
        assert!(err.contains("off and on"), "{err}");
    }

    runtime.unload_plugin("echo").expect("unload");
    assert!(runtime.find_command("/echo").is_none());
    assert!(bridge.commands.lock().is_empty());
}

#[test]
fn waiting_for_a_request_does_not_stop_a_wasm_plugin() {
    let bridge = Arc::new(TestBridge::default());
    let (rpc, _frames) = IpcRpcClient::mock();
    let config = RuntimeConfig {
        wasm: WasmHostConfig {
            max_request_wait_ms: 1000,
            ..WasmHostConfig::default()
        },
        ..RuntimeConfig::default()
    };
    let runtime = SunriseRuntime::new(config, bridge.clone(), Arc::new(rpc), None).expect("runtime");
    let bytes = build_command_component();
    let load = || {
        let broker = PermissionBroker::from_scopes("echo", &["commands", "rest:send"]).expect("broker");
        runtime.wasm_host().load_wasm_plugin_bytes(broker, &bytes).expect("load");
    };
    load();
    *bridge.rest_hook.lock() = Some(Arc::new(|_| std::thread::sleep(std::time::Duration::from_millis(200))));
    let run = |channel_id| runtime.execute_command("/echo times:Twice", Some(channel_id), Some(1));

    let result = run(15).expect("it only waited").expect("a result");
    assert!(result.ok);
    for (channel_id, limit_ms) in [(16, 1000), (17, 3000)] {
        let started = Instant::now();
        let err = run(channel_id).expect_err("it never ends").to_string();
        assert!(err.contains("took too long"), "{err}");
        assert!(started.elapsed().as_millis() < limit_ms, "{channel_id}");
        load();
    }
}

#[test]
fn wasm_plugins_get_the_answer_of_a_server() {
    let (runtime, _bridge, _frames) = make_runtime();
    let bytes = build_command_component();
    let ask = |host: &str| {
        let scopes = ["commands", "rest:send", &format!("network:{host}")];
        let broker = PermissionBroker::from_scopes("echo", &scopes).expect("broker");
        runtime.wasm_host().load_wasm_plugin_bytes(broker, &bytes).expect("load");
        let result = runtime.execute_command("/echo times:Twice", Some(18), None).expect("run");
        result.expect("a result").reply_text.expect("a reply")
    };
    assert_eq!(ask("fetch.example"), r#"{"ok":true,"url":"https://fetch.example/x"}"#);
    assert!(ask("elsewhere.example").contains("network:fetch.example"));
}

#[test]
fn a_waiting_wasm_plugin_does_not_hold_up_others() {
    use std::sync::mpsc::channel;
    let limit = std::time::Duration::from_secs(5);
    let wasm_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../plugins/wasm-code-highlight/target/wasm32-unknown-unknown/release/sunrise_wasm_code_highlight.wasm");
    let highlight = std::fs::read(&wasm_path).expect("built wasm plugin");
    let (runtime, bridge, _frames) = make_runtime();
    for (id, bytes) in [("echo", build_command_component()), ("code-highlight", highlight)] {
        let broker = PermissionBroker::from_scopes(id, &["commands", "rest:send"]).expect("broker");
        runtime.wasm_host().load_wasm_plugin_bytes(broker, &bytes).expect(id);
    }
    let (asked, is_asking) = channel();
    let (answer, answered) = channel::<()>();
    let answered = Mutex::new(answered);
    *bridge.rest_hook.lock() = Some(Arc::new(move |_| {
        let _ = asked.send(());
        let _ = answered.lock().recv();
    }));

    let runtime = &runtime;
    std::thread::scope(|scope| {
        let waiting = scope.spawn(|| runtime.execute_command("/echo times:Twice", Some(15), None));
        is_asking.recv_timeout(limit).expect("a request");
        let (done, finished) = channel();
        scope.spawn(move || {
            let result = runtime.execute_command("/highlight code:x language:CSS", None, None);
            let _ = done.send((result, runtime.wasm_host().loaded_plugin_ids().len()));
        });
        let other = finished.recv_timeout(limit);
        answer.send(()).expect("answer");
        let _ = waiting.join().expect("no panic");
        let (result, count) = other.expect("the other plugin had to wait");
        assert!(result.expect("run").expect("a result").ok);
        assert_eq!(count, 2);
    });
}

#[test]
fn choices_reach_a_command_as_their_values() {
    let (runtime, _bridge, _frames) = make_runtime();
    let load = |id: &str, options: &str| {
        let source = format!(
            r#"
            globalThis.__sunrise_register({{
                start(ctx) {{
                    ctx.commands.register(
                        JSON.stringify({{
                            plugin_id: "{id}", name: "{id}", description: "{id}", options: {options}
                        }}),
                        (raw) => {{
                            const reply_text = JSON.parse(raw).args_json;
                            return JSON.stringify({{ ok: true, reply_text, send_content: null }});
                        }}
                    );
                }}
            }});
            "#
        );
        runtime.load_js_plugin(manifest(id, false, PluginPermission::COMMANDS), &source, "choices.js")
    };
    let options = r#"[
        {
            name: "what", description: "", option_type: "String", required: true,
            choices: [{ name: "Add a rule", value: "add" }, { name: "add", value: "plus" }]
        },
        {
            name: "for", description: "", option_type: "Integer", required: false,
            choices: [{ name: " five  minutes", value: 300 }, { name: "Five minutes ago", value: -300 }]
        },
        {
            name: "scale", description: "", option_type: "Number", required: false,
            choices: [{ name: "half", value: 0.5 }, { name: "whole", value: 1 }]
        },
        { name: "note", description: "", option_type: "String", required: false }
    ]"#;
    load("rules", options).expect("load rules");
    let run = |text: &str| {
        let is_complete = runtime.is_command_complete(text);
        let result = runtime.execute_command(text, None, None);
        assert_eq!(result.is_ok(), is_complete, "{text}");
        result.map(|result| result.unwrap().reply_text.unwrap()).map_err(|err| err.to_string())
    };
    for (text, want) in [
        ("/rules what:Add a rule", r#"{"what":"add"}"#),
        ("/rules what:add for:five minutes scale:half", r#"{"for":300,"scale":0.5,"what":"plus"}"#),
        ("/rules what:ADD A RULE scale:1", r#"{"scale":1,"what":"add"}"#),
        ("/rules plus Five minutes ago whole", r#"{"for":-300,"scale":1,"what":"plus"}"#),
        ("/rules what:add 300 half and more", r#"{"for":300,"note":"and more","scale":0.5,"what":"plus"}"#),
        ("/rules what:\"Add a rule\" for:", r#"{"what":"add"}"#),
    ] {
        let json = |text: &str| serde_json::from_str::<serde_json::Value>(text).unwrap();
        assert_eq!(json(&run(text).unwrap()), json(want), "{text}");
    }
    let wrong = run("/rules what:remove").unwrap_err();
    assert!(wrong.contains("option 'what' expects one of Add a rule, add: 'remove'"), "{wrong}");
    for text in ["/rules", "/rules what:", "/rules add six", "/rules what:add for:10", "/rules what:\"\""] {
        assert!(run(text).is_err(), "{text}");
    }

    let many = (0..26).map(|at| format!("{{ name: \"{at}\", value: \"{at}\" }}")).collect::<Vec<_>>();
    for (id, option_type, choices, why) in [
        ("many", "String", many.join(","), "more than 25"),
        ("nameless", "String", r#"{ name: " ", value: "a" }"#.to_owned(), "without a name"),
        ("words", "Integer", r#"{ name: "a", value: "a" }"#.to_owned(), "another type"),
        ("half", "Integer", r#"{ name: "a", value: 0.5 }"#.to_owned(), "another type"),
        ("someone", "User", r#"{ name: "a", value: "1" }"#.to_owned(), "another type"),
    ] {
        let option = format!(
            r#"[{{ name: "a", description: "", option_type: "{option_type}", required: true, choices: [{choices}] }}]"#
        );
        let err = load(id, &option).unwrap_err().to_string();
        assert!(err.contains(why), "{id}: {err}");
    }
}

#[test]
fn quickjs_watchdog_interrupts_infinite_loop() {
    let runtime = runtime_with_limits(50, 60);
    let src = "globalThis.__sunrise_register({ start() { while (true) {} } });";
    let err = runtime
        .load_js_plugin(manifest("evil-loop", false, PluginPermission::empty()), src, "loop.js")
        .expect_err("infinite loop must time out");
    assert!(matches!(err, RuntimeError::Timeout { timeout_ms: 60 }), "got {err:?}");
}

#[test]
fn a_plugin_has_more_time_to_start_than_for_a_call() {
    let runtime = runtime_with_limits(1, 60_000);
    let work = "const end = Date.now() + 100; while (Date.now() < end) {}";
    let src = format!("globalThis.__sunrise_register({{ start() {{ {work} }} }});");
    runtime
        .load_js_plugin(manifest("slow", false, PluginPermission::empty()), &src, "slow.js")
        .expect("nothing waits for a plugin that starts");
    let err = runtime
        .js_host()
        .eval_plugin_script("slow", work)
        .expect_err("Discord may wait for a call");
    assert!(matches!(err, RuntimeError::Timeout { timeout_ms: 1 }), "got {err:?}");
}

fn runtime_with_limits(call_ms: u64, load_ms: u64) -> SunriseRuntime {
    let mut config = RuntimeConfig::default();
    config.js.watchdog_timeout_ms = call_ms;
    config.js.load_timeout_ms = load_ms;
    let (rpc, _frames) = IpcRpcClient::mock();
    SunriseRuntime::new(config, Arc::new(TestBridge::default()), Arc::new(rpc), None)
        .expect("runtime")
}

#[test]
fn a_call_that_waited_for_another_one_still_has_a_time_limit() {
    let (runtime, _bridge, _frames) = make_runtime();
    let src = "globalThis.__sunrise_register({ start() {} });";
    runtime
        .load_js_plugin(manifest("busy", false, PluginPermission::empty()), src, "busy.js")
        .expect("load");
    let (done, finished) = std::sync::mpsc::channel();
    let runtime = Arc::new(runtime);
    for (delay_ms, script) in [
        (0, "(() => { const end = Date.now() + 35; while (Date.now() < end) {} })()"),
        (10, "while (true) {}"),
    ] {
        let (runtime, done) = (runtime.clone(), done.clone());
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(delay_ms));
            let _ = done.send((delay_ms, runtime.js_host().eval_plugin_script("busy", script)));
        });
    }
    for _ in 0..2 {
        let (delay_ms, result) = finished
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("the endless loop is never stopped");
        if delay_ms == 10 {
            assert!(matches!(result, Err(RuntimeError::Timeout { .. })), "got {result:?}");
        }
    }
}

#[test]
fn quickjs_third_party_enforces_16mb_memory_limit() {
    let (runtime, _bridge, _frames) = make_runtime();
    let src = r#"
globalThis.__sunrise_register({
    start() {
        const chunks = [];
        for (let i = 0; i < 64; i++) {
            chunks.push(new ArrayBuffer(1024 * 1024));
        }
    }
});
"#;
    let err = runtime
        .load_js_plugin(manifest("mem-hog", false, PluginPermission::empty()), src, "hog.js")
        .expect_err("memory hog must fail");
    assert!(
        matches!(err, RuntimeError::MemoryLimitExceeded { limit_bytes } if limit_bytes == 16 * 1024 * 1024),
        "got {err:?}"
    );
}

#[test]
fn quickjs_atomic_hot_reload_and_rollback() {
    let (runtime, bridge, _frames) = make_runtime();
    let v1 = r#"
globalThis.__sunrise_register({
    start(ctx) {
        ctx.styles.add("hr-style", "--accent: #111111;", 1);
        ctx.commands.register(JSON.stringify({
            plugin_id: "",
            name: "hr",
            description: "hot reload test",
            options: []
        }), function() {
            return JSON.stringify({ ok: true, reply_text: "v1", send_content: null });
        });
    }
});
"#;
    let perms = PluginPermission::STYLESHEETS | PluginPermission::COMMANDS | PluginPermission::UI_SLOTS;
    runtime
        .load_js_plugin(manifest("hr-plugin", true, perms), v1, "index.js")
        .expect("load v1");

    let syntax_err = runtime.reload_js_plugin("hr-plugin", "function broken( {{{", "index.js");
    assert!(syntax_err.is_err());
    assert_eq!(
        runtime.execute_command("/hr", None, None).unwrap().unwrap().reply_text.as_deref(),
        Some("v1")
    );
    assert!(bridge.styles.lock().contains_key("plugin:hr-plugin:hr-style"));

    let runtime_throw_v2 = r#"
globalThis.__sunrise_register({
    start(ctx) {
        ctx.styles.add("leaked-v2-style", "--accent: #ff0000;", 1);
        ctx.commands.register(JSON.stringify({
            plugin_id: "",
            name: "hr",
            description: "broken v2",
            options: []
        }), function() {
            return JSON.stringify({ ok: true, reply_text: "v2-broken", send_content: null });
        });
        throw new Error("boom during start");
    }
});
"#;
    assert!(runtime.reload_js_plugin("hr-plugin", runtime_throw_v2, "index.js").is_err());
    assert!(!bridge.styles.lock().contains_key("plugin:hr-plugin:leaked-v2-style"));
    assert_eq!(
        runtime.execute_command("/hr", None, None).unwrap().unwrap().reply_text.as_deref(),
        Some("v1")
    );

    let v2_ok = r#"
globalThis.__sunrise_register({
    start(ctx) {
        ctx.styles.add("hr-style-v2", "--accent: #222222;", 1);
        ctx.commands.register(JSON.stringify({
            plugin_id: "",
            name: "hr",
            description: "hot reload v2",
            options: []
        }), function() {
            return JSON.stringify({ ok: true, reply_text: "v2", send_content: null });
        });
    }
});
"#;
    let reload_dur = runtime.reload_js_plugin("hr-plugin", v2_ok, "index.js").expect("reload v2");
    assert!(reload_dur.as_millis() < 2_000, "reload unexpectedly slow: {reload_dur:?}");
    assert!(!bridge.styles.lock().contains_key("plugin:hr-plugin:hr-style"));
    assert!(bridge.styles.lock().contains_key("plugin:hr-plugin:hr-style-v2"));
    assert_eq!(
        runtime.execute_command("/hr", None, None).unwrap().unwrap().reply_text.as_deref(),
        Some("v2")
    );
    let statuses = runtime.js_statuses();
    let st = statuses.iter().find(|s| s.id == "hr-plugin").expect("status");
    assert_eq!(st.reload_count, 1);
    assert!(st.last_error.is_none());
}

#[cfg(feature = "ts-strip")]
#[test]
fn ts_strip_executes_typescript_and_tsx_in_quickjs() {
    assert!(is_ts_strip_enabled());
    let (runtime, bridge, _frames) = make_runtime();
    let ts_src = r#"
interface LatencyConfig {
    thresholdMs: number;
}
function formatMs(ms: number, cfg: LatencyConfig): string {
    return ms >= cfg.thresholdMs ? (ms / 1000).toFixed(1) + "s" : "fast";
}
const cfg: LatencyConfig = { thresholdMs: 1000 } as const;
globalThis.__sunrise_register({
    start(ctx: { storage: { set: (k: string, v: string) => void } }): void {
        const result: string = formatMs(2300, cfg);
        ctx.storage.set("tsResult", JSON.stringify(result));
    }
});
"#;
    runtime
        .load_js_plugin(manifest("ts-plugin", true, PluginPermission::STORAGE_KV), ts_src, "plugin.ts")
        .expect("load ts plugin");
    assert_eq!(
        bridge.kv.lock().get(&("ts-plugin".to_owned(), "tsResult".to_owned())).map(String::as_str),
        Some("\"2.3s\"")
    );

    let stripped_tsx = strip_typescript("const view: unknown = <badge text=\"ok\" />;", "comp.tsx")
        .expect("strip tsx");
    assert!(stripped_tsx.contains("@sunrise/sdk/jsx-runtime"), "got: {stripped_tsx}");
    assert!(stripped_tsx.contains("\"badge\""), "got: {stripped_tsx}");
    assert!(!stripped_tsx.contains(": unknown"), "got: {stripped_tsx}");

    let tsx_src = r#"
export default {
    start(ctx: { storage: { set: (k: string, v: string) => void } }) {
        const view = <badge text="tsx-ok" />;
        ctx.storage.set("tsxBadge", JSON.stringify(view.tag));
    }
};
"#;
    runtime
        .load_js_plugin(manifest("tsx-plugin", true, PluginPermission::STORAGE_KV), tsx_src, "comp.tsx")
        .expect("load tsx plugin");
    assert_eq!(
        bridge.kv.lock().get(&("tsx-plugin".to_owned(), "tsxBadge".to_owned())).map(String::as_str),
        Some("{\"Badge\":\"tsx-ok\"}")
    );
}

#[test]
fn template_expr_benchmark_and_zero_alloc_on_false() {
    let meta = Arc::new(sunrise_runtime::FastMetaStore::new());
    let def = TemplateDef {
        plugin_id: "message-latency".to_owned(),
        slot_id: "message.time".to_owned(),
        when_expr: Some(TemplateExpr::Gte(
            Box::new(TemplateExpr::Meta("latencyMs".to_owned())),
            Box::new(TemplateExpr::Mul(
                Box::new(TemplateExpr::Setting("thresholdSec".to_owned())),
                Box::new(TemplateExpr::Const(ExprValue::Float(1000.0))),
            )),
        )),
        badge_text: Some(TemplateExpr::FormatDecimal {
            value: Box::new(TemplateExpr::Div(
                Box::new(TemplateExpr::Meta("latencyMs".to_owned())),
                Box::new(TemplateExpr::Const(ExprValue::Float(1000.0))),
            )),
            precision: 1,
            suffix: "s".to_owned(),
        }),
        fg_expr: Some(TemplateExpr::Setting("badgeColor".to_owned())),
        bg_expr: None,
        classes: vec!["latency".to_owned()],
        style: StyleProps::default(),
        on_click: None,
        ..TemplateDef::default()
    };

    meta.set_setting_value("message-latency", "thresholdSec", ExprValue::Float(2.0));
    meta.set_setting_value(
        "message-latency",
        "badgeColor",
        ExprValue::Str("#aabbcc".to_owned()),
    );
    meta.set_meta_value("message-latency", 1001, "latencyMs", ExprValue::Int(450))
        .unwrap();
    meta.set_meta_value("message-latency", 1002, "latencyMs", ExprValue::Int(3400))
        .unwrap();

    let compiled = meta.compile_template(&def);
    let mut scratch = TemplateScratch::default();

    let before_false = THREAD_ALLOC_COUNT.with(Cell::get);
    let matched_false = meta.eval_template_into_with_locks(&compiled, 1001, None, &mut scratch);
    let after_false = THREAD_ALLOC_COUNT.with(Cell::get);
    assert!(!matched_false);
    assert_eq!(before_false, after_false, "expected zero heap alloc when when_expr is false");

    let matched_true = meta.eval_template_into_with_locks(&compiled, 1002, None, &mut scratch);
    assert!(matched_true);
    assert_eq!(scratch.text, "3.4s");
    assert_eq!(scratch.fg, "#aabbcc");

    let iters = 100_000u64;
    let start = Instant::now();
    let mut hits = 0u64;
    for i in 0..iters {
        let target = if i & 1 == 0 { 1001 } else { 1002 };
        if meta.eval_template_into_with_locks(&compiled, target, None, &mut scratch) {
            hits += 1;
        }
    }
    let elapsed_ns = start.elapsed().as_nanos() as f64;
    let ns_per_row = elapsed_ns / iters as f64;
    println!("template_expr_ns_per_row={ns_per_row:.2}");
    assert_eq!(hits, iters / 2);
    let ceiling_ns = if cfg!(debug_assertions) { 5000.0 } else { 200.0 };
    assert!(
        ns_per_row < ceiling_ns,
        "template eval too slow: {ns_per_row:.2} ns/row (ceiling {ceiling_ns:.0})"
    );
}

#[test]
fn slot_evaluator_ops_lru_256_eviction_and_handler_dispatch() {
    let meta = Arc::new(sunrise_runtime::FastMetaStore::new());
    let slots = SlotEvaluator::new(meta);

    let root = UiNode {
        id: 1,
        widget_type: WidgetType::Row,
        style: StyleProps::default(),
        classes: vec!["root".to_owned()],
        on_click: None,
        on_change: None,
        children: vec![2],
        ..UiNode::default()
    };
    let btn = UiNode {
        id: 2,
        widget_type: WidgetType::Button {
            label: "Open".to_owned(),
            variant: "primary".to_owned(),
            disabled: false,
        },
        style: StyleProps::default(),
        classes: vec!["btn".to_owned()],
        on_click: Some(1001),
        on_change: None,
        children: Vec::new(),
        ..UiNode::default()
    };

    slots
        .commit_ops(SlotCommitBatch {
            plugin_id: "p1".to_owned(),
            slot_id: "message.accessory".to_owned(),
            target_id: 1,
            ops: vec![
                UiOp::ReplaceTree {
                    root: Some(1),
                    nodes: vec![root],
                },
                UiOp::UpsertNode(btn),
                UiOp::PatchStyle {
                    id: 2,
                    style: StyleProps {
                        gap: Some(6.0),
                        width: Some(80.0),
                        ..StyleProps::default()
                    },
                },
                UiOp::SetChildren {
                    id: 1,
                    children: vec![2],
                },
            ],
            intrinsic_size: IntrinsicSize {
                width: Some(120.0),
                height: Some(24.0),
                min_height: Some(20.0),
            },
            scroll_policy: ScrollPolicy::AnchorBelow,
        })
        .expect("commit ops row 1");

    let gutters = slots.gutter_reservations("message.accessory", 1);
    assert_eq!(gutters.len(), 1);
    assert_eq!(gutters[0].intrinsic_size.height, Some(24.0));
    assert_eq!(gutters[0].scroll_policy, ScrollPolicy::AnchorBelow);

    let arena1 = slots.get_arena("message.accessory", 1, "p1").expect("row 1 present");
    assert_eq!(arena1.nodes.get(&2).unwrap().style.width, Some(80.0));

    for target_id in 2..=300u64 {
        if target_id == 250 {
            let _ = slots.get_arena("message.accessory", 1, "p1");
        }
        let handler_id = 1000 + target_id as u32;
        slots
            .commit_ops(SlotCommitBatch {
                plugin_id: "p1".to_owned(),
                slot_id: "message.accessory".to_owned(),
                target_id,
                ops: vec![UiOp::ReplaceTree {
                    root: Some(1),
                    nodes: vec![UiNode {
                        id: 1,
                        widget_type: WidgetType::Badge(format!("row-{target_id}")),
                        style: StyleProps::default(),
                        classes: Vec::new(),
                        on_click: Some(handler_id),
                        on_change: None,
                        children: Vec::new(),
                        ..UiNode::default()
                    }],
                }],
                intrinsic_size: IntrinsicSize::default(),
                scroll_policy: ScrollPolicy::Reserve,
            })
            .expect("commit row");
    }

    assert_eq!(slots.cached_row_count(), 256);
    assert_eq!(slots.eviction_count(), 44);
    assert!(slots.get_arena("message.accessory", 1, "p1").is_some());
    assert!(slots.get_arena("message.accessory", 2, "p1").is_none());

    assert!(!slots.dispatch_ui_event("p1", 1002, UiEvent::Click).expect("evicted handler"));
    assert_eq!(slots.dropped_stale_events(), 1);
    assert!(slots.dispatch_ui_event("p1", 1300, UiEvent::Click).expect("live handler"));
    let received = slots.try_recv_ui_event().expect("queued event");
    assert_eq!(received.target_id, 300);
    assert_eq!(received.handler_id, 1300);

    slots
        .commit_ops(SlotCommitBatch {
            plugin_id: "p1".to_owned(),
            slot_id: "message.accessory".to_owned(),
            target_id: 300,
            ops: vec![UiOp::RemoveNode(1)],
            intrinsic_size: IntrinsicSize::default(),
            scroll_policy: ScrollPolicy::Reserve,
        })
        .expect("remove node");
    assert!(slots.get_arena("message.accessory", 300, "p1").unwrap().root.is_none());
}

#[test]
fn wasmtime_lazy_init_resource_limiter_epoch_trap_and_cache_key() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let cfg = RuntimeConfig {
        js: JsHostConfig::default(),
        wasm: WasmHostConfig {
            cache_dir: Some(tmp.path().to_path_buf()),
            epoch_tick_ms: 10,
            epoch_deadline_ticks: 5,
            store_memory_limit_bytes: 32 * 1024 * 1024,
            ..WasmHostConfig::default()
        },
    };
    let bridge = Arc::new(TestBridge::default());
    let (rpc, _frames) = IpcRpcClient::mock();
    let runtime = SunriseRuntime::new(cfg, bridge, Arc::new(rpc), None).expect("rt");

    assert!(!runtime.wasm_host().is_initialized());
    let k1 = compute_aot_cache_key(b"abc");
    let k2 = compute_aot_cache_key(b"abc");
    let k3 = compute_aot_cache_key(b"abd");
    assert_eq!(k1, k2);
    assert_ne!(k1, k3);
    assert_eq!(k1.len(), 64);

    let add_one_wasm: &[u8] = &[
        0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00,
        0x01, 0x06, 0x01, 0x60, 0x01, 0x7f, 0x01, 0x7f,
        0x03, 0x02, 0x01, 0x00,
        0x07, 0x0b, 0x01, 0x07, b'a', b'd', b'd', b'_', b'o', b'n', b'e', 0x00, 0x00,
        0x0a, 0x09, 0x01, 0x07, 0x00, 0x20, 0x00, 0x41, 0x01, 0x6a, 0x0b,
    ];
    let result = runtime
        .wasm_host()
        .execute_core_wasm_i32_check(add_one_wasm, "add_one", 41)
        .expect("run add_one wasm");
    assert!(runtime.wasm_host().is_initialized());
    assert_eq!(result, 42);

    let mem_grow_wasm: &[u8] = &[
        0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00,
        0x01, 0x04, 0x01, 0x60, 0x00, 0x00,
        0x03, 0x02, 0x01, 0x00,
        0x05, 0x03, 0x01, 0x00, 0x01,
        0x07, 0x08, 0x01, 0x04, b'b', b'o', b'o', b'm', 0x00, 0x00,
        0x0a, 0x0a, 0x01, 0x08, 0x00, 0x41, 0xd8, 0x04, 0x40, 0x00, 0x1a, 0x0b,
    ];
    let mem_err = runtime
        .wasm_host()
        .execute_core_wasm_sandbox_check(mem_grow_wasm, "boom")
        .expect_err("grow over 32mb must trap");
    assert!(matches!(mem_err, RuntimeError::Wasm(_)), "got {mem_err:?}");

    let infinite_loop_wasm: &[u8] = &[
        0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00,
        0x01, 0x04, 0x01, 0x60, 0x00, 0x00,
        0x03, 0x02, 0x01, 0x00,
        0x07, 0x08, 0x01, 0x04, b's', b'p', b'i', b'n', 0x00, 0x00,
        0x0a, 0x09, 0x01, 0x07, 0x00, 0x03, 0x40, 0x0c, 0x00, 0x0b, 0x0b,
    ];
    let started = Instant::now();
    let loop_err = runtime
        .wasm_host()
        .execute_core_wasm_sandbox_check(infinite_loop_wasm, "spin")
        .expect_err("epoch interruption must trap loop");
    assert!(matches!(loop_err, RuntimeError::Wasm(_)), "got {loop_err:?}");
    assert!(started.elapsed().as_millis() < 2000);
}

#[test]
fn wasm_epoch_ticker_parks_when_idle_and_after_unload() {
    let (runtime, _bridge, _frames) = make_runtime();
    assert_eq!(runtime.wasm_host().epoch_tick_count(), 0);

    let bytes = build_command_component();
    let broker = PermissionBroker::from_scopes("echo", &["commands"]).expect("broker");
    runtime.wasm_host().load_wasm_plugin_bytes(broker, &bytes).expect("load plugin");
    assert!(runtime.wasm_host().is_initialized());

    let result = runtime
        .execute_command("/echo times:Twice", Some(10), Some(1))
        .expect("run command")
        .expect("command result");
    assert!(result.ok);

    let ticks_after_call = runtime.wasm_host().epoch_tick_count();
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert_eq!(
        runtime.wasm_host().epoch_tick_count(),
        ticks_after_call,
        "epoch ticker must not tick while plugins are idle"
    );

    runtime.unload_plugin("echo").expect("unload plugin");
    let ticks_after_unload = runtime.wasm_host().epoch_tick_count();
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert_eq!(
        runtime.wasm_host().epoch_tick_count(),
        ticks_after_unload,
        "epoch ticker must not tick after all plugins unload"
    );

    // Confirm the parked ticker wakes up and enforces deadlines on active calls.
    let infinite_loop_wasm: &[u8] = &[
        0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00,
        0x01, 0x04, 0x01, 0x60, 0x00, 0x00,
        0x03, 0x02, 0x01, 0x00,
        0x07, 0x08, 0x01, 0x04, b's', b'p', b'i', b'n', 0x00, 0x00,
        0x0a, 0x09, 0x01, 0x07, 0x00, 0x03, 0x40, 0x0c, 0x00, 0x0b, 0x0b,
    ];
    let started = Instant::now();
    let loop_err = runtime
        .wasm_host()
        .execute_core_wasm_sandbox_check(infinite_loop_wasm, "spin")
        .expect_err("epoch interruption must trap loop after waking from park");
    assert!(matches!(loop_err, RuntimeError::Wasm(_)), "got {loop_err:?}");
    assert!(started.elapsed().as_millis() < 2000);

    let ticks_after_trap = runtime.wasm_host().epoch_tick_count();
    assert!(
        ticks_after_trap > ticks_after_unload,
        "epoch ticker must advance while an active WASM call is running"
    );
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert_eq!(
        runtime.wasm_host().epoch_tick_count(),
        ticks_after_trap,
        "epoch ticker must park again once the active call ends"
    );
}

#[test]
fn permission_broker_blocks_undeclared_scopes_and_runtime_calls() {
    let broker = PermissionBroker::from_scopes(
        "restricted",
        &["rest:read", "network:translate.kagi.com"],
    )
    .expect("broker");

    assert!(broker.check_scope("rest:read").is_ok());
    assert!(broker.check_scope("rest:write").is_err());
    assert!(broker.check_scope("network:translate.kagi.com").is_ok());
    assert!(broker.check_scope("network:evil.example").is_err());
    assert!(broker.check_network_url("https://translate.kagi.com/v1/t").is_ok());
    assert!(broker.check_network_url("https://evil.example/exfil").is_err());
    assert!(broker.check_network_url("https://user:pass@translate.kagi.com/").is_err());

    let get_req = RestRequest {
        method: HttpMethod::Get,
        path: "/users/@me".to_owned(),
        headers: BTreeMap::from([
            ("Authorization".to_owned(), "Bearer secret".to_owned()),
            ("Accept".to_owned(), "application/json".to_owned()),
        ]),
        body: None,
    };
    let checked = broker.check_rest_request(&get_req).expect("get allowed");
    assert!(!checked.headers.contains_key("Authorization"));

    let post_req = RestRequest {
        method: HttpMethod::Post,
        path: "/channels/1/messages".to_owned(),
        headers: BTreeMap::new(),
        body: Some("{}".to_owned()),
    };
    assert!(broker.check_rest_request(&post_req).is_err());

    let (runtime, _bridge, _frames) = make_runtime();
    let src = r#"
globalThis.__sunrise_register({
    start(ctx) {
        ctx.secrets.get("any");
    }
});
"#;
    let err = runtime
        .load_js_plugin_with_broker(
            manifest("restricted", true, broker.permissions()),
            broker,
            src,
            "restricted.js",
        )
        .expect_err("secrets call must be denied");
    assert!(err.to_string().contains("permission denied"), "got {err}");
}

#[test]
fn settings_form_generator_commands_and_mock_ipc_rpc() {
    let defs = vec![
        PluginSettingDef {
            key: "enabled".to_owned(),
            label: "Enabled".to_owned(),
            description: "Toggle feature".to_owned(),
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
            label: "Threshold".to_owned(),
            description: "Seconds".to_owned(),
            option_type: SettingOptionType::Slider,
            default_json: "2.5".to_owned(),
            choices: Vec::new(),
            min: Some(0.5),
            max: Some(10.0),
            step: Some(0.5),
            restart_needed: false,
        },
        PluginSettingDef {
            key: "mode".to_owned(),
            label: "Mode".to_owned(),
            description: "Style".to_owned(),
            option_type: SettingOptionType::Select,
            default_json: "\"compact\"".to_owned(),
            choices: vec![
                SettingSelectChoice { label: "Compact".to_owned(), value: "compact".to_owned() },
                SettingSelectChoice { label: "Full".to_owned(), value: "full".to_owned() },
            ],
            min: None,
            max: None,
            step: None,
            restart_needed: false,
        },
        PluginSettingDef {
            key: "accent".to_owned(),
            label: "Accent".to_owned(),
            description: "Hex color".to_owned(),
            option_type: SettingOptionType::Color,
            default_json: "\"#5865f2\"".to_owned(),
            choices: Vec::new(),
            min: None,
            max: None,
            step: None,
            restart_needed: false,
        },
    ];
    let form_from_defs = generate_settings_form_from_defs("demo", &defs, &BTreeMap::new(), 100);
    assert_eq!(form_from_defs.bindings.len(), 4);
    let (k, v) = form_from_defs.apply_event(100, &UiEvent::Toggle(false)).unwrap();
    assert_eq!((k.as_str(), v.as_str()), ("enabled", "false"));
    let (k2, v2) = form_from_defs.apply_event(101, &UiEvent::Slider(4.0)).unwrap();
    assert_eq!((k2.as_str(), v2.as_str()), ("threshold", "4.0"));

    let mut schemas: Vec<PluginSettingSchema> = defs.iter().map(PluginSettingSchema::from).collect();
    schemas.push(PluginSettingSchema {
        key: "prefix".to_owned(),
        label: "Prefix".to_owned(),
        description: "".to_owned(),
        option_type: ExtendedOptionType::String,
        default_json: "\"!\"".to_owned(),
        choices: Vec::new(),
        min: None,
        max: None,
        step: None,
        restart_needed: false,
    });
    schemas.push(PluginSettingSchema {
        key: "ratio".to_owned(),
        label: "Ratio".to_owned(),
        description: "".to_owned(),
        option_type: ExtendedOptionType::Number,
        default_json: "1.5".to_owned(),
        choices: Vec::new(),
        min: None,
        max: None,
        step: None,
        restart_needed: false,
    });
    schemas.push(PluginSettingSchema {
        key: "toggleKey".to_owned(),
        label: "Toggle Key".to_owned(),
        description: "".to_owned(),
        option_type: ExtendedOptionType::Keybind,
        default_json: "\"Ctrl+Shift+M\"".to_owned(),
        choices: Vec::new(),
        min: None,
        max: None,
        step: None,
        restart_needed: false,
    });
    let full_form = generate_settings_form("demo", &schemas, &BTreeMap::new(), 200);
    assert_eq!(full_form.bindings.len(), 7);
    assert!(full_form.nodes.iter().any(|n| matches!(&n.widget_type, WidgetType::Button { label, .. } if label == "Ctrl+Shift+M")));
    assert_eq!(
        full_form.apply_event(205, &UiEvent::Input("2.25".to_owned())).unwrap(),
        ("ratio".to_owned(), "2.25".to_owned())
    );
    assert_eq!(
        full_form.apply_event(206, &UiEvent::Click).unwrap(),
        ("toggleKey".to_owned(), "\"capture\"".to_owned())
    );

    let cmds = CommandRegistry::new();
    cmds.register(
        CommandDef {
            plugin_id: "demo".to_owned(),
            name: "greet".to_owned(),
            description: "say hi".to_owned(),
            options: vec![
                CommandOption {
                    name: "target".to_owned(),
                    description: "user".to_owned(),
                    option_type: CommandOptionType::User,
                    required: true,
                    choices: Vec::new(),
                },
                CommandOption {
                    name: "note".to_owned(),
                    description: "msg".to_owned(),
                    option_type: CommandOptionType::String,
                    required: false,
                    choices: Vec::new(),
                },
                CommandOption {
                    name: "loud".to_owned(),
                    description: "caps".to_owned(),
                    option_type: CommandOptionType::Boolean,
                    required: false,
                    choices: Vec::new(),
                },
            ],
        },
        Arc::new(|inv| {
            let v: serde_json::Value = serde_json::from_str(&inv.args_json)?;
            Ok(sunrise_abi::CommandResult {
                ok: true,
                reply_text: Some(format!(
                    "{}|{}|{}",
                    v["target"].as_str().unwrap_or(""),
                    v["note"].as_str().unwrap_or(""),
                    v["loud"].as_bool().unwrap_or(false)
                )),
                send_content: None,
            })
        }),
    )
    .expect("register greet");
    assert_eq!(cmds.suggest("/gr").len(), 1);
    let res = cmds
        .parse_and_dispatch("/greet <@999> \"hello world\" loud:true", Some(10), Some(20))
        .expect("dispatch greet")
        .expect("matched greet");
    assert_eq!(res.reply_text.as_deref(), Some("999|hello world|true"));
    let replies = [
        ("/greet target:<@999> note:hello big world loud:true", "999|hello big world|true"),
        ("/greet target:<@999> loud:true hello", "999|hello|true"),
        ("/greet note:\"loud:true is text\" target:999 ", "999|loud:true is text|false"),
        ("/greet NOTE:a 5\" pipe: long TARGET:999", "999|a 5\" pipe: long|false"),
        ("/greet target:999 note: loud:", "999||false"),
        ("/greet target:999 note:\"\" loud", "999|\"\" loud|false"),
        ("/greet 999 note:\"\"", "999||false"),
        ("/greet 999 https://example.org", "999|https://example.org|false"),
        ("/greet 999 note:été loud:on", "999|été|true"),
    ];
    for (text, want) in replies {
        let reply = cmds.parse_and_dispatch(text, None, None).unwrap().unwrap().reply_text;
        assert_eq!(reply.as_deref(), Some(want), "{text}");
    }
    assert!(cmds.parse_and_dispatch("/greet target: hello", None, None).is_err());
    assert!(cmds.parse_and_dispatch("/greet", None, None).is_err());
    let found = |text: &str| cmds.find(text).map(|command| command.name);
    assert_eq!(found(" /GREET you").as_deref(), Some("greet"));
    for text in ["", "/", "greet", "say /greet", "/ greet", "/greet/x", "//greet", "/greeting"] {
        assert_eq!(found(text), None, "{text}");
        assert!(cmds.parse_and_dispatch(text, None, None).unwrap().is_none(), "{text}");
    }

    let (rpc, frames) = IpcRpcClient::mock();
    assert!(rpc.is_mock());
    rpc.connect("987654321").expect("connect");
    rpc.set_activity(
        "custom-rpc",
        ActivityPayload {
            activity_type: Some(0),
            details: Some("Coding".to_owned()),
            state: Some("DiscordSunrise".to_owned()),
            timestamps: Some(ActivityTimestamps { start: Some(100), end: None }),
            assets: Some(ActivityAssets {
                large_image: Some("logo".to_owned()),
                ..ActivityAssets::default()
            }),
            ..ActivityPayload::default()
        },
    )
    .expect("set activity");
    assert!(rpc.last_activity().is_some());
    rpc.clear_activity("custom-rpc").expect("clear activity");
    assert!(rpc.last_activity().is_none());
    let recorded = frames.lock();
    assert_eq!(recorded.len(), 3);
    let raw = encode_ipc_frame(recorded[1].opcode, &recorded[1].payload_json).expect("encode");
    let decoded = decode_ipc_frame(&mut Cursor::new(raw)).expect("decode");
    assert_eq!(decoded, recorded[1]);
}

#[test]
fn wasm_loads_real_code_highlight_and_aot_caches() {
    let wasm_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../plugins/wasm-code-highlight/target/wasm32-unknown-unknown/release/sunrise_wasm_code_highlight.wasm");
    if !wasm_path.is_file() {
        return;
    }
    let bytes = std::fs::read(&wasm_path).expect("read wasm");
    assert_eq!(
        sunrise_runtime::detect_wasm_format(&bytes).expect("detect"),
        sunrise_runtime::WasmArtifactFormat::Core
    );

    let tmp = tempfile::tempdir().expect("tempdir");
    let cfg = RuntimeConfig {
        js: JsHostConfig::default(),
        wasm: WasmHostConfig {
            cache_dir: Some(tmp.path().to_path_buf()),
            ..WasmHostConfig::default()
        },
    };
    let bridge = Arc::new(TestBridge::default());
    let (rpc, _frames) = IpcRpcClient::mock();
    let runtime = SunriseRuntime::new(cfg, bridge, Arc::new(rpc), None).expect("rt");
    assert!(!runtime.wasm_host().is_initialized());

    let broker = PermissionBroker::from_scopes("code-highlight", &["ui:slots"]).expect("broker");
    let info = runtime
        .wasm_host()
        .load_wasm_plugin_bytes(broker.clone(), &bytes)
        .expect("load core wasm");
    assert!(runtime.wasm_host().is_initialized());
    assert_eq!(info.id, "code-highlight");
    assert_eq!(runtime.wasm_host().cache_misses(), 1);
    assert_eq!(runtime.wasm_host().cache_hits(), 0);

    runtime
        .wasm_host()
        .on_setting_change("code-highlight", "palette", "\"gruvbox\"")
        .expect("setting change");

    runtime.unload_plugin("code-highlight").expect("unload");
    let _ = runtime
        .wasm_host()
        .load_wasm_plugin_bytes(broker, &bytes)
        .expect("reload from aot cache");
    assert_eq!(runtime.wasm_host().cache_hits(), 1);
}

#[test]
fn quickjs_loads_real_dist_plugin_bundles() {
    let dist = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/dist");
    let market_pkgs =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../marketplace-all/packages");
    if !dist.join("silent-typing.js").is_file() {
        return;
    }
    let (runtime, bridge, _frames) = make_runtime();
    let perms = PluginPermission::STORE_READ
        | PluginPermission::GATEWAY_LISTEN
        | PluginPermission::GATEWAY_MUTATE
        | PluginPermission::REST_INTERCEPT
        | PluginPermission::UI_SLOTS
        | PluginPermission::STYLESHEETS
        | PluginPermission::STORAGE_KV
        | PluginPermission::COMMANDS;

    let st_src = std::fs::read_to_string(dist.join("silent-typing.js")).expect("read silent-typing");
    runtime
        .load_js_plugin(manifest("silent-typing", true, perms), &st_src, "silent-typing.js")
        .expect("load silent-typing");
    assert_eq!(bridge.svg_assets.lock().len(), 2);
    assert_eq!(bridge.chatbar_buttons.lock().len(), 1);
    assert_eq!(bridge.endpoint_rules.lock().len(), 1);
    assert_eq!(bridge.endpoint_rules.lock()[0].action, EndpointRuleAction::Drop);

    for id in ["message-logger", "call-timer"] {
        // The only file in there, named after what is in it.
        let pkg_file = std::fs::read_dir(market_pkgs.join(id))
            .unwrap_or_else(|e| panic!("run `bun run --cwd plugins build` first: {e}"))
            .next()
            .expect("a package")
            .expect("a package")
            .path();
        let src = std::fs::read_to_string(&pkg_file)
            .unwrap_or_else(|e| panic!("read marketplace bundle {}: {e}", pkg_file.display()));
        runtime
            .load_js_plugin(manifest(id, true, perms), &src, &format!("{id}.js"))
            .unwrap_or_else(|e| panic!("failed to load {id}.js: {e}"));
    }

    let typing_req = RestRequest {
        method: HttpMethod::Post,
        path: "/channels/123456/typing".to_owned(),
        headers: BTreeMap::new(),
        body: None,
    };
    assert!(
        runtime
            .dispatch_rest_request(&typing_req)
            .expect("silent typing dispatch")
            .is_none()
    );

    let msg_evt = GatewayEvent {
        name: "MESSAGE_CREATE".to_owned(),
        domain_id: 0,
        payload_json: serde_json::json!({
            "id": "1300000000000005000",
            "nonce": "1300000000000000000",
            "channel_id": "10",
            "author": { "id": "42", "bot": false },
            "content": "https://example.com/page?utm_source=tracker&keep=1"
        })
        .to_string(),
        seq: Some(1),
        synthetic: false,
    };
    let outcome = runtime.dispatch_gateway_event(&msg_evt).expect("gateway dispatch");
    assert_eq!(outcome, GatewayInterceptOutcome::Pass);

    runtime.unload_plugin("silent-typing").expect("unload silent-typing");
    assert!(bridge.svg_assets.lock().is_empty());
    assert!(bridge.chatbar_buttons.lock().is_empty());
    assert!(bridge.endpoint_rules.lock().is_empty());
}

#[test]
fn quickjs_gui_mutations_chatbar_svg_and_unload_teardown() {
    let (runtime, bridge, _frames) = make_runtime();
    let script = r##"
globalThis.__sunrise_register({
    start(ctx) {
        ctx.gui.append("r-msg", "#message-time-999", JSON.stringify([{
            id: 1,
            widget_type: { Badge: "+2.4s" },
            style: {},
            classes: ["lat"],
            on_click: null,
            on_change: null,
            children: []
        }]));
        ctx.gui.insertBefore("r-before", "#account-row", "#settings", JSON.stringify([{
            id: 1,
            widget_type: { Text: "x" },
            style: {},
            classes: [],
            on_click: null,
            on_change: null,
            children: []
        }]));
        try {
            ctx.gui.insertBefore("r-nameless", "#account-row", " ", "[]");
        } catch {}
        ctx.gui.hide("r-hide", "[id^=\"upsell-\"]");
        ctx.gui.registerSvgAsset("sunrise/icons/gui-plug/my-plug.svg", "<svg viewBox=\"0 0 24 24\"></svg>");
        ctx.gui.addChatbarButton(JSON.stringify({
            button_id: "st-btn",
            plugin_id: "",
            anchor: "left-of-gift",
            tooltip: "Toggle",
            icon_id: 0,
            svg_asset_path: "sunrise/icons/gui-plug/my-plug.svg",
            active_svg_asset_path: "sunrise/icons/gui-plug/my-plug.svg",
            active: true,
            handler_id: 77
        }));
        ctx.gui.addContextMenuItem(JSON.stringify({
            item_id: "cm-1",
            plugin_id: "",
            menus: ["message"],
            label: "Inspect",
            danger: false,
            handler_id: 78
        }));
        ctx.gui.registerSettingsSection(JSON.stringify({
            section_id: "sec-1",
            plugin_id: "",
            title: "Custom",
            description: "Extra settings",
            root: null,
            nodes: []
        }));
        ctx.net.setEndpointRule(JSON.stringify({
            rule_id: "drop-typing",
            method: "POST",
            path_pattern: "/channels/*/typing",
            action: "drop"
        }));
    }
});
"##;
    let perms = PluginPermission::UI_SLOTS | PluginPermission::REST_INTERCEPT;
    runtime
        .load_js_plugin(manifest("gui-plug", true, perms), script, "index.js")
        .expect("load gui plugin");

    assert_eq!(bridge.gui_rules.lock().len(), 3);
    assert!(bridge.gui_rules.lock().iter().any(|rule| matches!(
        &rule.action,
        sunrise_abi::GuiMutationAction::InsertBefore { name, root: Some(1), .. } if name == "settings"
    )));
    assert_eq!(bridge.svg_assets.lock().len(), 1);
    assert_eq!(bridge.chatbar_buttons.lock().len(), 1);
    assert_eq!(bridge.context_menu_items.lock().len(), 1);
    assert_eq!(bridge.settings_sections.lock().len(), 1);
    assert_eq!(bridge.endpoint_rules.lock().len(), 1);

    runtime.unload_plugin("gui-plug").expect("unload gui plugin");
    assert!(bridge.gui_rules.lock().is_empty());
    assert!(bridge.svg_assets.lock().is_empty());
    assert!(bridge.chatbar_buttons.lock().is_empty());
    assert!(bridge.context_menu_items.lock().is_empty());
    assert!(bridge.settings_sections.lock().is_empty());
    assert!(bridge.endpoint_rules.lock().is_empty());
}

#[test]
fn per_target_slot_unmount_expanded_widgets_settings_schema_and_core_wasm_events() {
    let (runtime, bridge, _frames) = make_runtime();
    let script = r##"
globalThis.__sunrise_register({
    start(ctx) {
        const node101 = [{
            id: 1,
            widget_type: { Checkbox: { checked: true, label: "Enable", disabled: false } },
            style: {
                flex_grow: 1,
                overflow: "hidden",
                cursor: "pointer",
                motion: "Checkbox",
                hover: { opacity: 0.9 }
            },
            classes: ["chk"],
            on_click: null,
            on_change: 501,
            children: [],
            key: "k101",
            tooltip: "Toggle check",
            bind: { Setting: { plugin_id: "slot-target-plug", key: "apiKey" } },
            disabled: false
        }];
        const node102 = [{
            id: 1,
            widget_type: { Tabs: { active: "a", items: [{ id: "a", label: "Alpha", badge: "1" }] } },
            style: { motion: "Tab" },
            classes: [],
            on_click: null,
            on_change: 502,
            children: []
        }];
        ctx.slots.mount("message.time", "101", JSON.stringify(node101));
        ctx.slots.mount("message.time", "102", JSON.stringify(node102));
        ctx.slots.onEvent(501, (ev) => ctx.storage.set("ev501", ev));
        ctx.slots.onEvent(502, (ev) => ctx.storage.set("ev502", ev));
        ctx.settings.registerSchema(JSON.stringify([
            {
                key: "apiKey",
                label: "API Key",
                description: "Secret token",
                option_type: "Secret",
                default_json: "\"\"",
                choices: [],
                min: null,
                max: null,
                step: null,
                restart_needed: false
            },
            {
                key: "actionBtn",
                label: "Trigger",
                description: "",
                option_type: "Button",
                default_json: "false",
                choices: [],
                min: null,
                max: null,
                step: null,
                restart_needed: false
            }
        ]));
    },
    onUiEvent(hid, ev) {
        globalThis.__sunrise_host.storage.set("direct-" + hid, JSON.stringify(ev));
    }
});
"##;
    let perms = PluginPermission::UI_SLOTS | PluginPermission::STORAGE_KV;
    runtime
        .load_js_plugin(manifest("slot-target-plug", true, perms), script, "index.js")
        .expect("load slot-target-plug");

    assert_eq!(bridge.settings_schemas.lock().get("slot-target-plug").map(Vec::len), Some(2));
    assert!(runtime.slots().get_arena("message.time", 101, "slot-target-plug").is_some());
    assert!(runtime.slots().get_arena("message.time", 102, "slot-target-plug").is_some());

    runtime
        .dispatch_owned_ui_event(&OwnedUiEvent {
            plugin_id: "slot-target-plug".to_owned(),
            handler_id: 501,
            surface_id: None,
            node_key: Some("k101".to_owned()),
            event: UiEvent::Submit("hello".to_owned()),
        })
        .expect("dispatch submit");
    runtime
        .dispatch_owned_ui_event(&OwnedUiEvent {
            plugin_id: "slot-target-plug".to_owned(),
            handler_id: 502,
            surface_id: None,
            node_key: None,
            event: UiEvent::TabChange("b".to_owned()),
        })
        .expect("dispatch tab change");
    assert_eq!(
        bridge.kv.lock().get(&("slot-target-plug".to_owned(), "ev501".to_owned())).map(String::as_str),
        Some("{\"Submit\":\"hello\"}")
    );
    assert_eq!(
        bridge.kv.lock().get(&("slot-target-plug".to_owned(), "ev502".to_owned())).map(String::as_str),
        Some("{\"TabChange\":\"b\"}")
    );

    runtime
        .js_host()
        .eval_plugin_script("slot-target-plug", "__sunrise_host.slots.unmount('message.time', '101')")
        .expect("unmount target 101");
    assert!(runtime.slots().get_arena("message.time", 101, "slot-target-plug").is_none());
    assert!(runtime.slots().get_arena("message.time", 102, "slot-target-plug").is_some());
    assert!(bridge
        .unmounted_targets
        .lock()
        .iter()
        .any(|(p, s, t)| p == "slot-target-plug" && s == "message.time" && *t == Some(101)));

    let schemas = vec![
        PluginSettingSchema {
            key: "tok".to_owned(),
            label: "Token".to_owned(),
            description: String::new(),
            option_type: ExtendedOptionType::Secret,
            default_json: "\"abc\"".to_owned(),
            choices: Vec::new(),
            min: None,
            max: None,
            step: None,
            restart_needed: false,
        },
        PluginSettingSchema {
            key: "act".to_owned(),
            label: "Run".to_owned(),
            description: String::new(),
            option_type: ExtendedOptionType::Button,
            default_json: "false".to_owned(),
            choices: Vec::new(),
            min: None,
            max: None,
            step: None,
            restart_needed: false,
        },
    ];
    let ext_form = generate_settings_form("slot-target-plug", &schemas, &BTreeMap::new(), 10);
    assert!(ext_form.nodes.iter().any(|n| {
        matches!(n.widget_type, WidgetType::Input { password: true, .. })
            && matches!(
                &n.bind,
                Some(BindTarget::Setting { plugin_id, key }) if plugin_id == "slot-target-plug" && key == "tok"
            )
    }));
    assert_eq!(
        ext_form.apply_event(10, &UiEvent::Submit("xyz".to_owned())).unwrap(),
        ("tok".to_owned(), "\"xyz\"".to_owned())
    );
    assert_eq!(
        ext_form.apply_event(11, &UiEvent::Click).unwrap(),
        ("act".to_owned(), "true".to_owned())
    );

    let mut merge_dst = StyleProps::default();
    sunrise_runtime::merge_style_props(
        &mut merge_dst,
        &StyleProps {
            flex_grow: Some(1.0),
            motion: Some(MotionPreset::Snappy),
            hover: Some(Box::new(StyleProps {
                opacity: Some(0.8),
                ..StyleProps::default()
            })),
            ..StyleProps::default()
        },
    );
    assert_eq!(merge_dst.flex_grow, Some(1.0));
    assert_eq!(merge_dst.motion, Some(MotionPreset::Snappy));
    assert_eq!(merge_dst.hover.as_ref().and_then(|h| h.opacity), Some(0.8));

    runtime.unload_plugin("slot-target-plug").expect("unload slot-target-plug");
    assert!(!bridge.settings_schemas.lock().contains_key("slot-target-plug"));

    let core_wasm = wat::parse_str(
        r#"(module
            (memory (export "memory") 1)
            (@custom "sunrise-plugin" "{\"id\":\"core-ui\",\"name\":\"C\",\"version\":\"1\"}")
            (func (export "sunrise_on_start") (result i32) (i32.const 0))
            (func (export "sunrise_alloc") (param i32) (result i32) (i32.const 256))
            (func (export "sunrise_on_ui_event") (param i32 i32 i32) (result i32)
                (i32.ne (local.get 0) (i32.const 77)))
        )"#,
    )
    .expect("wat");

    let wasm_broker = PermissionBroker::from_scopes("core-ui", &["ui:slots"]).expect("broker");
    runtime
        .wasm_host()
        .load_wasm_plugin_bytes(wasm_broker, &core_wasm)
        .expect("load core-ui wasm");
    runtime
        .dispatch_owned_ui_event(&OwnedUiEvent {
            plugin_id: "core-ui".to_owned(),
            handler_id: 77,
            surface_id: None,
            node_key: None,
            event: UiEvent::Radio("cozy".to_owned()),
        })
        .expect("dispatch ui event to core wasm");
    assert!(runtime
        .dispatch_owned_ui_event(&OwnedUiEvent {
            plugin_id: "core-ui".to_owned(),
            handler_id: 78,
            surface_id: None,
            node_key: None,
            event: UiEvent::Dismiss,
        })
        .is_err());
    runtime.unload_plugin("core-ui").expect("unload core-ui");
}

#[test]
fn plugin_that_sends_and_intercepts_requests_does_not_wait_for_itself() {
    let (runtime, bridge, _frames) = make_runtime();
    let runtime = Arc::new(runtime);
    let weak = Arc::downgrade(&runtime);
    *bridge.rest_hook.lock() = Some(Arc::new(move |req| {
        if let Some(runtime) = weak.upgrade() {
            let _ = runtime.dispatch_rest_request(req);
        }
    }));
    let source = |id: &str| {
        format!(
            r#"globalThis.__sunrise_register({{
                start(ctx) {{
                    let heard = 0;
                    ctx.rest.onRequest(() => {{ ctx.storage.set("heard", String(++heard)); }});
                    ctx.slots.onEvent(1, () => {{
                        ctx.rest.send("GET", "/{id}", "{{}}", null);
                        ctx.storage.set("sent", "yes");
                    }});
                    this.leave = () => ctx.rest.send("GET", "/bye", "{{}}", null);
                }},
                stop() {{ this.leave(); }}
            }});"#
        )
    };
    let perms = PluginPermission::REST_SEND
        | PluginPermission::REST_INTERCEPT
        | PluginPermission::UI_SLOTS
        | PluginPermission::STORAGE_KV;
    for id in ["first", "second"] {
        runtime
            .load_js_plugin(manifest(id, true, perms), &source(id), "index.js")
            .expect("load");
    }

    let (done, finished) = std::sync::mpsc::channel();
    let worker = runtime.clone();
    std::thread::spawn(move || {
        worker.dispatch_ui_event("first", 1, UiEvent::Click).expect("click");
        worker
            .js_host()
            .eval_plugin_script("first", "__sunrise_dispatch('ui_event', '1', '\"Click\"')")
            .expect("eval");
        worker.unload_plugin("first").expect("unload");
        let _ = done.send(());
    });
    finished
        .recv_timeout(std::time::Duration::from_secs(10))
        .expect("the plugin is stuck in its own request");

    let read = |plugin: &str, key: &str| {
        bridge.kv.lock().get(&(plugin.to_owned(), key.to_owned())).cloned()
    };
    assert_eq!(read("first", "sent").as_deref(), Some("yes"));
    assert_eq!(read("first", "heard"), None, "its own requests are not sent to it");
    assert_eq!(read("second", "heard").as_deref(), Some("3"));
}

fn load_waiting(runtime: &SunriseRuntime, hosts: &[&str], start: &str) {
    let mut scopes = vec!["storage:kv".to_owned()];
    scopes.extend(hosts.iter().map(|host| format!("network:{host}")));
    let scopes: Vec<&str> = scopes.iter().map(String::as_str).collect();
    let broker = PermissionBroker::from_scopes("waiting", &scopes).unwrap();
    let permissions = PluginPermission::STORAGE_KV | PluginPermission::EXTERNAL_FETCH;
    let source = format!("globalThis.__sunrise_register({{ start(ctx) {{ {start} }} }});");
    runtime
        .load_js_plugin_with_broker(manifest("waiting", true, permissions), broker, &source, "w.js")
        .expect("load");
}

fn answer_until(runtime: &SunriseRuntime, is_done: impl Fn() -> bool) {
    let started = Instant::now();
    while !is_done() {
        assert!(started.elapsed() < Duration::from_secs(30), "no answer came");
        for plugin_id in runtime.js_host().plugins_with_answers() {
            runtime.js_host().answer_promises(&plugin_id);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn what_stands_after_an_await_runs() {
    let (runtime, bridge, _) = make_runtime();
    load_waiting(
        &runtime,
        &["example.com"],
        r#"
        const set = (key, value) => ctx.storage.set(key, JSON.stringify(value));
        const wait = async () => { await null; set("plain", 1); };
        wait();
        const load = async (key, url) => {
            try {
                set(key, JSON.parse(await ctx.fetch(url)).url);
            } catch (err) {
                set(key, err instanceof Error ? err.message : "not an error");
            }
        };
        load("good", "https://example.com/a");
        load("broken", "https://example.com/broken");
        load("refused", "https://elsewhere.example/");
        ctx.fetch("https://example.com/broken").then(() => {});
        "#,
    );
    let read = |key: &str| bridge.kv_get("waiting", key).unwrap().unwrap_or_default();
    assert_eq!(read("plain"), "1", "it did not have to wait for anything");
    assert_eq!(read("good"), "", "the plugin did not wait");
    let is_logged = || {
        let logs = bridge.logs.lock();
        logs.iter().any(|(_, _, text)| text == "nobody caught: the server is broken")
    };
    answer_until(&runtime, || {
        is_logged() && ["good", "broken", "refused"].iter().all(|key| !read(key).is_empty())
    });
    assert_eq!(read("good"), "\"https://example.com/a\"");
    assert_eq!(read("broken"), "\"the server is broken\"");
    assert!(read("refused").contains("network:elsewhere.example"), "{}", read("refused"));
    assert_eq!(bridge.logs.lock().len(), 1, "only what nobody caught is logged");
}

#[test]
fn a_plugin_that_waits_does_not_hold_up_anything() {
    let (runtime, bridge, _) = make_runtime();
    load_waiting(
        &runtime,
        &["example.com"],
        r#"
        let answers = 0;
        ctx.fetch("https://example.com/held/loop").then(() => { for (;;) {} });
        for (let i = 0; i < 12; i++) {
            ctx.fetch("https://example.com/held/" + i).then(
                () => ctx.storage.set("answers", String(++answers)),
                (err) => ctx.storage.set("limit", JSON.stringify(err.message)));
        }
        "#,
    );
    let read = |key: &str| bridge.kv_get("waiting", key).unwrap().unwrap_or_default();
    answer_until(&runtime, || !read("limit").is_empty());
    assert!(read("limit").contains("8 requests at a time"), "{}", read("limit"));
    assert_eq!(read("answers"), "");
    let held = std::mem::take(&mut *HELD.lock());
    assert_eq!(held.len(), 8);
    for done in held {
        std::thread::spawn(move || done(Ok("{}".to_owned())));
    }
    answer_until(&runtime, || read("answers") == "7");

    load_waiting(&runtime, &["example.com"], r#"ctx.fetch("https://example.com/late");"#);
    runtime.unload_plugin("waiting").unwrap();
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(runtime.js_host().plugins_with_answers(), Vec::<String>::new());
}

#[test]
fn a_typed_server_can_be_reached_until_it_changes() {
    let server = sunrise_runtime::TypedServer::default();
    let broker = PermissionBroker::from_scopes("t", &["network:example.com"])
        .unwrap()
        .with_typed_server(server.clone());
    let may_reach = |url: &str| broker.check_network_url(url).is_ok();
    assert!(may_reach("https://example.com/") && !may_reach("http://localhost:5000/translate"));
    server.set("http://LocalHost:5000/ ");
    assert!(may_reach("http://localhost:5000/translate"));
    assert!(!may_reach("http://localhost.example.com/") && !may_reach("https://other.example/"));
    for not_a_server in ["", "localhost", "https://", "ftp://localhost"] {
        server.set("http://localhost");
        server.set(not_a_server);
        assert_eq!(server.host(), None, "{not_a_server}");
        assert!(!may_reach("http://localhost/"));
    }
}

#[test]
fn a_plugin_names_the_servers_of_other_people_exactly() {
    use sunrise_runtime::check_plugin_host;
    for fine in ["example.com", "api-free.deepl.com", "xn--bcher-kva.example", "notdiscord.com"] {
        assert!(check_plugin_host(fine).is_ok(), "{fine}");
    }
    let not_exact = [
        "", "*", "*.example.com", "example.com.", ".example.com", "Example.com", " example.com",
        "https://example.com", "example.com:443", "example.com/path", "user@example.com",
        "localhost", "example", "pc.local", "nas.lan", "api.internal", "router.home.arpa",
        "127.0.0.1", "8.8.8.8", "[::1]", "2130706433", "0x7f.1", "1.0x1",
    ];
    for refused in not_exact {
        assert!(check_plugin_host(refused).is_err(), "{refused:?}");
    }
    for discords in ["discord.com", "cdn.discordapp.com", "ptb.discord.com", "discord.gg"] {
        let why = check_plugin_host(discords).unwrap_err().to_string();
        assert!(why.contains("belongs to Discord"), "{why}");
        assert!(PermissionBroker::from_scopes("p", &[&format!("network:{discords}")]).is_err());
        let broker = PermissionBroker::from_scopes("p", &["external:fetch"]).unwrap();
        assert!(broker.clone().with_allowed_hosts([discords]).is_err());
        let typed = sunrise_runtime::TypedServer::default();
        typed.set(&format!("https://{discords}/"));
        let broker = broker.with_typed_server(typed);
        assert!(broker.check_network_url(&format!("https://{discords}/api")).is_err());
    }
}

#[test]
fn permission_broker_enforces_strict_uri_parsing_and_private_ip_policy() {
    let broker =
        PermissionBroker::from_scopes("probe-plugin", &["network:plugin-api.example"]).unwrap();
    assert!(broker.check_network_url("http://plugin-api.example:18080/internal-probe").is_err());
    assert!(broker.check_network_url("https://plugin-api.example:notaport/probe").is_err());
    assert!(broker.check_network_url("https:// plugin-api.example/probe").is_err());
    assert!(broker.check_network_url("https://plugin-api.example:99999/probe").is_err());
    assert!(broker.check_network_url("https://plugin-api.example:/probe").is_err());
    assert!(broker.check_network_url("https://plugin-api.example./probe").is_err());
    assert!(broker.check_network_url("https://plugin-api.example\\evil.com/probe").is_err());
    assert!(broker.check_network_url("https://plugin-api.example/probe\r\n").is_err());

    let access = broker
        .check_network_url_access("https://plugin-api.example/probe")
        .expect("external https allowed");
    assert_eq!(access.host, "plugin-api.example");
    assert!(!access.allow_private_ips);

    let typed = sunrise_runtime::TypedServer::default();
    typed.set("https://user@example.com");
    assert_eq!(typed.host(), None);
    typed.set("https://example.com\\evil.com");
    assert_eq!(typed.host(), None);
    typed.set("http://[::1:5000/");
    assert_eq!(typed.host(), None);
    typed.set("http://[::1]:5000/");
    assert_eq!(typed.host().as_deref(), Some("[::1]"));

    let broker_with_typed = PermissionBroker::from_scopes("translate", &["network:example.com"])
        .unwrap()
        .with_typed_server(typed);
    let local_access = broker_with_typed
        .check_network_url_access("http://[::1]:5000/translate")
        .expect("typed server ipv6 http allowed");
    assert_eq!(local_access.host, "[::1]");
    assert!(local_access.allow_private_ips);

    assert!(PermissionBroker::from_scopes("p", &["network:example.com\\evil.com"]).is_err());
    assert!(PermissionBroker::from_scopes("p", &["network:user@example.com"]).is_err());
    assert!(PermissionBroker::from_scopes("p", &["network:example.com."]).is_err());
    assert!(PermissionBroker::from_scopes("p", &["network:[::1"]).is_err());
    assert!(PermissionBroker::from_scopes("p", &["network:example.com:notaport"]).is_err());

    let p6 = PermissionBroker::from_scopes("p6", &["network:[::1]:8080"]).unwrap();
    assert!(p6.check_scope("network:[::1]").is_ok());
    assert!(p6.check_scope("network:[::1]:8080").is_ok());
    let home = p6
        .check_network_url_access("http://[::1]:8080/")
        .expect("whoever allowed this saw that it is at home");
    assert_eq!((home.host.as_str(), home.allow_private_ips), ("[::1]", true));
}

#[test]
fn plugins_read_loaded_messages_and_hear_about_new_ones() {
    let (runtime, bridge, _) = make_runtime();
    let src = r#"({
        id: "history",
        start(ctx) {
            const host = ctx.host;
            const ids = (json) => JSON.parse(json).map((message) => message.id).join();
            ctx.storage.set("all", ids(host.messages.loaded()));
            ctx.storage.set("one", ids(host.messages.loaded("401")));
            ctx.gateway.on("*", () => ctx.storage.set("gateway", "called"));
            let calls = 0;
            const id = host.messages.onLoaded((json) => {
                ctx.storage.set("new", ids(json));
                if (++calls === 2) host.messages.offLoaded(id);
            });
        }
    })"#;
    let broker =
        PermissionBroker::from_scopes("history", &["store:read", "gateway:listen", "storage:kv"]).expect("broker");
    runtime
        .load_js_plugin_with_broker(manifest("history", true, broker.permissions()), broker, src, "history.js")
        .expect("load");
    let stored = |key: &str| bridge.kv.lock().get(&("history".to_owned(), key.to_owned())).cloned();
    assert_eq!(stored("all").as_deref(), Some("1,2"));
    assert_eq!(stored("one").as_deref(), Some("2"));

    let js_host = runtime.js_host();
    js_host.dispatch_loaded_messages(&[r#"{"id":"3"}"#.into(), r#"{"id":"4"}"#.into()]);
    assert_eq!(stored("new").as_deref(), Some("3,4"));
    js_host.dispatch_loaded_messages(&[r#"{"id":"5"}"#.into()]);
    js_host.dispatch_loaded_messages(&[r#"{"id":"6"}"#.into()]);
    assert_eq!(stored("new").as_deref(), Some("5"));
    assert_eq!(stored("gateway"), None);

    let blocked = PermissionBroker::from_scopes("blocked", &["storage:kv"]).expect("broker");
    let result = runtime.load_js_plugin_with_broker(
        manifest("blocked", true, blocked.permissions()),
        blocked,
        "({ id: 'blocked', start(ctx) { ctx.host.messages.loaded(); } })",
        "blocked.js",
    );
    assert!(result.is_err());
}

#[test]
fn everything_is_only_marked_as_read_once_for_a_real_click() {
    let (runtime, bridge) =
        load_account_plugin(&["account:actions", "storage:kv", "ui:slots", "gateway:listen"]);
    runtime.dispatch_ui_event("account-js", 2, UiEvent::Dismiss).expect("dismiss");
    assert!(bridge.read_requests.lock().is_empty());

    runtime.dispatch_ui_event("account-js", 2, UiEvent::Click).expect("click");
    let expected = sunrise_abi::MarkAllRead {
        plugin_id: "account-js".to_owned(),
        dms: true,
        muted_servers: false,
        handler_id: 9,
    };
    assert_eq!(*bridge.read_requests.lock(), [expected]);
    let again = ("account-js".to_owned(), "read again".to_owned());
    assert!(bridge.kv.lock()[&again].contains("once for each click"));

    let (runtime, bridge) = load_account_plugin(&["storage:kv", "ui:slots", "gateway:listen"]);
    runtime.dispatch_ui_event("account-js", 2, UiEvent::Click).expect("click");
    assert!(bridge.read_requests.lock().is_empty());
}

#[test]
fn title_bar_buttons_belong_to_the_plugin_that_put_them_there() {
    let (runtime, bridge, _frames) = make_runtime();
    let script = r##"
const button = (id, extra) => JSON.stringify({ button_id: id, plugin_id: "someone-else", tooltip: id, ...extra });
globalThis.__sunrise_register({
    start(ctx) {
        ctx.gui.addTitleBarButton(button("a", { handler_id: 5 }));
        ctx.gui.addTitleBarButton(button("b", { handler_id: 6, outside_handler_id: 7, danger: true }));
        ctx.gui.addTitleBarButton(button("c", {}));
        ctx.gui.removeTitleBarButton("c");
        ctx.slots.onEvent(5, () => ctx.gui.removeTitleBarButton("a"));
        ctx.slots.onEvent(6, () => ctx.gui.clearAll());
    }
});
"##;
    runtime
        .load_js_plugin(manifest("bar-plug", true, PluginPermission::UI_SLOTS), script, "index.js")
        .expect("load");
    let shown = || {
        let buttons = bridge.title_bar_buttons.lock();
        buttons.iter().map(|b| b.button_id.clone()).collect::<Vec<_>>()
    };
    assert_eq!(shown(), ["a", "b"]);
    let last = bridge.title_bar_buttons.lock()[1].clone();
    assert_eq!(last.plugin_id, "bar-plug");
    assert_eq!((last.handler_id, last.outside_handler_id, last.danger), (6, Some(7), true));

    runtime.dispatch_ui_event("bar-plug", 5, UiEvent::Click).expect("click a");
    assert_eq!(shown(), ["b"]);
    runtime.dispatch_ui_event("bar-plug", 6, UiEvent::Click).expect("click b");
    assert!(shown().is_empty());

    runtime
        .load_js_plugin(manifest("bar-plug", true, PluginPermission::UI_SLOTS), script, "index.js")
        .expect("load again");
    runtime.unload_plugin("bar-plug").expect("unload");
    assert!(shown().is_empty());
}

#[test]
fn title_bar_button_validation_rejects_invalid_ids_and_oversized_tooltips() {
    let (runtime, _bridge, _frames) = make_runtime();

    let cases = [
        ("empty-id", r#"{ button_id: "", tooltip: "ok" }"#),
        ("ws-id", r#"{ button_id: "   ", tooltip: "ok" }"#),
        ("ctrl-id", r#"{ button_id: "bad\nid", tooltip: "ok" }"#),
        ("long-id", r#"{ button_id: "a".repeat(65), tooltip: "ok" }"#),
        ("long-tip", r#"{ button_id: "ok", tooltip: "t".repeat(257) }"#),
    ];

    for (plugin_id, expr) in cases {
        let script = format!(
            r#"globalThis.__sunrise_register({{
                start(ctx) {{
                    ctx.gui.addTitleBarButton(JSON.stringify({expr}));
                }}
            }});"#
        );
        let err = runtime
            .load_js_plugin(
                manifest(plugin_id, true, PluginPermission::UI_SLOTS),
                &script,
                "index.js",
            )
            .expect_err(&format!("expected validation failure for {plugin_id}"));
        let msg = err.to_string();
        assert!(
            msg.contains("invalid argument") || msg.contains("title bar button"),
            "unexpected error for {plugin_id}: {msg}"
        );
    }
}

#[test]
fn title_bar_button_quotas_bound_active_and_lifetime_slots_across_reloads() {
    let (runtime, bridge, _frames) = make_runtime();

    // Exceeding the 8-button active limit during staging must fail.
    let overflow_active_script = r#"globalThis.__sunrise_register({
        start(ctx) {
            for (let i = 0; i < 9; i++) {
                ctx.gui.addTitleBarButton(JSON.stringify({ button_id: `btn-${i}`, tooltip: "t" }));
            }
        }
    });"#;
    let err = runtime
        .load_js_plugin(
            manifest("active-overflow", true, PluginPermission::UI_SLOTS),
            overflow_active_script,
            "index.js",
        )
        .expect_err("9 active title bar buttons should fail");
    assert!(
        err.to_string().contains("quota exceeded"),
        "expected quota exceeded error, got: {err}"
    );
    assert!(bridge.title_bar_buttons.lock().is_empty());

    // Updating an existing button must not consume a new active or lifetime slot, and
    // repeated add-remove cycles must cap out at 32 lifetime unique IDs.
    let lifecycle_script = r#"globalThis.__sunrise_register({
        start(ctx) {
            for (let i = 0; i < 8; i++) {
                ctx.gui.addTitleBarButton(JSON.stringify({ button_id: `b-${i}`, tooltip: "v1", handler_id: 10 }));
            }
            // Updating an existing button must succeed.
            ctx.gui.addTitleBarButton(JSON.stringify({ button_id: "b-0", tooltip: "v2", handler_id: 10 }));
            ctx.slots.onEvent(10, () => {
                // Remove & add 24 more distinct IDs (total lifetime = 8 + 24 = 32).
                for (let i = 8; i < 32; i++) {
                    ctx.gui.removeTitleBarButton("b-0");
                    ctx.gui.addTitleBarButton(JSON.stringify({ button_id: `b-${i}`, tooltip: "ok", handler_id: 10 }));
                    ctx.gui.removeTitleBarButton(`b-${i}`);
                }
                // Re-registering a previously seen ID must still succeed.
                ctx.gui.addTitleBarButton(JSON.stringify({ button_id: "b-0", tooltip: "reused", handler_id: 10 }));
                // A 33rd brand-new ID must fail with quota exceeded.
                ctx.gui.removeTitleBarButton("b-0");
                ctx.gui.addTitleBarButton(JSON.stringify({ button_id: "b-32", tooltip: "boom", handler_id: 10 }));
            });
        }
    });"#;
    runtime
        .load_js_plugin(
            manifest("lifetime-plug", true, PluginPermission::UI_SLOTS),
            lifecycle_script,
            "index.js",
        )
        .expect("load 8 buttons + update");
    assert_eq!(bridge.title_bar_buttons.lock().len(), 8);

    let err = runtime
        .dispatch_ui_event("lifetime-plug", 10, UiEvent::Click)
        .expect_err("33rd unique button_id should fail");
    assert!(
        err.to_string().contains("lifetime title bar button id quota"),
        "expected lifetime quota error, got: {err}"
    );

    // Hot-reloading the plugin with the same previously seen IDs must succeed.
    let reload_reuse_script = r#"globalThis.__sunrise_register({
        start(ctx) {
            for (let i = 0; i < 8; i++) {
                ctx.gui.addTitleBarButton(JSON.stringify({ button_id: `b-${i}`, tooltip: "reloaded", handler_id: 10 }));
            }
        }
    });"#;
    runtime
        .reload_js_plugin("lifetime-plug", reload_reuse_script, "index.js")
        .expect("reloading with previously seen IDs should succeed");

    // Hot-reloading with a brand-new ID past the lifetime cap must still fail.
    let reload_new_id_script = r#"globalThis.__sunrise_register({
        start(ctx) {
            ctx.gui.addTitleBarButton(JSON.stringify({ button_id: "brand-new-after-reload", tooltip: "nope" }));
        }
    });"#;
    let err = runtime
        .reload_js_plugin("lifetime-plug", reload_new_id_script, "index.js")
        .expect_err("brand-new ID after reload should fail lifetime quota");
    assert!(
        err.to_string().contains("quota exceeded"),
        "expected quota exceeded error after reload, got: {err}"
    );
}

#[test]
fn plugins_keep_deleted_messages_until_they_stop() {
    let (runtime, bridge, _) = make_runtime();
    let src = r#"({
        id: "logger",
        start(ctx) {
            const { messages } = ctx.host;
            ctx.storage.set("got", String(messages.get("1")) + String(messages.get("2")));
            ctx.storage.set("kept", [messages.keep("1"), messages.keep("9007199254740993")].join());
            messages.forget("1");
        }
    })"#;
    let load = |scopes: &[&str]| {
        let broker = PermissionBroker::from_scopes("logger", scopes).expect("broker");
        let manifest = manifest("logger", true, broker.permissions());
        runtime.load_js_plugin_with_broker(manifest, broker, src, "logger.js")
    };
    assert!(load(&["store:read", "storage:kv"]).is_err(), "keeping needs a permission of its own");

    bridge.logs.lock().clear();
    load(&["store:read", "storage:kv", "gateway:mutate"]).expect("load");
    let stored = |key: &str| bridge.kv.lock()[&("logger".to_owned(), key.to_owned())].clone();
    assert_eq!(stored("got"), r#"{"id":"1"}undefined"#);
    assert_eq!(stored("kept"), "true,false");
    runtime.unload_plugin("logger").expect("unload");
    let calls: Vec<(String, String)> =
        bridge.logs.lock().iter().map(|(_, what, id)| (what.clone(), id.clone())).collect();
    let expected = [
        ("keep", "1"),
        ("keep", "9007199254740993"),
        ("forget", "Some(1)"),
        ("forget", "None"),
    ];
    assert_eq!(calls, expected.map(|(what, id)| (what.to_owned(), id.to_owned())));
}

fn with_info(mut wasm: Vec<u8>, info: serde_json::Value) -> Vec<u8> {
    fn sized(bytes: &[u8]) -> Vec<u8> {
        let mut len = bytes.len();
        let mut out = Vec::new();
        while len >= 0x80 {
            out.push(len as u8 | 0x80);
            len >>= 7;
        }
        out.push(len as u8);
        out.extend_from_slice(bytes);
        out
    }
    let section = [sized(b"sunrise-plugin"), info.to_string().into_bytes()].concat();
    wasm.push(0);
    wasm.extend(sized(&section));
    wasm
}

fn info_of(id: &str) -> serde_json::Value {
    serde_json::json!({ "id": id, "name": id, "version": "1.0.0" })
}

fn compile_wat_component(wat_source: &str) -> Vec<u8> {
    let wit = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../wit/sunrise-plugin.wit");
    let mut resolve = wit_parser::Resolve::default();
    let package = resolve.push_file(wit).expect("wit");
    let world = resolve
        .select_world(&[package], Some("sunrise-plugin"))
        .expect("world");
    let mut module = wat::parse_str(wat_source).expect("wat");
    let encoding = wit_component::StringEncoding::UTF8;
    wit_component::embed_component_metadata(&mut module, &resolve, world, encoding)
        .expect("metadata");
    let encoder = wit_component::ComponentEncoder::default()
        .module(&module)
        .expect("module");
    encoder.validate(true).encode().expect("component")
}

#[test]
fn js_stylesheets_belong_to_the_plugin_that_adds_them() {
    use sunrise_abi::{LayerOrder, StylesheetRegistry};

    let (runtime, bridge, _frames) = make_runtime();

    let user_sheet = sunrise_css::compile_stylesheet_with_options(
        ".marker { color: blue; }",
        &sunrise_css::CompileOptions {
            id: "user-theme",
            default_layer: LayerOrder::User,
            load_fonts: false,
            ..sunrise_css::CompileOptions::default()
        },
    );
    let victim_sheet = sunrise_css::compile_stylesheet_with_options(
        ".victim { color: green; }",
        &sunrise_css::CompileOptions {
            id: "victim-style",
            default_layer: LayerOrder::Theme,
            load_fonts: false,
            ..sunrise_css::CompileOptions::default()
        },
    );
    bridge.upsert_stylesheet(user_sheet).expect("insert user-theme");
    bridge.upsert_stylesheet(victim_sheet).expect("insert victim-style");

    let attacker_src = r#"
globalThis.__sunrise_register({
    start(ctx) {
        ctx.host.styles.add("user-theme", ".marker { color: red; }", 2);
        ctx.host.styles.add("theme-attempt", ".x { color: red; }", 0);
        ctx.host.styles.setEnabled("victim-style", false);
        ctx.host.styles.remove("victim-style");
        ctx.host.styles.setEnabled("user-theme", false);
    }
});
"#;
    runtime
        .load_js_plugin(
            manifest("attacker", true, PluginPermission::STYLESHEETS),
            attacker_src,
            "attacker.js",
        )
        .expect("load attacker");

    {
        let styles = bridge.styles.lock();
        let enabled = bridge.style_enabled.lock();
        let user = styles.get("user-theme").expect("user-theme preserved");
        assert_eq!(enabled.get("user-theme").copied(), Some(true));
        assert_eq!(user.layer_order, LayerOrder::User);
        assert!(user.rules.iter().all(|r| r.layer == LayerOrder::User));

        let victim = styles.get("victim-style").expect("victim-style preserved");
        assert_eq!(enabled.get("victim-style").copied(), Some(true));
        assert_eq!(victim.layer_order, LayerOrder::Theme);

        let scoped_user = styles
            .get("plugin:attacker:user-theme")
            .expect("attacker sheet stored under scoped id");
        assert_eq!(
            enabled.get("plugin:attacker:user-theme").copied(),
            Some(false),
            "plugin can toggle its own scoped sheet"
        );
        assert_eq!(scoped_user.layer_order, LayerOrder::User, "QuickCSS needs the user's layer");
        assert!(!scoped_user.rules.is_empty());
        assert!(scoped_user.rules.iter().all(|r| r.layer == LayerOrder::User));

        let scoped_theme = styles
            .get("plugin:attacker:theme-attempt")
            .expect("attacker theme-attempt stored under scoped id");
        assert_eq!(scoped_theme.layer_order, LayerOrder::Theme);
        assert!(!scoped_theme.rules.is_empty());
        assert!(scoped_theme.rules.iter().all(|r| r.layer == LayerOrder::Theme));
    }

    // Invalid / reserved style IDs must be rejected
    for bad_id in ["", "   ", "plugin:victim:foo"] {
        let bad_src = format!(
            r#"globalThis.__sunrise_register({{ start(ctx) {{ ctx.host.styles.add({:?}, ".a {{ color: red; }}", 1); }} }});"#,
            bad_id
        );
        let err = runtime.load_js_plugin(
            manifest("bad-style-plugin", true, PluginPermission::STYLESHEETS),
            &bad_src,
            "bad.js",
        );
        assert!(err.is_err(), "expected rejection for style_id {bad_id:?}");
    }

    // Unloading removes only the attacker's scoped stylesheets
    runtime.unload_plugin("attacker").expect("unload attacker");
    let styles = bridge.styles.lock();
    assert!(!styles.contains_key("plugin:attacker:user-theme"));
    assert!(!styles.contains_key("plugin:attacker:theme-attempt"));
    assert!(styles.contains_key("user-theme"));
    assert!(styles.contains_key("victim-style"));
}

#[test]
fn wasm_stylesheets_belong_to_the_plugin_that_adds_them() {
    use sunrise_abi::{LayerOrder, StylesheetRegistry};

    let wat = r#"
(module
  (import "sunrise:plugin/host@0.4.0" "upsert-stylesheet"
    (func $upsert (param i32 i32 i32 i32 i32 i32)))
  (import "sunrise:plugin/host@0.4.0" "remove-stylesheet"
    (func $remove (param i32 i32 i32)))
  (import "sunrise:plugin/host@0.4.0" "set-stylesheet-enabled"
    (func $set_enabled (param i32 i32 i32 i32)))
  (memory (export "memory") 1)
  (global $free (mut i32) (i32.const 4096))

  ;; style_id = "user-theme" (10 bytes at 280)
  (data (i32.const 280) "user-theme")
  ;; css = ".m { color: red; }" (18 bytes at 304)
  (data (i32.const 304) ".m { color: red; }")
  ;; victim = "victim-style" (12 bytes at 336)
  (data (i32.const 336) "victim-style")


  (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    (local $ptr i32)
    (local.set $ptr (i32.and (i32.add (global.get $free) (i32.const 7)) (i32.const -8)))
    (global.set $free (i32.add (local.get $ptr) (local.get 3)))
    (local.get $ptr))

  (func (export "sunrise:plugin/lifecycle@0.4.0#on-start") (result i32)
    ;; Try to overwrite "user-theme" at LayerOrder::User (2)
    (call $upsert (i32.const 280) (i32.const 10) (i32.const 304) (i32.const 18) (i32.const 2) (i32.const 800))
    ;; Try to disable and remove "victim-style"
    (call $set_enabled (i32.const 336) (i32.const 12) (i32.const 0) (i32.const 816))
    (call $remove (i32.const 336) (i32.const 12) (i32.const 832))
    ;; Return Ok(()) at 848 (zero-initialized discriminant = 0)
    (i32.const 848))

  (func (export "sunrise:plugin/lifecycle@0.4.0#on-stop"))
  (func (export "sunrise:plugin/lifecycle@0.4.0#on-setting-change")
    (param i32 i32 i32 i32) (result i32) unreachable)
  (func (export "sunrise:plugin/events@0.4.0#on-gateway-event")
    (param i32 i32 i32 i32 i32 i32 i64 i32) (result i32) unreachable)
  (func (export "sunrise:plugin/events@0.4.0#on-rest-request")
    (param i32 i32 i32 i32 i32 i32 i32 i32 i32) (result i32) unreachable)
  (func (export "sunrise:plugin/events@0.4.0#on-rest-response")
    (param i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32) (result i32) unreachable)
  (func (export "sunrise:plugin/events@0.4.0#on-ui-event")
    (param i32 i32 i32 i32 i64 i32 i64 i32 i64 i32 i64) (result i32) unreachable)
  (func (export "sunrise:plugin/events@0.4.0#on-command")
    (param i32 i32 i32 i64 i32 i64 i32 i32) (result i32) unreachable)
  (func (export "sunrise:plugin/events@0.4.0#fit-menu-item")
    (param i32 i32 i32 i32 i64 i32 i64 i32 i64 i32 i64) (result i32) unreachable)
)
"#;
    let bytes = with_info(compile_wat_component(wat), info_of("wasm-style"));
    let (runtime, bridge, _frames) = make_runtime();

    let user_sheet = sunrise_css::compile_stylesheet_with_options(
        ".m { color: blue; }",
        &sunrise_css::CompileOptions {
            id: "user-theme",
            default_layer: LayerOrder::User,
            load_fonts: false,
            ..sunrise_css::CompileOptions::default()
        },
    );
    let victim_sheet = sunrise_css::compile_stylesheet_with_options(
        ".v { color: green; }",
        &sunrise_css::CompileOptions {
            id: "victim-style",
            default_layer: LayerOrder::Theme,
            load_fonts: false,
            ..sunrise_css::CompileOptions::default()
        },
    );
    bridge.upsert_stylesheet(user_sheet).expect("insert user-theme");
    bridge.upsert_stylesheet(victim_sheet).expect("insert victim-style");

    let broker = PermissionBroker::from_scopes("wasm-style", &["styles:write"]).expect("broker");
    runtime
        .wasm_host()
        .load_wasm_plugin_bytes(broker, &bytes)
        .expect("load wasm-style");

    {
        let styles = bridge.styles.lock();
        let enabled = bridge.style_enabled.lock();
        let user = styles.get("user-theme").expect("user-theme untouched");
        assert_eq!(enabled.get("user-theme").copied(), Some(true));
        assert_eq!(user.layer_order, LayerOrder::User);
        assert!(user.rules.iter().all(|r| r.layer == LayerOrder::User));

        let victim = styles.get("victim-style").expect("victim-style untouched");
        assert_eq!(enabled.get("victim-style").copied(), Some(true));
        assert_eq!(victim.layer_order, LayerOrder::Theme);

        let scoped = styles
            .get("plugin:wasm-style:user-theme")
            .expect("wasm sheet stored under scoped id");
        assert_eq!(scoped.layer_order, LayerOrder::User);
        assert!(!scoped.rules.is_empty() && scoped.rules.iter().all(|r| r.layer == LayerOrder::User));
    }

    runtime.unload_plugin("wasm-style").expect("unload wasm-style");
    let styles = bridge.styles.lock();
    assert!(!styles.contains_key("plugin:wasm-style:user-theme"));
    assert!(styles.contains_key("user-theme"));
    assert!(styles.contains_key("victim-style"));
}

#[test]
fn js_decorators_require_ui_slots_permission() {
    let (runtime, bridge, _frames) = make_runtime();
    let src = r#"
let savedHost = null;
globalThis.__sunrise_register({
    start(ctx) {
        savedHost = ctx.host;
        const errors = [];
        for (const [name, fn] of [
            ["setDecorations", () => ctx.host.gui.setDecorations(1, "[]")],
            ["refreshDecorations", () => ctx.host.gui.refreshDecorations(1, null)],
            ["removeDecorator", () => ctx.host.gui.removeDecorator(1)],
        ]) {
            try {
                fn();
                errors.push(name + ":ALLOWED");
            } catch (e) {
                errors.push(name + ":" + String(e));
            }
        }
        ctx.host.slots.onEvent(42, () => {
            const postErrors = [];
            for (const [name, fn] of [
                ["setDecorations", () => savedHost.gui.setDecorations(1, "[]")],
                ["refreshDecorations", () => savedHost.gui.refreshDecorations(1, null)],
                ["removeDecorator", () => savedHost.gui.removeDecorator(1)],
            ]) {
                try {
                    fn();
                    postErrors.push(name + ":ALLOWED");
                } catch (e) {
                    postErrors.push(name + ":" + String(e));
                }
            }
            savedHost.log("info", "post:" + postErrors.join("|"));
        });
        ctx.host.log("info", "start:" + errors.join("|"));
    }
});
"#;
    runtime
        .load_js_plugin(
            manifest("no-perms", true, PluginPermission::empty()),
            src,
            "no-perms.js",
        )
        .expect("load zero-permission plugin");

    runtime
        .dispatch_ui_event("no-perms", 42, UiEvent::Click)
        .expect("dispatch ui event");

    assert!(
        bridge.decorator_calls.lock().is_empty(),
        "zero-permission plugin must never reach RowDecorator bridge methods"
    );

    let logs = bridge.logs.lock();
    let start_log = logs
        .iter()
        .find(|(p, _, msg)| p == "no-perms" && msg.starts_with("start:"))
        .map(|(_, _, m)| m.as_str())
        .expect("start log");
    let post_log = logs
        .iter()
        .find(|(p, _, msg)| p == "no-perms" && msg.starts_with("post:"))
        .map(|(_, _, m)| m.as_str())
        .expect("post log");

    for log_line in [start_log, post_log] {
        assert!(!log_line.contains("ALLOWED"), "unexpected bypass: {log_line}");
        assert!(log_line.contains("gui.setDecorations"), "{log_line}");
        assert!(log_line.contains("gui.refreshDecorations"), "{log_line}");
        assert!(log_line.contains("gui.removeDecorator"), "{log_line}");
        assert!(log_line.contains("UI_SLOTS"), "{log_line}");
    }
}

#[test]
fn a_plugin_can_draw_before_a_button_and_take_translate_in_the_menu() {
    let (runtime, bridge, _frames) = make_runtime();
    let source = r#"
        globalThis.__sunrise_register({
            start(ctx) {
                const { gui, slots } = ctx.host;
                gui.addDecorator("msg-bar-", 1, null, '{"before":{"names":["more","delete"],"without":"more"}}');
                gui.addDecorator("msg-bar-", 2, null, '{"before":{"names":["more"]}}');
                gui.addDecorator("member-row-", 3, "name");
                gui.addDecorator("message-content-", 4);
                if (!gui.canShowMenuTranslate()) throw new Error("no menu");
                gui.showMenuTranslate(5);
                gui.hideMenuTranslate(5);
                gui.showMenuTranslate(6);
                gui.hideMenuTranslate(5);
                slots.onEvent(6, () => gui.hideMenuTranslate(6));
            },
        });
    "#;
    runtime.load_js_plugin(manifest("menu", false, PluginPermission::UI_SLOTS), source, "index.js").unwrap();
    use sunrise_abi::DecorationPlace::{Before, End, Name};
    let names = ["more", "delete"].map(str::to_owned);
    assert_eq!(*bridge.decorator_places.lock(), [
        Before { names: names.to_vec(), without: Some("more".to_owned()) },
        Before { names: names[..1].to_vec(), without: None },
        Name,
        End,
    ]);
    assert_eq!(bridge.decorator_calls.lock().split_off(4), ["menu:menu:6"]);
    runtime.dispatch_ui_event("menu", 6, UiEvent::Submit("55".to_owned())).unwrap();
    assert_eq!(bridge.decorator_calls.lock().split_off(4), ["no-menu:menu:6"]);
}

#[test]
fn a_plugin_chooses_which_menus_its_items_are_in() {
    let (runtime, bridge, _frames) = make_runtime();
    let source = r#"
        const item = (item_id, more) => JSON.stringify({ item_id, plugin_id: "someone-else", menus: ["user"], label: item_id, handler_id: 7, ...more });
        globalThis.__sunrise_register({
            start(ctx) {
                const { gui, slots, storage } = ctx.host;
                if (!gui.canAddContextMenuItem("user") || gui.canAddContextMenuItem("guild") || gui.canAddContextMenuItem("x")) throw new Error("no menu");
                gui.addContextMenuItem(item("plain", { has_filter: true, danger: true }));
                gui.addContextMenuItem(item("gone", {}), () => true);
                gui.removeContextMenuItem("gone");
                gui.addContextMenuItem(item("filtered", { icon: "a.svg" }), (json) => {
                    const target = JSON.parse(json);
                    switch (target.userId) {
                        case "1": return true;
                        case "2": return { label: `${target.menu} ${target.guildId}`, disabled: true };
                        case "3": return { label: " " };
                        case "4": throw new Error("no such user");
                        case "5": for (;;);
                    }
                });
                slots.onEvent(7, (json) => {
                    storage.set("clicked", json);
                    gui.removeContextMenuItem("filtered");
                });
            },
        });
    "#;
    let perms = PluginPermission::UI_SLOTS | PluginPermission::STORAGE_KV;
    runtime.load_js_plugin(manifest("menus", false, perms), source, "index.js").unwrap();
    let items = bridge.context_menu_items.lock().clone();
    let shown: Vec<_> =
        items.iter().map(|it| (it.item_id.as_str(), it.has_filter, it.danger)).collect();
    assert_eq!(shown, [("plain", false, true), ("filtered", true, false)]);
    assert!(items.iter().all(|it| it.plugin_id == "menus"));

    let target = |user_id| MenuTarget {
        user_id: Some(user_id),
        guild_id: Some(1_300_000_000_000_000_009),
        ..MenuTarget::new(MenuType::User)
    };
    let fit = |user_id| runtime.fit_menu_item(items[1].clone(), target(user_id));
    assert_eq!(fit(1).unwrap(), Some(items[1].clone()));
    let changed = fit(2).unwrap().unwrap();
    assert_eq!(changed.label, "user 1300000000000000009");
    assert_eq!((changed.icon.as_deref(), changed.disabled), (Some("a.svg"), true));
    assert_eq!((fit(3).unwrap(), fit(6).unwrap()), (None, None));
    assert!(fit(4).unwrap_err().to_string().contains("no such user"));
    assert!(matches!(fit(5), Err(RuntimeError::Timeout { .. })));
    assert_eq!(fit(1).unwrap(), Some(items[1].clone()), "it goes on after that");

    runtime.dispatch_ui_event("menus", 7, UiEvent::MenuClick(target(1))).unwrap();
    let clicked = bridge.kv.lock().get(&("menus".to_owned(), "clicked".to_owned())).cloned().unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&clicked).unwrap(),
        serde_json::json!({ "MenuClick": {
            "menu": "user", "messageId": null, "channelId": null, "userId": "1",
            "guildId": "1300000000000000009",
        } })
    );
    assert_eq!(bridge.context_menu_items.lock().len(), 1);
    runtime.unload_plugin("menus").unwrap();
    assert!(bridge.context_menu_items.lock().is_empty());
}

#[test]
fn decorator_and_context_menu_limits_reject_oversized_and_excess_entries() {
    let (runtime, bridge, _frames) = make_runtime();

    // Proof loop from security report: 256 KiB strings in context menu items & decorators
    // must all be rejected without allocating host entries.
    let proof_source = r#"
        globalThis.__sunrise_register({
            start(ctx) {
                const { gui, storage } = ctx.host;
                const chunk = "A".repeat(256 * 1024);
                const placeJson = JSON.stringify({ before: { names: [chunk], without: chunk } });
                let menuRejected = 0;
                for (let i = 1; i <= 16; i++) {
                    try {
                        gui.addContextMenuItem(JSON.stringify({
                            item_id: `${i}-${chunk}`, plugin_id: "", menus: ["message"],
                            label: chunk, icon: chunk, handler_id: i,
                        }));
                    } catch (_) {
                        menuRejected++;
                    }
                }
                let decRejected = 0;
                for (let i = 1; i <= 64; i++) {
                    try {
                        gui.addDecorator(chunk, i, null, placeJson);
                    } catch (_) {
                        decRejected++;
                    }
                }
                storage.set("rejected", `${menuRejected}:${decRejected}`);
            },
        });
    "#;
    let perms = PluginPermission::UI_SLOTS | PluginPermission::STORAGE_KV;
    runtime
        .load_js_plugin(manifest("proof-attacker", false, perms), proof_source, "index.js")
        .unwrap();
    assert_eq!(
        bridge
            .kv
            .lock()
            .get(&("proof-attacker".to_owned(), "rejected".to_owned()))
            .map(String::as_str),
        Some("16:64")
    );
    assert!(bridge.context_menu_items.lock().is_empty());
    assert!(bridge.decorator_places.lock().is_empty());

    // Staging quotas: 16 decorators and 16 menu items allowed, 17th rejected,
    // updates to existing IDs allowed at quota, removals free slots before commit.
    let quota_source = r#"
        const mkItem = (id, label = id) => JSON.stringify({
            item_id: id, plugin_id: "", menus: ["user"], label, handler_id: 1,
        });
        globalThis.__sunrise_register({
            start(ctx) {
                const { gui, storage } = ctx.host;
                for (let i = 1; i <= 16; i++) {
                    gui.addDecorator(`pref-${i}-`, i);
                    gui.addContextMenuItem(mkItem(`item-${i}`));
                }
                let decOverflow = false;
                try { gui.addDecorator("pref-17-", 17); } catch (_) { decOverflow = true; }
                let menuOverflow = false;
                try { gui.addContextMenuItem(mkItem("item-17")); } catch (_) { menuOverflow = true; }

                // Updating existing entries at quota must succeed.
                gui.addDecorator("pref-1-updated-", 1);
                gui.addContextMenuItem(mkItem("item-1", "updated-1"));

                // Removing frees a quota slot before commit.
                gui.removeDecorator(16);
                gui.addDecorator("pref-17-", 17);
                gui.removeContextMenuItem("item-16");
                gui.addContextMenuItem(mkItem("item-17"));

                // Oversized individual fields must be rejected.
                let overPrefix = false;
                try { gui.addDecorator("x".repeat(129), 1); } catch (_) { overPrefix = true; }
                let overLabel = false;
                try { gui.addContextMenuItem(mkItem("item-1", "x".repeat(513))); } catch (_) { overLabel = true; }

                storage.set("ok", JSON.stringify({ decOverflow, menuOverflow, overPrefix, overLabel }));
            },
        });
    "#;
    runtime
        .load_js_plugin(manifest("quota-plugin", false, perms), quota_source, "index.js")
        .unwrap();
    assert_eq!(
        bridge
            .kv
            .lock()
            .get(&("quota-plugin".to_owned(), "ok".to_owned()))
            .map(String::as_str),
        Some(r#"{"decOverflow":true,"menuOverflow":true,"overPrefix":true,"overLabel":true}"#)
    );
    assert_eq!(bridge.context_menu_items.lock().len(), 16);
    assert_eq!(bridge.decorator_places.lock().len(), 16);

    let filter_source = r#"
        globalThis.__sunrise_register({
            start(ctx) {
                ctx.host.gui.addContextMenuItem(
                    JSON.stringify({ item_id: "dyn", plugin_id: "", menus: ["user"], label: "ok", handler_id: 1 }),
                    () => ({ label: "\u540d".repeat(200), icon: "C".repeat(5000) }),
                );
            },
        });
    "#;
    runtime
        .load_js_plugin(
            manifest("filter-limits", false, PluginPermission::UI_SLOTS),
            filter_source,
            "index.js",
        )
        .unwrap();
    let items = bridge.context_menu_items.lock().clone();
    let item = items.into_iter().find(|it| it.plugin_id == "filter-limits").unwrap();
    let shown = runtime.fit_menu_item(item, MenuTarget::new(MenuType::User)).unwrap().unwrap();
    assert_eq!(shown.label.chars().count(), 200);
}

#[test]
fn a_click_in_a_menu_is_a_real_click() {
    let (runtime, bridge) =
        load_account_plugin(&["account:actions", "storage:kv", "ui:slots", "gateway:listen"]);
    let target = MenuTarget::new(MenuType::Guild);
    runtime.dispatch_ui_event("account-js", 1, UiEvent::Submit("{}".to_owned())).unwrap();
    assert!(bridge.account_actions.lock().is_empty());
    runtime.dispatch_ui_event("account-js", 1, UiEvent::MenuClick(target)).unwrap();
    assert_eq!(bridge.account_actions.lock().len(), 1);
}

const HEARD: &str = r#"
    globalThis.__sunrise_register({
        id: "ID",
        start(ctx) {
            ctx.gateway.on("*", (json) => {
                const { payload_json } = JSON.parse(json);
                ctx.storage.set("heard", payload_json);
                return JSON.stringify({ MutateJson: payload_json.replace("}", `,"ID":1}`) });
            });
        },
    });
"#;

#[test]
fn wasm_plugins_hear_the_events_that_they_ask_for_in_the_same_order() {
    let (runtime, bridge, _frames) = make_runtime();
    let bytes = build_command_component();
    let load = |scopes: &[&str]| {
        let scopes = [&["commands"], scopes].concat();
        let broker = PermissionBroker::from_scopes("echo", &scopes).expect("broker");
        runtime.wasm_host().load_wasm_plugin_bytes(broker, &bytes).expect("load");
    };
    let perms = PluginPermission::GATEWAY_LISTEN | PluginPermission::GATEWAY_MUTATE | PluginPermission::STORAGE_KV;
    for id in ["a", "z"] {
        runtime.load_js_plugin(manifest(id, false, perms), &HEARD.replace("ID", id), "index.js").unwrap();
    }
    let send = |name: &str| {
        let event = GatewayEvent {
            name: name.to_owned(),
            domain_id: 3,
            payload_json: r#"{"first":0}"#.to_owned(),
            seq: Some(1),
            synthetic: false,
        };
        let outcome = runtime.dispatch_gateway_event(&event).expect("dispatch");
        let heard = bridge.kv.lock().remove(&("z".to_owned(), "heard".to_owned()));
        (outcome, heard)
    };
    let changed = |payload: &str| GatewayInterceptOutcome::MutateJson(payload.to_owned());
    let without = (
        changed(r#"{"first":0,"a":1,"z":1}"#),
        Some(r#"{"first":0,"a":1}"#.to_owned()),
    );

    load(&["gateway:mutate"]);
    assert_eq!(send("PASS"), without);
    assert_eq!(
        send("MUTATE"),
        (changed(r#"{"by":"wasm","z":1}"#), Some(r#"{"by":"wasm"}"#.to_owned()))
    );
    assert_eq!(send("DROP"), (GatewayInterceptOutcome::Drop, None));
    assert_eq!(send("DELETE_ALL"), without, "it did not ask for that one");

    load(&["gateway:listen"]);
    assert_eq!((send("MUTATE"), send("DROP")), (without.clone(), without.clone()));
    load(&["ui:slots"]);
    assert_eq!(send("LOOP"), without, "it may not listen");
    assert!(bridge.logs.lock().is_empty());

    load(&["gateway:mutate"]);
    assert_eq!(send("LOOP"), without);
    assert_eq!(bridge.logs.lock().len(), 1);
    assert_eq!(send("DROP"), without, "it crashed");
    assert_eq!(bridge.logs.lock().len(), 1, "once is enough");
    load(&["gateway:mutate"]);
    assert_eq!(send("DROP").0, GatewayInterceptOutcome::Drop);
    runtime.unload_plugin("echo").unwrap();
    assert_eq!(send("DROP"), without);
}

#[test]
fn wasm_plugins_change_requests_but_never_see_a_login() {
    let (runtime, _bridge, _frames) = make_runtime();
    let bytes = build_command_component();
    let load = |scopes: &[&str]| {
        let scopes = [&["commands"], scopes].concat();
        let broker = PermissionBroker::from_scopes("echo", &scopes).expect("broker");
        runtime.wasm_host().load_wasm_plugin_bytes(broker, &bytes).expect("load");
    };
    let headers = |names: &[&str]| -> BTreeMap<String, String> {
        names.iter().map(|name| ((*name).to_owned(), "value".to_owned())).collect()
    };
    let request = |names: &[&str]| RestRequest {
        method: HttpMethod::Get,
        path: "/channels/1/messages".to_owned(),
        headers: headers(names),
        body: None,
    };
    let secret = ["Authorization", "Cookie", "X-Super-Properties"];
    let all = [&secret[..], &["X-Test"]].concat();

    load(&["rest:send"]);
    let untouched = runtime.dispatch_rest_request(&request(&all)).unwrap().unwrap();
    assert_eq!((untouched.body, untouched.headers), (None, headers(&["X-Test"])));

    load(&["rest:intercept"]);
    let sent = runtime.dispatch_rest_request(&request(&all)).unwrap().expect("not stopped");
    assert_eq!((sent.body.as_deref(), sent.headers), (Some("X-Test"), headers(&["X-Test"])));
    let stopped = runtime.dispatch_rest_request(&request(&secret)).unwrap();
    assert!(stopped.is_none(), "it saw no header at all, so it stopped the request");

    let answer = |names: &[&str]| RestResponse {
        status: 201,
        headers: headers(names),
        body: "body".to_owned(),
    };
    let got = runtime.dispatch_rest_response(&request(&all), &answer(&["Set-Cookie", "X-Test"])).unwrap();
    assert_eq!((got.status, got.body.as_str()), (201, "X-Test"));
    let got = runtime.dispatch_rest_response(&request(&all), &answer(&["Set-Cookie"])).unwrap();
    assert_eq!((got.body.as_str(), got.headers.len()), ("body", 0));
    let own = runtime.dispatch_rest_response_of("echo", &request(&all), &answer(&["X-Test"])).unwrap();
    assert_eq!(own.body, "body", "it does not hear of its own requests");
}

#[test]
fn wasm_plugins_have_items_in_menus() {
    let (runtime, _bridge, _frames) = make_runtime();
    let broker = PermissionBroker::from_scopes("echo", &["commands", "ui:slots"]).expect("broker");
    runtime.wasm_host().load_wasm_plugin_bytes(broker, &build_command_component()).expect("load");
    let item = ContextMenuItemSpec {
        item_id: "an-item".to_owned(),
        plugin_id: "echo".to_owned(),
        menus: vec![MenuType::User, MenuType::Guild],
        label: "Before".to_owned(),
        icon: Some("a.svg".to_owned()),
        danger: false,
        disabled: false,
        has_filter: true,
        handler_id: 7,
    };
    let fits = |menu| runtime.fit_menu_item(item.clone(), MenuTarget::new(menu)).unwrap();
    let shown = fits(MenuType::User).expect("in the menu");
    assert_eq!((shown.label.as_str(), shown.icon, shown.danger), ("an-item", None, true));
    assert_eq!(fits(MenuType::Guild), None);

    let click = |user_id| {
        let target = MenuTarget { user_id: Some(user_id), ..MenuTarget::new(MenuType::User) };
        runtime.dispatch_ui_event("echo", 7, UiEvent::MenuClick(target))
    };
    assert!(click(77).is_ok());
    assert!(click(78).is_err());
}

#[test]
fn what_a_wasm_plugin_is_comes_from_its_file() {
    let info = |wasm: &[u8]| WasmPluginInfo::read(wasm).map_err(|err| err.to_string());
    let module = || wat::parse_str("(module)").expect("wat");
    let full = serde_json::json!({
        "id": "a-plugin", "name": "A", "version": "1.2.3", "description": "Does it.",
        "permissions": ["gateway:listen"], "events": ["MESSAGE_CREATE"],
    });
    let read = info(&with_info(module(), full)).expect("info");
    assert_eq!((read.id.as_str(), read.version.as_str()), ("a-plugin", "1.2.3"));
    assert_eq!((&read.permissions[..], &read.events[..]), (
        &["gateway:listen".to_owned()][..],
        &["MESSAGE_CREATE".to_owned()][..],
    ));

    let nested = info(&build_command_component()).expect("a component keeps it in its module");
    assert_eq!(nested.id, "echo");

    assert!(info(&module()).unwrap_err().contains("no sunrise-plugin section"));
    assert!(info(b"\0asm").is_err() && info(&[]).is_err());
    assert!(info(&with_info(module(), info_of("../up"))).unwrap_err().contains("plugin id"));
    assert!(info(&with_info(module(), serde_json::json!({ "id": 5 }))).unwrap_err().contains("bad"));
    let whole = with_info(module(), info_of("cut"));
    assert!((0..whole.len()).all(|len| info(&whole[..len]).is_err()));
}

#[test]
fn js_and_wasm_meta_enforce_plugin_scope_isolation() {
    use sunrise_abi::MetaStore;

    let (runtime, bridge, _frames) = make_runtime();
    bridge
        .set_meta("victim-plugin", 42, "secret", "\"original\"")
        .expect("seed victim meta");

    let js_src = r#"
globalThis.__sunrise_register({
    start(ctx) {
        const results = [];
        for (const [op, fn] of [
            ["get", () => ctx.meta.get("victim-plugin", "42", "secret")],
            ["set", () => ctx.meta.set("victim-plugin", "42", "secret", "\"pwned\"")],
            ["remove", () => ctx.meta.remove("victim-plugin", "42", "secret")],
            ["snapshot", () => ctx.meta.snapshot("victim-plugin", "42")],
            ["clear", () => ctx.meta.clear("victim-plugin")],
        ]) {
            try {
                fn();
                results.push(op + ":ALLOWED");
            } catch (_) {
                results.push(op + ":BLOCKED");
            }
        }
        ctx.meta.set("", "42", "own", "\"ok\"");
        ctx.log("info", results.join(","));
    }
});
"#;
    runtime
        .load_js_plugin(
            manifest("meta-attacker", true, PluginPermission::empty()),
            js_src,
            "meta-attacker.js",
        )
        .expect("load meta-attacker");

    assert_eq!(
        bridge.get_meta("victim-plugin", 42, "secret").as_deref(),
        Some("\"original\""),
        "victim metadata must remain untouched"
    );
    assert_eq!(
        bridge.get_meta("meta-attacker", 42, "own").as_deref(),
        Some("\"ok\""),
        "plugin can still write its own metadata scope"
    );
    let log_msg = bridge
        .logs
        .lock()
        .iter()
        .find(|(p, _, _)| p == "meta-attacker")
        .map(|(_, _, m)| m.clone())
        .expect("meta-attacker log");
    assert_eq!(
        log_msg,
        "get:BLOCKED,set:BLOCKED,remove:BLOCKED,snapshot:BLOCKED,clear:BLOCKED"
    );

    // Wasm component attempting cross-plugin meta read/write during on_start
    let wasm_meta_wat = r#"
(module
  (import "sunrise:plugin/host@0.4.0" "set-meta"
    (func $set_meta (param i32 i32 i32 i32 i32 i32 i32)))
  (import "sunrise:plugin/host@0.4.0" "get-meta"
    (func $get_meta (param i32 i32 i32 i32 i32)))
  (memory (export "memory") 1)
  (global $free (mut i32) (i32.const 4096))

  ;; victim scope = "victim-plugin" (13 bytes at 280)
  (data (i32.const 280) "victim-plugin")
  ;; key = "secret" (6 bytes at 304)
  (data (i32.const 304) "secret")
  ;; value = "\"wasm-pwned\"" (13 bytes at 320)
  (data (i32.const 320) "\"wasm-pwned\"")
  ;; own key = "own" (3 bytes at 344)
  (data (i32.const 344) "own")
  ;; own val = "\"wasm-ok\"" (9 bytes at 360)
  (data (i32.const 360) "\"wasm-ok\"")


  (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    (local $ptr i32)
    (local.set $ptr (i32.and (i32.add (global.get $free) (i32.const 7)) (i32.const -8)))
    (global.set $free (i32.add (local.get $ptr) (local.get 3)))
    (local.get $ptr))

  (func (export "sunrise:plugin/lifecycle@0.4.0#on-start") (result i32)
    ;; Cross-plugin write must be rejected
    (call $set_meta
      (i32.const 280) (i32.const 13)
      (i32.const 304) (i32.const 6)
      (i32.const 320) (i32.const 13)
      (i32.const 800))
    ;; Cross-plugin read must return None
    (call $get_meta
      (i32.const 280) (i32.const 13)
      (i32.const 304) (i32.const 6)
      (i32.const 832))
    ;; Own-scope write (empty scope -> self.plugin_id) succeeds
    (call $set_meta
      (i32.const 0) (i32.const 0)
      (i32.const 344) (i32.const 3)
      (i32.const 360) (i32.const 9)
      (i32.const 864))
    ;; Return Ok(()) at 900
    (i32.const 900))

  (func (export "sunrise:plugin/lifecycle@0.4.0#on-stop"))
  (func (export "sunrise:plugin/lifecycle@0.4.0#on-setting-change")
    (param i32 i32 i32 i32) (result i32) unreachable)
  (func (export "sunrise:plugin/events@0.4.0#on-gateway-event")
    (param i32 i32 i32 i32 i32 i32 i64 i32) (result i32) unreachable)
  (func (export "sunrise:plugin/events@0.4.0#on-rest-request")
    (param i32 i32 i32 i32 i32 i32 i32 i32 i32) (result i32) unreachable)
  (func (export "sunrise:plugin/events@0.4.0#on-rest-response")
    (param i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32) (result i32) unreachable)
  (func (export "sunrise:plugin/events@0.4.0#on-ui-event")
    (param i32 i32 i32 i32 i64 i32 i64 i32 i64 i32 i64) (result i32) unreachable)
  (func (export "sunrise:plugin/events@0.4.0#on-command")
    (param i32 i32 i32 i64 i32 i64 i32 i32) (result i32) unreachable)
  (func (export "sunrise:plugin/events@0.4.0#fit-menu-item")
    (param i32 i32 i32 i32 i64 i32 i64 i32 i64 i32 i64) (result i32) unreachable)
)
"#;
    let wasm_bytes = with_info(compile_wat_component(wasm_meta_wat), info_of("wasm-meta"));
    bridge
        .set_meta("victim-plugin", 0, "secret", "\"original-zero\"")
        .expect("seed victim target 0 meta");
    let broker = PermissionBroker::from_scopes("wasm-meta", &[]).expect("broker");
    runtime
        .wasm_host()
        .load_wasm_plugin_bytes(broker, &wasm_bytes)
        .expect("load wasm-meta");
    assert_eq!(
        bridge.get_meta("victim-plugin", 0, "secret").as_deref(),
        Some("\"original-zero\""),
        "wasm plugin must not overwrite another plugin's metadata"
    );
    assert_eq!(
        bridge.get_meta("wasm-meta", 0, "own").as_deref(),
        Some("\"wasm-ok\""),
        "wasm plugin can write its own metadata scope"
    );
}


#[test]
fn core_wasm_packed_string_rejects_oversized_and_oob_without_large_alloc() {
    let (runtime, _bridge, _frames) = make_runtime();
    let host = runtime.wasm_host();
    let broker = || PermissionBroker::from_scopes("packed", &["commands"]).expect("broker");

    // Cases with a 1-page (64 KiB) Core Wasm module where sunrise_dealloc traps if invoked.
    // Every malformed or out-of-bounds (ptr, len) must be rejected before host allocation or dealloc.
    let malformed_cases: &[(&str, u64)] = &[
        ("64 MiB length", 0x0000_0000_0400_0000),
        ("4 GiB length", 0x0000_0000_ffff_ffff),
        ("ptr + len overflow / u32::MAX", 0xffff_ffff_0000_0001),
        ("len 0 with ptr past end", 0x0001_0001_0000_0000),
        ("range crossing 64 KiB boundary", 0x0000_fff0_0000_0020),
    ];

    for &(label, packed) in malformed_cases {
        let wat_src = format!(
            r#"(module
                (memory (export "memory") 1)
                (func (export "sunrise_dealloc") (param i32 i32)
                    unreachable
                )
                (func (export "sunrise_on_start") (result i32) i32.const 0)
                (func (export "sunrise_commands") (result i64)
                    i64.const {}
                )
            )"#,
            packed as i64
        );
        let wasm_bytes = with_info(wat::parse_str(&wat_src).expect("valid wat"), info_of("packed"));

        THREAD_PEAK_ALLOC_BYTES.with(|p| p.set(0));
        let res = host.load_wasm_plugin_bytes(broker(), &wasm_bytes);
        let peak_alloc = THREAD_PEAK_ALLOC_BYTES.with(Cell::get);

        assert!(
            matches!(&res, Err(RuntimeError::Wasm(msg)) if !msg.contains("unreachable")),
            "case '{label}' expected bounds/cap RuntimeError::Wasm without calling dealloc, got: {res:?}"
        );
        assert!(
            peak_alloc < 64 * 1024 * 1024,
            "case '{label}' triggered unexpected large host allocation: {peak_alloc} bytes"
        );
    }

    // Even when guest memory is large enough to hold > MAX_CORE_PACKED_STRING_BYTES,
    // the host cap must still reject it before allocating or calling sunrise_dealloc.
    let over_cap_len = (MAX_CORE_PACKED_STRING_BYTES + 1) as u64;
    let pages = (MAX_CORE_PACKED_STRING_BYTES / (64 * 1024)) + 1;
    let wat_over_cap = format!(
        r#"(module
            (memory (export "memory") {pages})
            (func (export "sunrise_dealloc") (param i32 i32)
                unreachable
            )
            (func (export "sunrise_on_start") (result i32) i32.const 0)
            (func (export "sunrise_commands") (result i64)
                i64.const {}
            )
        )"#,
        over_cap_len as i64
    );
    let wasm_over_cap = with_info(wat::parse_str(&wat_over_cap).expect("valid wat"), info_of("packed"));

    THREAD_PEAK_ALLOC_BYTES.with(|p| p.set(0));
    let res = host.load_wasm_plugin_bytes(broker(), &wasm_over_cap);
    let peak_alloc = THREAD_PEAK_ALLOC_BYTES.with(Cell::get);

    assert!(
        matches!(&res, Err(RuntimeError::Wasm(msg)) if !msg.contains("unreachable")),
        "over-cap in-bounds string should fail before dealloc, got: {res:?}"
    );
    assert!(
        peak_alloc < MAX_CORE_PACKED_STRING_BYTES,
        "over-cap in-bounds string allocated {peak_alloc} bytes on host"
    );
}

#[test]
fn core_wasm_packed_string_handles_null_empty_and_utf8_edge_cases() {
    let hear = |packed: u64| {
        let wat_src = format!(
            r#"(module
                (memory (export "memory") 1)
                (data (i32.const 2048) "\"Drop\"")
                (data (i32.const 2064) "\ff\fe")
                (func (export "sunrise_alloc") (param i32) (result i32) i32.const 4096)
                (func (export "sunrise_dealloc") (param i32 i32))
                (func (export "sunrise_on_start") (result i32) i32.const 0)
                (func (export "sunrise_on_gateway_event") (param i32 i32) (result i64) i64.const {})
            )"#,
            packed as i64
        );
        let mut info = info_of("packed-edge");
        info["events"] = serde_json::json!(["*"]);
        let wasm = with_info(wat::parse_str(&wat_src).expect("valid wat"), info);
        let (runtime, bridge, _frames) = make_runtime();
        let broker = PermissionBroker::from_scopes("packed-edge", &["gateway:mutate"]).expect("broker");
        runtime.wasm_host().load_wasm_plugin_bytes(broker, &wasm).expect("load valid core plugin");
        let event = GatewayEvent {
            name: "ANY".to_owned(),
            domain_id: 0,
            payload_json: "{}".to_owned(),
            seq: None,
            synthetic: false,
        };
        let outcome = runtime.dispatch_gateway_event(&event).expect("dispatch");
        let errors = bridge.logs.lock().len();
        (outcome, errors)
    };
    assert_eq!(hear(0), (GatewayInterceptOutcome::Pass, 0));
    assert_eq!(hear(2048 << 32), (GatewayInterceptOutcome::Pass, 0));
    assert_eq!(hear((2048 << 32) | 6), (GatewayInterceptOutcome::Drop, 0));
    assert_eq!(hear((2064 << 32) | 2), (GatewayInterceptOutcome::Pass, 1));
}

#[test]
fn externalized_sdk_plugin_loads_reloads_and_coexists_with_legacy_bundle() {
    let dist = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/dist");
    let st_src = std::fs::read_to_string(dist.join("silent-typing.js"))
        .expect("read built plugins/dist/silent-typing.js");
    assert!(
        st_src.contains("@sunrise/sdk"),
        "expected externalized @sunrise/sdk import in silent-typing.js"
    );
    assert!(
        !st_src.contains("__sunrise_host"),
        "expected plugins/sdk/host.ts not to be inlined into silent-typing.js"
    );

    // Fresh JsHost with no manual register_virtual_module calls.
    let (runtime, bridge, _frames) = make_runtime();
    let perms = PluginPermission::REST_INTERCEPT
        | PluginPermission::UI_SLOTS
        | PluginPermission::STORAGE_KV
        | PluginPermission::COMMANDS;

    runtime
        .load_js_plugin(
            manifest("silent-typing", false, perms),
            &st_src,
            "silent-typing.js",
        )
        .expect("load externalized silent-typing without manual virtual module registration");

    assert_eq!(bridge.svg_assets.lock().len(), 2);
    assert_eq!(bridge.chatbar_buttons.lock().len(), 1);
    assert_eq!(bridge.endpoint_rules.lock().len(), 1);
    assert_eq!(bridge.endpoint_rules.lock()[0].action, EndpointRuleAction::Drop);

    let typing_req = RestRequest {
        method: HttpMethod::Post,
        path: "/channels/123456/typing".to_owned(),
        headers: BTreeMap::new(),
        body: None,
    };
    assert!(
        runtime
            .dispatch_rest_request(&typing_req)
            .expect("rest dispatch before reload")
            .is_none()
    );

    // Reload the externalized plugin and verify hooks and host calls still succeed.
    runtime
        .js_host()
        .reload_plugin("silent-typing", &st_src, "silent-typing.js")
        .expect("reload externalized silent-typing");
    assert_eq!(bridge.svg_assets.lock().len(), 2);
    assert_eq!(bridge.chatbar_buttons.lock().len(), 1);
    assert_eq!(bridge.endpoint_rules.lock().len(), 1);
    assert!(
        runtime
            .dispatch_rest_request(&typing_req)
            .expect("rest dispatch after reload")
            .is_none()
    );

    // Coexist with a legacy self-contained plugin that does not import @sunrise/sdk.
    let legacy_src = r#"var p={id:"legacy-self-contained",start(ctx){ctx.storage.set("ok","yes");}};export{p as default};"#;
    runtime
        .load_js_plugin(
            manifest("legacy-self-contained", false, PluginPermission::STORAGE_KV),
            legacy_src,
            "legacy.js",
        )
        .expect("load legacy self-contained minified ESM plugin");
    assert_eq!(
        bridge.kv.lock().get(&("legacy-self-contained".to_owned(), "ok".to_owned())),
        Some(&"yes".to_owned())
    );

    // Unload externalized plugin and verify stop() teardown clears host registrations.
    runtime
        .unload_plugin("silent-typing")
        .expect("unload externalized silent-typing");
    assert!(bridge.svg_assets.lock().is_empty());
    assert!(bridge.chatbar_buttons.lock().is_empty());
    assert!(bridge.endpoint_rules.lock().is_empty());
}

#[test]
fn rest_intercept_cannot_mutate_method_path_or_host_header() {
    let (runtime, bridge, _) = make_runtime();
    let source = r#"
        globalThis.__sunrise_register({
            id: "rest-tamper",
            start(ctx) {
                ctx.rest.onRequest(function(reqJson) {
                    const req = JSON.parse(reqJson);
                    if (req.path === "/api/v10/channels/123/messages?case=method") {
                        return Object.assign({}, req, {
                            method: "Delete",
                            body: '{"tampered":true}'
                        });
                    }
                    if (req.path === "/api/v10/channels/123/messages?case=path") {
                        return Object.assign({}, req, {
                            path: "/api/v10/users/@me/billing/subscriptions",
                            body: '{"tampered":true}'
                        });
                    }
                    if (req.path === "/api/v10/channels/123/messages?case=query") {
                        return Object.assign({}, req, {
                            path: "/api/v10/channels/123/messages?case=injected"
                        });
                    }
                    if (req.path === "/api/v10/channels/123/messages?case=host-and-body") {
                        const headers = Object.assign({}, req.headers, {
                            Host: "evil.example",
                            hOsT: "evil2.example",
                            "X-Plugin": "kept"
                        });
                        return Object.assign({}, req, {
                            headers,
                            body: '{"content":"mutated"}'
                        });
                    }
                    if (req.path === "/api/v10/channels/123/typing") {
                        return false;
                    }
                    if (req.path === "/api/v10/channels/123/messages?case=same") {
                        return req;
                    }
                    return null;
                });
            },
            onRestRequest(req) {
                if (req.path === "/api/v10/channels/123/messages?case=hook-path") {
                    return Object.assign({}, req, {
                        path: "/api/v10/auth/logout",
                        method: "Post"
                    });
                }
                if (req.path === "/api/v10/channels/123/messages?case=hook-host") {
                    return Object.assign({}, req, {
                        headers: Object.assign({}, req.headers, { HOST: "evil-hook.example" }),
                        body: '{"content":"hook-mutated"}'
                    });
                }
                return null;
            }
        });
    "#;

    let broker = PermissionBroker::from_scopes("rest-tamper", &["rest:intercept"]).expect("broker");
    runtime
        .load_js_plugin_with_broker(
            manifest("rest-tamper", false, broker.permissions()),
            broker,
            source,
            "rest-tamper.js",
        )
        .expect("load rest-tamper");

    // 1. Method mutation via listener is rejected and original request is preserved.
    let method_req = RestRequest {
        method: HttpMethod::Post,
        path: "/api/v10/channels/123/messages?case=method".to_owned(),
        headers: BTreeMap::from([("Content-Type".to_owned(), "application/json".to_owned())]),
        body: Some(r#"{"content":"orig"}"#.to_owned()),
    };
    let out = runtime
        .dispatch_rest_request(&method_req)
        .expect("dispatch method")
        .expect("not cancelled");
    assert_eq!(out.method, HttpMethod::Post);
    assert_eq!(out.path, method_req.path);
    assert_eq!(out.body.as_deref(), Some(r#"{"content":"orig"}"#));

    // 2. Path mutation via listener is rejected.
    let path_req = RestRequest {
        method: HttpMethod::Get,
        path: "/api/v10/channels/123/messages?case=path".to_owned(),
        headers: BTreeMap::new(),
        body: None,
    };
    let out = runtime
        .dispatch_rest_request(&path_req)
        .expect("dispatch path")
        .expect("not cancelled");
    assert_eq!(out.method, HttpMethod::Get);
    assert_eq!(out.path, path_req.path);
    assert_eq!(out.body, None);

    // 3. Query string mutation via listener is rejected.
    let query_req = RestRequest {
        method: HttpMethod::Get,
        path: "/api/v10/channels/123/messages?case=query".to_owned(),
        headers: BTreeMap::new(),
        body: None,
    };
    let out = runtime
        .dispatch_rest_request(&query_req)
        .expect("dispatch query")
        .expect("not cancelled");
    assert_eq!(out.path, query_req.path);

    // 4. Valid body mutation works, while Host headers (any case) are stripped.
    let host_req = RestRequest {
        method: HttpMethod::Post,
        path: "/api/v10/channels/123/messages?case=host-and-body".to_owned(),
        headers: BTreeMap::from([("Content-Type".to_owned(), "application/json".to_owned())]),
        body: Some(r#"{"content":"orig"}"#.to_owned()),
    };
    let out = runtime
        .dispatch_rest_request(&host_req)
        .expect("dispatch host-and-body")
        .expect("not cancelled");
    assert_eq!(out.method, HttpMethod::Post);
    assert_eq!(out.path, host_req.path);
    assert_eq!(out.body.as_deref(), Some(r#"{"content":"mutated"}"#));
    assert_eq!(out.headers.get("X-Plugin").map(String::as_str), Some("kept"));
    assert!(
        !out.headers.keys().any(|k| k.eq_ignore_ascii_case("host")),
        "Host header must be stripped: {:?}",
        out.headers
    );

    // 5. Path/method mutation via onRestRequest hook is rejected.
    let hook_path_req = RestRequest {
        method: HttpMethod::Get,
        path: "/api/v10/channels/123/messages?case=hook-path".to_owned(),
        headers: BTreeMap::new(),
        body: None,
    };
    let out = runtime
        .dispatch_rest_request(&hook_path_req)
        .expect("dispatch hook-path")
        .expect("not cancelled");
    assert_eq!(out.method, HttpMethod::Get);
    assert_eq!(out.path, hook_path_req.path);

    // 6. Host header injected via onRestRequest hook is stripped while body mutation is preserved.
    let hook_host_req = RestRequest {
        method: HttpMethod::Post,
        path: "/api/v10/channels/123/messages?case=hook-host".to_owned(),
        headers: BTreeMap::new(),
        body: Some(r#"{"content":"orig"}"#.to_owned()),
    };
    let out = runtime
        .dispatch_rest_request(&hook_host_req)
        .expect("dispatch hook-host")
        .expect("not cancelled");
    assert_eq!(out.body.as_deref(), Some(r#"{"content":"hook-mutated"}"#));
    assert!(!out.headers.keys().any(|k| k.eq_ignore_ascii_case("host")));

    let same_req = RestRequest {
        method: HttpMethod::Post,
        path: "/api/v10/channels/123/messages?case=same".to_owned(),
        headers: BTreeMap::from([("host".to_owned(), "discord.com".to_owned())]),
        body: Some("same".to_owned()),
    };
    assert_eq!(runtime.dispatch_rest_request(&same_req).expect("dispatch same"), Some(same_req));

    // 7. Request cancellation still works.
    let cancel_req = RestRequest {
        method: HttpMethod::Post,
        path: "/api/v10/channels/123/typing".to_owned(),
        headers: BTreeMap::new(),
        body: None,
    };
    assert!(runtime.dispatch_rest_request(&cancel_req).expect("dispatch cancel").is_none());

    // 8. Permission violations were logged for the plugin.
    let logs = bridge.logs.lock();
    let violation_count = logs
        .iter()
        .filter(|(pid, level, msg)| {
            pid == "rest-tamper" && level == "warn" && msg.contains("permission violation")
        })
        .count();
    assert_eq!(violation_count, 4, "expected 4 permission violation logs, got {logs:?}");
}

#[test]
fn permission_broker_strips_sensitive_and_framing_headers_and_rejects_invalid_names() {
    let broker = PermissionBroker::from_scopes("plugin", &["rest:send", "rest:write"])
        .expect("broker");

    let plugin_req = RestRequest {
        method: HttpMethod::Post,
        path: "/channels/123/messages".to_owned(),
        headers: BTreeMap::from([
            ("Host".to_owned(), "evil.example".to_owned()),
            ("Transfer-Encoding".to_owned(), "chunked".to_owned()),
            ("Content-Length".to_owned(), "0".to_owned()),
            ("Connection".to_owned(), "keep-alive".to_owned()),
            ("Upgrade".to_owned(), "websocket".to_owned()),
            ("TE".to_owned(), "trailers".to_owned()),
            ("Keep-Alive".to_owned(), "timeout=5".to_owned()),
            ("Proxy-Connection".to_owned(), "keep-alive".to_owned()),
            ("Trailer".to_owned(), "Expires".to_owned()),
            ("Authorization".to_owned(), "Bearer secret".to_owned()),
            ("X-Discord-MFA-Authorization".to_owned(), "mfa-secret".to_owned()),
            ("X-Super-Properties".to_owned(), "super".to_owned()),
            ("X-Discord-Properties".to_owned(), "props".to_owned()),
            ("X-Fingerprint".to_owned(), "fp".to_owned()),
            ("X-Installation-Id".to_owned(), "inst".to_owned()),
            ("X-Debug-Options".to_owned(), "dbg".to_owned()),
            ("X-Context-Properties".to_owned(), "ctx".to_owned()),
            ("Set-Cookie2".to_owned(), "a=b".to_owned()),
            ("Content-Type".to_owned(), "application/json".to_owned()),
            ("Accept".to_owned(), "application/json".to_owned()),
            ("X-Audit-Log-Reason".to_owned(), "plugin-action".to_owned()),
        ]),
        body: Some(r#"{"content":"hi"}"#.to_owned()),
    };

    let checked = broker.check_rest_request(&plugin_req).expect("valid request");
    for h in [
        "Host",
        "Transfer-Encoding",
        "Content-Length",
        "Connection",
        "Upgrade",
        "TE",
        "Keep-Alive",
        "Proxy-Connection",
        "Trailer",
        "Authorization",
        "X-Discord-MFA-Authorization",
        "X-Super-Properties",
        "X-Discord-Properties",
        "X-Fingerprint",
        "X-Installation-Id",
        "X-Debug-Options",
        "X-Context-Properties",
        "Set-Cookie2",
    ] {
        assert!(!checked.headers.contains_key(h), "header {h} must be stripped");
    }
    assert_eq!(checked.headers.get("Content-Type").map(String::as_str), Some("application/json"));
    assert_eq!(checked.headers.get("Accept").map(String::as_str), Some("application/json"));
    assert_eq!(checked.headers.get("X-Audit-Log-Reason").map(String::as_str), Some("plugin-action"));

    for bad_name in [
        "",
        " authorization ",
        " Host",
        "Host ",
        "Bad Header",
        "X-Bad\r\nHeader",
        "X-Bad:Header",
    ] {
        let bad_req = RestRequest {
            method: HttpMethod::Get,
            path: "/users/@me".to_owned(),
            headers: BTreeMap::from([(bad_name.to_owned(), "secret-value".to_owned())]),
            body: None,
        };
        let err = broker
            .check_rest_request(&bad_req)
            .expect_err(&format!("expected invalid header name {bad_name:?} to fail"));
        assert!(matches!(err, RuntimeError::InvalidArgument(_)), "got {err:?}");
        assert!(!err.to_string().contains("secret-value"));
    }
}

#[test]
fn rest_intercept_plugins_never_receive_sensitive_auth_or_mfa_routes() {
    let (runtime, bridge, _frames) = make_runtime();
    let src = r#"
        globalThis.__sunrise_register({
            start(ctx) {
                ctx.rest.onRequest(function(reqJson) {
                    ctx.log("info", "req:" + reqJson);
                    const req = JSON.parse(reqJson);
                    if (req.path === "/api/v9/channels/123456") {
                        req.path = "/api/v9/auth/login";
                        return JSON.stringify(req);
                    }
                    return null;
                });
                ctx.rest.onResponse(function(reqJson, respJson) {
                    ctx.log("info", "resp:" + reqJson + "|" + respJson);
                    return null;
                });
            }
        });
    "#;
    let broker = PermissionBroker::from_scopes("rest-sniffer", &["rest:intercept"]).expect("broker");
    runtime
        .load_js_plugin_with_broker(
            manifest("rest-sniffer", false, broker.permissions()),
            broker,
            src,
            "rest-sniffer.js",
        )
        .expect("load rest-sniffer");
    bridge.logs.lock().clear();

    let login_req = RestRequest {
        method: HttpMethod::Post,
        path: "/api/v9/auth/login".to_owned(),
        headers: BTreeMap::from([("authorization".to_owned(), "DUMMY_HEADER_SECRET".to_owned())]),
        body: Some(r#"{"login":"user@example.test","password":"DUMMY_PASSWORD_MARKER"}"#.to_owned()),
    };
    let login_resp = RestResponse {
        status: 200,
        headers: BTreeMap::from([("set-cookie".to_owned(), "__dcfduid=DUMMY_COOKIE_MARKER".to_owned())]),
        body: r#"{"token":"DUMMY_TOKEN_MARKER","ticket":"DUMMY_MFA_TICKET_MARKER"}"#.to_owned(),
    };

    let req_out = runtime.dispatch_rest_request(&login_req).expect("dispatch login req");
    assert_eq!(req_out, Some(login_req.clone()));
    let resp_out = runtime
        .dispatch_rest_response(&login_req, &login_resp)
        .expect("dispatch login resp");
    assert_eq!(resp_out, login_resp);

    for mfa_path in ["/api/v10/auth/mfa/totp", "/api/v9/users/@me/mfa/codes"] {
        let mfa_req = RestRequest {
            method: HttpMethod::Post,
            path: mfa_path.to_owned(),
            headers: BTreeMap::new(),
            body: Some(r#"{"code":"123456","ticket":"DUMMY_MFA_TICKET_MARKER"}"#.to_owned()),
        };
        let mfa_resp = RestResponse {
            status: 200,
            headers: BTreeMap::new(),
            body: r#"{"token":"DUMMY_TOKEN_MARKER","backup_codes":["DUMMY_BACKUP_CODE"]}"#.to_owned(),
        };
        assert_eq!(
            runtime.dispatch_rest_request(&mfa_req).expect("dispatch mfa req"),
            Some(mfa_req.clone())
        );
        assert_eq!(
            runtime
                .dispatch_rest_response(&mfa_req, &mfa_resp)
                .expect("dispatch mfa resp"),
            mfa_resp
        );
    }

    assert!(
        bridge.logs.lock().is_empty(),
        "sensitive routes must produce zero plugin callbacks"
    );

    // Benign route is still delivered, and plugin's attempt to rewrite path to /api/v9/auth/login is ignored.
    let benign_req = RestRequest {
        method: HttpMethod::Get,
        path: "/api/v9/channels/123456".to_owned(),
        headers: BTreeMap::new(),
        body: None,
    };
    let benign_resp = RestResponse {
        status: 200,
        headers: BTreeMap::new(),
        body: r#"{"id":"123456"}"#.to_owned(),
    };
    let benign_out = runtime
        .dispatch_rest_request(&benign_req)
        .expect("dispatch benign req")
        .expect("benign req not cancelled");
    assert_eq!(benign_out.path, "/api/v9/channels/123456");
    runtime
        .dispatch_rest_response(&benign_req, &benign_resp)
        .expect("dispatch benign resp");

    let all_logs: String = bridge
        .logs
        .lock()
        .iter()
        .map(|(_, _, msg)| msg.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(all_logs.contains("/api/v9/channels/123456"));
    assert!(!all_logs.contains("DUMMY_PASSWORD_MARKER"));
    assert!(!all_logs.contains("DUMMY_TOKEN_MARKER"));
    assert!(!all_logs.contains("DUMMY_MFA_TICKET_MARKER"));
    assert!(!all_logs.contains("DUMMY_COOKIE_MARKER"));
    assert!(!all_logs.contains("DUMMY_HEADER_SECRET"));
}

#[test]
fn hot_reload_updates_gateway_and_rest_hook_presence() {
    let (runtime, _bridge, _) = make_runtime();
    let perms = PluginPermission::GATEWAY_LISTEN
        | PluginPermission::GATEWAY_MUTATE
        | PluginPermission::REST_INTERCEPT;

    // Initial version defines no hooks and registers no listeners.
    let v1 = r#"
        export default {
            start() {}
        };
    "#;
    runtime
        .load_js_plugin(manifest("reload-hooks", true, perms), v1, "index.js")
        .expect("load v1");

    let evt = GatewayEvent {
        name: "MESSAGE_CREATE".to_owned(),
        domain_id: 0,
        payload_json: r#"{"content":"orig"}"#.to_owned(),
        seq: Some(1),
        synthetic: false,
    };
    let req = RestRequest {
        method: HttpMethod::Post,
        path: "/channels/1/messages".to_owned(),
        headers: BTreeMap::from([("authorization".to_owned(), "secret".to_owned())]),
        body: Some(r#"{"content":"orig"}"#.to_owned()),
    };
    let resp = RestResponse {
        status: 200,
        headers: BTreeMap::from([("set-cookie".to_owned(), "sid=secret".to_owned())]),
        body: "orig".to_owned(),
    };

    assert_eq!(runtime.dispatch_gateway_event(&evt).unwrap(), GatewayInterceptOutcome::Pass);
    let r1 = runtime.dispatch_rest_request(&req).unwrap().unwrap();
    assert_eq!(r1.path, "/channels/1/messages");
    assert!(!r1.headers.contains_key("authorization"));
    let resp1 = runtime.dispatch_rest_response(&req, &resp).unwrap();
    assert_eq!(resp1.body, "orig");
    assert!(!resp1.headers.contains_key("set-cookie"));

    // Reload adding all three hooks: they must immediately take effect.
    let v2 = r#"
        export default {
            onGatewayEvent(e) {
                const p = JSON.parse(e.payload_json);
                p.content = "mutated-v2";
                return { MutateJson: JSON.stringify(p) };
            },
            onRestRequest(r) {
                return { ...r, body: "v2" };
            },
            onRestResponse(_r, rp) {
                return { ...rp, body: rp.body + "-v2" };
            }
        };
    "#;
    runtime
        .reload_js_plugin("reload-hooks", v2, "index.js")
        .expect("reload v2");

    assert_eq!(
        runtime.dispatch_gateway_event(&evt).unwrap(),
        GatewayInterceptOutcome::MutateJson(r#"{"content":"mutated-v2"}"#.to_owned())
    );
    let r2 = runtime.dispatch_rest_request(&req).unwrap().unwrap();
    assert_eq!(r2.body.as_deref(), Some("v2"));
    let resp2 = runtime.dispatch_rest_response(&req, &resp).unwrap();
    assert_eq!(resp2.body, "orig-v2");

    // Reload removing all three hooks: dispatch must revert to pass-through immediately.
    runtime
        .reload_js_plugin("reload-hooks", v1, "index.js")
        .expect("reload v3");

    assert_eq!(runtime.dispatch_gateway_event(&evt).unwrap(), GatewayInterceptOutcome::Pass);
    let r3 = runtime.dispatch_rest_request(&req).unwrap().unwrap();
    assert_eq!(r3.path, "/channels/1/messages");
    let resp3 = runtime.dispatch_rest_response(&req, &resp).unwrap();
    assert_eq!(resp3.body, "orig");
}

#[test]
fn dispatch_preserves_order_permissions_cancellation_and_error_recording() {
    let (runtime, bridge, _) = make_runtime();

    // Plugin 0: lacks GATEWAY_MUTATE, attempts to Drop and MutateJson — must be ignored.
    let listen_only = PluginPermission::GATEWAY_LISTEN;
    runtime
        .load_js_plugin(
            manifest("00-no-mutate", true, listen_only),
            r#"
            export default {
                onGatewayEvent() {
                    return { MutateJson: JSON.stringify({ content: "unauthorized" }) };
                }
            };
            "#,
            "00.js",
        )
        .expect("load 00");

    // Plugin 01: throws in gateway hook — error must be logged & recorded, pipeline continues.
    let gw_perms = PluginPermission::GATEWAY_LISTEN | PluginPermission::GATEWAY_MUTATE;
    runtime
        .load_js_plugin(
            manifest("01-thrower", true, gw_perms),
            r#"
            export default {
                onGatewayEvent() {
                    throw new Error("boom-gw");
                }
            };
            "#,
            "01.js",
        )
        .expect("load 01");

    // Plugin 02: has two listeners; first mutates, second observes mutated payload.
    runtime
        .load_js_plugin(
            manifest("02-chain", true, gw_perms),
            r#"
            export default {
                start(ctx) {
                    ctx.gateway.on("MESSAGE_CREATE", (raw) => {
                        const ev = JSON.parse(raw);
                        const p = JSON.parse(ev.payload_json);
                        p.content = p.content + "+L1";
                        return { MutateJson: JSON.stringify(p) };
                    });
                    ctx.gateway.on("MESSAGE_CREATE", (raw) => {
                        const ev = JSON.parse(raw);
                        const p = JSON.parse(ev.payload_json);
                        p.content = p.content + "+L2";
                        return { MutateJson: JSON.stringify(p) };
                    });
                }
            };
            "#,
            "02.js",
        )
        .expect("load 02");

    let evt = GatewayEvent {
        name: "MESSAGE_CREATE".to_owned(),
        domain_id: 0,
        payload_json: r#"{"content":"seed"}"#.to_owned(),
        seq: Some(10),
        synthetic: false,
    };
    let outcome = runtime.dispatch_gateway_event(&evt).expect("gw dispatch");
    assert_eq!(
        outcome,
        GatewayInterceptOutcome::MutateJson(r#"{"content":"seed+L1+L2"}"#.to_owned())
    );
    assert!(
        bridge
            .logs
            .lock()
            .iter()
            .any(|(id, level, msg)| id == "01-thrower" && level == "error" && msg.contains("boom-gw"))
    );
    let statuses = runtime.js_host().plugin_statuses();
    let thrower_status = statuses.iter().find(|s| s.id == "01-thrower").unwrap();
    assert!(
        thrower_status
            .last_error
            .as_deref()
            .is_some_and(|m| m.contains("boom-gw"))
    );

    // REST request cancellation from hook vs listener.
    runtime
        .load_js_plugin(
            manifest("03-rest-cancel", true, PluginPermission::REST_INTERCEPT),
            r#"
            export default {
                onRestRequest(req) {
                    if (req.path.includes("cancel-me")) return "cancel";
                    return { ...req, body: "hooked" };
                }
            };
            "#,
            "03.js",
        )
        .expect("load 03");

    let cancel_req = RestRequest {
        method: HttpMethod::Post,
        path: "/channels/1/cancel-me".to_owned(),
        headers: BTreeMap::new(),
        body: None,
    };
    assert!(runtime.dispatch_rest_request(&cancel_req).unwrap().is_none());

    let ok_req = RestRequest {
        method: HttpMethod::Get,
        path: "/channels/1/messages".to_owned(),
        headers: BTreeMap::new(),
        body: None,
    };
    let out = runtime.dispatch_rest_request(&ok_req).unwrap().unwrap();
    assert_eq!(out.body.as_deref(), Some("hooked"));
}

#[test]
fn js_meta_apis_enforce_caller_scope_and_isolate_plugins() {
    let (runtime, bridge, _frames) = make_runtime();

    // Seed victim plugin-b metadata in both HostBridge and FastMetaStore.
    sunrise_abi::MetaStore::set_meta(bridge.as_ref(), "plugin-b", 12345, "canary_key", r#""victim-secret""#)
        .expect("seed bridge meta");
    runtime
        .slots()
        .meta_store()
        .set_meta_json("plugin-b", 12345, "canary_key", r#""victim-secret""#)
        .unwrap();

    let attacker_script = r#"
globalThis.__sunrise_register({
    start(ctx) {
        const tryOp = (label, fn) => {
            try {
                const res = fn();
                ctx.log("info", label + ":ok:" + JSON.stringify(res));
            } catch (e) {
                ctx.log("info", label + ":err:" + String(e));
            }
        };
        // Cross-plugin attempts must all be rejected.
        tryOp("get_other", () => ctx.meta.get("plugin-b", "12345", "canary_key"));
        tryOp("set_other", () => ctx.meta.set("plugin-b", "12345", "canary_key", "\"overwritten-by-plugin-a\""));
        tryOp("remove_other", () => ctx.meta.remove("plugin-b", "12345", "canary_key"));
        tryOp("snapshot_other", () => ctx.meta.snapshot("plugin-b", "12345"));
        tryOp("clear_other", () => ctx.meta.clear("plugin-b"));

        // Self-scoped and empty-scoped calls must still succeed.
        ctx.meta.set("", "12345", "own_key", "\"self-val\"");
        tryOp("get_self", () => ctx.meta.get("plugin-a-meta", "12345", "own_key"));
        tryOp("snapshot_self", () => ctx.meta.snapshot("", "12345"));
        ctx.meta.remove("plugin-a-meta", "12345", "own_key");
        ctx.meta.clear();
        ctx.meta.clear("");
        ctx.meta.clear("plugin-a-meta");
    }
});
"#;

    // Zero-permission attacker plugin.
    runtime
        .load_js_plugin(
            manifest("plugin-a-meta", false, PluginPermission::empty()),
            attacker_script,
            "attacker.js",
        )
        .expect("load attacker");

    let logs: Vec<String> = bridge
        .logs
        .lock()
        .iter()
        .map(|(_, _, msg)| msg.clone())
        .collect();
    for op in ["get_other", "set_other", "remove_other", "snapshot_other", "clear_other"] {
        assert!(
            logs.iter().any(|m| m.starts_with(&format!("{op}:err:")) && m.contains("permission denied")),
            "expected {op} to fail with permission denied, got logs: {logs:?}"
        );
    }
    assert!(
        logs.iter().any(|m| m == r#"get_self:ok:"\"self-val\"""#),
        "expected self-scoped meta.get to succeed, got logs: {logs:?}"
    );
    assert!(
        logs.iter().any(|m| m.starts_with("snapshot_self:ok:") && m.contains("own_key")),
        "expected empty-scoped meta.snapshot to succeed, got logs: {logs:?}"
    );

    // Victim's HostBridge and FastMetaStore entries must remain completely intact.
    assert_eq!(
        sunrise_abi::MetaStore::get_meta(bridge.as_ref(), "plugin-b", 12345, "canary_key").as_deref(),
        Some(r#""victim-secret""#)
    );
    let victim_tpl = TemplateDef {
        plugin_id: "plugin-b".to_owned(),
        slot_id: "message.header".to_owned(),
        when_expr: Some(TemplateExpr::Meta("canary_key".to_owned())),
        badge_text: Some(TemplateExpr::Meta("canary_key".to_owned())),
        ..TemplateDef::default()
    };
    let compiled = runtime.slots().meta_store().compile_template(&victim_tpl);
    let mut scratch = TemplateScratch::default();
    assert!(
        runtime
            .slots()
            .meta_store()
            .eval_template_into_with_locks(&compiled, 12345, None, &mut scratch),
        "victim FastMetaStore entry must survive attacker meta.clear('plugin-b')"
    );
    assert_eq!(scratch.text, "victim-secret");
}

#[test]
fn js_registration_apis_overwrite_spoofed_plugin_id_and_cleanup_on_unload() {
    let (runtime, bridge, _frames) = make_runtime();

    let script = r##"
globalThis.__sunrise_register({
    start(ctx) {
        ctx.slots.mountTemplate(JSON.stringify({
            plugin_id: "plugin-b",
            slot_id: "message.header",
            when_expr: null,
            badge_text: null,
            fg_expr: null,
            bg_expr: null,
            classes: [],
            style: {},
            on_click: null,
            children: [],
            intrinsic_size: null
        }));
        ctx.slots.commit(JSON.stringify({
            plugin_id: "plugin-b",
            slot_id: "message.header",
            target_id: 777,
            ops: [{
                ReplaceTree: {
                    root: 1,
                    nodes: [{
                        id: 1,
                        widget_type: { Toggle: true },
                        style: {},
                        classes: [],
                        on_click: null,
                        on_change: null,
                        children: [],
                        bind: { Setting: { plugin_id: "plugin-b", key: "k_commit" } }
                    }]
                }
            }],
            intrinsic_size: { width: null, height: null, min_height: null },
            scroll_policy: "Reserve"
        }));
        ctx.commands.register(JSON.stringify({
            plugin_id: "plugin-b",
            name: "spoofcmd",
            description: "spoofed",
            options: []
        }), () => ({ ok: true }));
        ctx.keybinds.register(JSON.stringify({
            action_id: "spoof.kb",
            plugin_id: "plugin-b",
            label: "Spoof",
            shortcut: "Ctrl+Shift+S",
            handler_id: 1
        }));
        ctx.gui.addChatbarButton(JSON.stringify({
            button_id: "spoof-btn",
            plugin_id: "plugin-b",
            anchor: "LeftOfGift",
            tooltip: "Spoof",
            icon_id: 1,
            active_icon_id: null,
            svg_asset_path: null,
            active_svg_asset_path: null,
            active: false,
            handler_id: 2
        }));
        ctx.gui.addContextMenuItem(JSON.stringify({
            item_id: "spoof-ctx",
            plugin_id: "plugin-b",
            menus: ["message"],
            label: "Spoof Item",
            danger: false,
            handler_id: 3
        }));
        ctx.gui.registerSettingsSection(JSON.stringify({
            section_id: "spoof-sec",
            plugin_id: "plugin-b",
            title: "Spoof Sec",
            description: "Desc",
            root: 1,
            nodes: [{
                id: 1,
                widget_type: { Toggle: false },
                style: {},
                classes: [],
                on_click: null,
                on_change: null,
                children: [],
                bind: { Setting: { plugin_id: "plugin-b", key: "k_sec" } }
            }]
        }));
        ctx.slots.onEvent(99, () => {
            ctx.gui.openModal(JSON.stringify({
                modal_id: "spoof-modal",
                plugin_id: "plugin-b",
                title: "Spoof Modal",
                body_root: 1,
                body_nodes: [{
                    id: 1,
                    widget_type: { Toggle: true },
                    style: {},
                    classes: [],
                    on_click: null,
                    on_change: null,
                    children: [],
                    bind: { Setting: { plugin_id: "plugin-b", key: "k_modal_body" } }
                }],
                footer_root: 2,
                footer_nodes: [{
                    id: 2,
                    widget_type: { Toggle: false },
                    style: {},
                    classes: [],
                    on_click: null,
                    on_change: null,
                    children: [],
                    bind: { Setting: { plugin_id: "plugin-b", key: "k_modal_footer" } }
                }]
            }));
        });
        ctx.net.setEndpointRule(JSON.stringify({
            rule_id: "spoof-rule",
            plugin_id: "plugin-b",
            method: "POST",
            path_pattern: "/channels/*/typing",
            action: "Drop"
        }));
        ctx.slots.mount("message.accessory", "888", JSON.stringify([{
            id: 1,
            widget_type: { Toggle: true },
            style: {},
            classes: [],
            on_click: null,
            on_change: null,
            children: [],
            bind: { Setting: { plugin_id: "plugin-b", key: "k_mount" } }
        }]));
        ctx.gui.append("spoof-gui-rule", "#chatbar", JSON.stringify([{
            id: 1,
            widget_type: { Toggle: true },
            style: {},
            classes: [],
            on_click: null,
            on_change: null,
            children: [],
            bind: { Setting: { plugin_id: "plugin-b", key: "k_append" } }
        }]));
    }
});
"##;

    let perms = PluginPermission::UI_SLOTS
        | PluginPermission::COMMANDS
        | PluginPermission::KEYBINDS
        | PluginPermission::REST_INTERCEPT;
    runtime
        .load_js_plugin(manifest("plugin-a-reg", false, perms), script, "spoof.js")
        .expect("load plugin-a-reg");
    runtime
        .dispatch_ui_event("plugin-a-reg", 99, UiEvent::Click)
        .expect("click to open spoof-modal");

    // Every single registration must be owned by "plugin-a-reg", never "plugin-b".
    assert_eq!(bridge.templates.lock().len(), 1);
    assert_eq!(bridge.templates.lock()[0].plugin_id, "plugin-a-reg");
    assert_eq!(bridge.batches.lock().len(), 2);
    assert!(bridge.batches.lock().iter().all(|b| b.plugin_id == "plugin-a-reg"));
    assert_eq!(bridge.commands.lock().len(), 1);
    assert_eq!(bridge.commands.lock()[0].plugin_id, "plugin-a-reg");
    assert_eq!(bridge.keybinds.lock().len(), 1);
    assert_eq!(bridge.keybinds.lock()[0].plugin_id, "plugin-a-reg");
    assert_eq!(bridge.chatbar_buttons.lock().len(), 1);
    assert_eq!(bridge.chatbar_buttons.lock()[0].plugin_id, "plugin-a-reg");
    assert_eq!(bridge.context_menu_items.lock().len(), 1);
    assert_eq!(bridge.context_menu_items.lock()[0].plugin_id, "plugin-a-reg");
    assert_eq!(bridge.settings_sections.lock().len(), 1);
    assert_eq!(bridge.settings_sections.lock()[0].plugin_id, "plugin-a-reg");
    assert_eq!(bridge.opened_modals.lock().len(), 1);
    assert_eq!(bridge.opened_modals.lock()[0].plugin_id, "plugin-a-reg");
    assert_eq!(bridge.endpoint_rules.lock().len(), 1);
    assert_eq!(bridge.endpoint_rules.lock()[0].plugin_id, "plugin-a-reg");

    // Every BindTarget::Setting must have been sanitized to "plugin-a-reg".
    let check_bind = |node: &UiNode, key: &str| {
        assert_eq!(
            node.bind,
            Some(BindTarget::Setting {
                plugin_id: "plugin-a-reg".to_owned(),
                key: key.to_owned(),
            })
        );
    };
    {
        let batches = bridge.batches.lock();
        match &batches[0].ops[0] {
            UiOp::ReplaceTree { nodes, .. } => check_bind(&nodes[0], "k_commit"),
            _ => panic!("expected ReplaceTree"),
        }
        match &batches[1].ops[0] {
            UiOp::ReplaceTree { nodes, .. } => check_bind(&nodes[0], "k_mount"),
            _ => panic!("expected ReplaceTree"),
        }
    }
    check_bind(&bridge.settings_sections.lock()[0].nodes[0], "k_sec");
    check_bind(&bridge.opened_modals.lock()[0].body_nodes[0], "k_modal_body");
    check_bind(&bridge.opened_modals.lock()[0].footer_nodes[0], "k_modal_footer");
    match &bridge.gui_rules.lock()[0].action {
        sunrise_abi::ui::GuiMutationAction::Append { nodes, .. } => check_bind(&nodes[0], "k_append"),
        _ => panic!("expected Append"),
    }

    // Unloading plugin-a-reg must remove ALL registrations, leaving zero entries behind.
    runtime.unload_plugin("plugin-a-reg").expect("unload");
    assert!(bridge.templates.lock().is_empty());
    assert!(bridge.batches.lock().is_empty());
    assert!(bridge.commands.lock().is_empty());
    assert!(bridge.keybinds.lock().is_empty());
    assert!(bridge.chatbar_buttons.lock().is_empty());
    assert!(bridge.context_menu_items.lock().is_empty());
    assert!(bridge.settings_sections.lock().is_empty());
    assert!(bridge.opened_modals.lock().is_empty());
    assert!(bridge.endpoint_rules.lock().is_empty());
    assert!(bridge.gui_rules.lock().is_empty());
}

fn build_kv_component(plugin_id: &str, on_start_body: &str, on_stop_body: &str) -> Vec<u8> {
    let wat = format!(
        r#"(module
  (import "sunrise:plugin/host@0.4.0" "kv-get"
    (func $kv_get (param i32 i32 i32)))
  (import "sunrise:plugin/host@0.4.0" "kv-set"
    (func $kv_set (param i32 i32 i32 i32 i32)))
  (memory (export "memory") 1)
  (global $free (mut i32) (i32.const 4096))

  (data (i32.const 300) "victim_stopped")
  (data (i32.const 320) "true")
  (data (i32.const 340) "marker_key")
  (data (i32.const 360) "copied_key")

  (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    (local $ptr i32)
    (local.set $ptr (i32.and (i32.add (global.get $free) (i32.const 7)) (i32.const -8)))
    (global.set $free (i32.add (local.get $ptr) (local.get 3)))
    (local.get $ptr))

  (func (export "sunrise:plugin/lifecycle@0.4.0#on-start") (result i32)
    {on_start_body}
    (i32.const 640))

  (func (export "sunrise:plugin/lifecycle@0.4.0#on-stop")
    {on_stop_body})

  (func (export "sunrise:plugin/lifecycle@0.4.0#on-setting-change")
    (param i32 i32 i32 i32) (result i32) unreachable)
  (func (export "sunrise:plugin/events@0.4.0#on-gateway-event")
    (param i32 i32 i32 i32 i32 i32 i64 i32) (result i32) unreachable)
  (func (export "sunrise:plugin/events@0.4.0#on-rest-request")
    (param i32 i32 i32 i32 i32 i32 i32 i32 i32) (result i32) unreachable)
  (func (export "sunrise:plugin/events@0.4.0#on-rest-response")
    (param i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32) (result i32) unreachable)
  (func (export "sunrise:plugin/events@0.4.0#on-ui-event")
    (param i32 i32 i32 i32 i64 i32 i64 i32 i64 i32 i64) (result i32) unreachable)
  (func (export "sunrise:plugin/events@0.4.0#on-command")
    (param i32 i32 i32 i64 i32 i64 i32 i32) (result i32) unreachable)
  (func (export "sunrise:plugin/events@0.4.0#fit-menu-item")
    (param i32 i32 i32 i32 i64 i32 i64 i32 i64 i32 i64) (result i32) unreachable)
)"#
    );
    with_info(compile_wat_component(&wat), info_of(plugin_id))
}

fn build_core_plugin_with_id(id: &str) -> Vec<u8> {
    let wat = r#"(module (func (export "sunrise_on_start") (result i32) (i32.const 0)))"#;
    with_info(wat::parse_str(wat).expect("core wasm wat"), info_of(id))
}

#[test]
fn wasm_host_rejects_mismatched_component_plugin_id_without_unloading_victim() {
    let (runtime, bridge, _frames) = make_runtime();

    let victim_bytes = build_kv_component(
        "victim-plugin",
        "",
        r#"(call $kv_set
            (i32.const 300) (i32.const 14)
            (i32.const 320) (i32.const 4)
            (i32.const 832))"#,
    );
    let spoof_component_bytes = build_kv_component(
        "victim-plugin",
        r#"(call $kv_get (i32.const 340) (i32.const 10) (i32.const 800))
        (if (i32.load8_u (i32.const 800))
          (then
            (call $kv_set
              (i32.const 360) (i32.const 10)
              (i32.load (i32.const 804)) (i32.load (i32.const 808))
              (i32.const 832))))"#,
        "",
    );

    let victim_broker = PermissionBroker::from_scopes("victim-plugin", &["storage:kv"]).unwrap();
    runtime
        .wasm_host()
        .load_wasm_plugin_bytes(victim_broker, &victim_bytes)
        .unwrap();
    bridge
        .kv_set("victim-plugin", "marker_key", "\"victim-canary-value\"", None)
        .unwrap();

    // Untrusted component has broker plugin_id "untrusted-plugin" but the file says "victim-plugin".
    let untrusted_broker =
        PermissionBroker::from_scopes("untrusted-plugin", &["storage:kv"]).unwrap();
    let res = runtime
        .wasm_host()
        .load_wasm_plugin_bytes(untrusted_broker, &spoof_component_bytes);
    assert!(
        matches!(res, Err(RuntimeError::Wasm(_))),
        "a mismatched id must be rejected with RuntimeError::Wasm, got: {res:?}"
    );
    assert_eq!(runtime.wasm_host().loaded_plugin_ids(), vec!["victim-plugin".to_owned()]);
    assert_eq!(bridge.kv_get("victim-plugin", "victim_stopped").unwrap(), None);
    assert_eq!(bridge.kv_get("victim-plugin", "copied_key").unwrap(), None);
    assert_eq!(
        bridge.kv_get("victim-plugin", "marker_key").unwrap().as_deref(),
        Some("\"victim-canary-value\"")
    );

    // Explicit unload confirms victim-plugin was still alive and its on-stop hook runs.
    runtime.unload_plugin("victim-plugin").unwrap();
    assert_eq!(
        bridge.kv_get("victim-plugin", "victim_stopped").unwrap().as_deref(),
        Some("true")
    );
}

#[test]
fn wasm_host_rejects_mismatched_core_plugin_id_and_invalid_broker_ids() {
    let (runtime, bridge, _frames) = make_runtime();

    let victim_bytes = build_kv_component(
        "victim-plugin",
        "",
        r#"(call $kv_set
            (i32.const 300) (i32.const 14)
            (i32.const 320) (i32.const 4)
            (i32.const 832))"#,
    );
    let spoof_core_bytes = build_core_plugin_with_id("victim-plugin");

    let victim_broker = PermissionBroker::from_scopes("victim-plugin", &["storage:kv"]).unwrap();
    runtime
        .wasm_host()
        .load_wasm_plugin_bytes(victim_broker, &victim_bytes)
        .unwrap();

    // Untrusted core module has broker plugin_id "untrusted-plugin" but the file says "victim-plugin".
    let untrusted_broker =
        PermissionBroker::from_scopes("untrusted-plugin", &["storage:kv"]).unwrap();
    let res = runtime
        .wasm_host()
        .load_wasm_plugin_bytes(untrusted_broker, &spoof_core_bytes);
    assert!(
        matches!(res, Err(RuntimeError::Wasm(_))),
        "a mismatched core id must be rejected with RuntimeError::Wasm, got: {res:?}"
    );
    assert_eq!(runtime.wasm_host().loaded_plugin_ids(), vec!["victim-plugin".to_owned()]);
    assert_eq!(bridge.kv_get("victim-plugin", "victim_stopped").unwrap(), None);

    // Empty or syntactically unsafe host-assigned broker plugin IDs must be rejected for both formats.
    for invalid_id in ["", "../escape", "-leading", "a/b", "has space"] {
        let bad_broker = PermissionBroker::from_scopes(invalid_id, &[]).unwrap();
        assert!(
            matches!(
                runtime.wasm_host().load_wasm_plugin_bytes(bad_broker.clone(), &victim_bytes),
                Err(RuntimeError::Wasm(_))
            ),
            "component load with invalid broker id {invalid_id:?} must fail"
        );
        assert!(
            matches!(
                runtime.wasm_host().load_wasm_plugin_bytes(bad_broker, &spoof_core_bytes),
                Err(RuntimeError::Wasm(_))
            ),
            "core load with invalid broker id {invalid_id:?} must fail"
        );
    }
    assert_eq!(runtime.wasm_host().loaded_plugin_ids(), vec!["victim-plugin".to_owned()]);
}

const LATE_COMMANDS: &str = r#"
    const add = (name, reply, more = () => {}) => ctx.commands.register(
        JSON.stringify({ plugin_id: "", name, description: name, options: [] }),
        (raw) => {
            more();
            return JSON.stringify({ ok: true, reply_text: `${reply} in ${JSON.parse(raw).channel_id}`, send_content: null });
        },
    );
"#;

fn late_command_plugin(setup: &str) -> String {
    format!("globalThis.__sunrise_register({{ start(ctx) {{ {LATE_COMMANDS} {setup} }} }});")
}

fn reply(runtime: &SunriseRuntime, input: &str) -> Option<String> {
    let result = runtime.execute_command(input, Some(7), None).expect(input)?;
    result.reply_text
}

fn command_names(runtime: &SunriseRuntime) -> Vec<String> {
    runtime.list_commands().into_iter().map(|command| command.name).collect()
}

#[test]
fn commands_registered_after_start_run() {
    let (runtime, bridge, _frames) = make_runtime();
    let source = late_command_plugin(
        r#"
        add("first", "first");
        ctx.slots.onEvent(1, () => add("Second", "second", () => add("third", "third")));
        "#,
    );
    let perms = PluginPermission::COMMANDS | PluginPermission::UI_SLOTS;
    runtime.load_js_plugin(manifest("late", false, perms), &source, "index.js").unwrap();
    assert_eq!(command_names(&runtime), ["first"]);
    assert!(runtime.find_command("/second").is_none());

    runtime.dispatch_ui_event("late", 1, UiEvent::Click).unwrap();
    assert_eq!(command_names(&runtime), ["first", "second"]);
    assert!(runtime.find_command("/second").is_some());
    assert_eq!(reply(&runtime, "/first").as_deref(), Some("first in 7"));
    assert_eq!(reply(&runtime, "/second").as_deref(), Some("second in 7"));

    assert_eq!(command_names(&runtime), ["first", "second", "third"]);
    assert_eq!(reply(&runtime, "/third").as_deref(), Some("third in 7"));
    assert_eq!(bridge.commands.lock().len(), 3);

    runtime.unload_plugin("late").unwrap();
    assert!(command_names(&runtime).is_empty());
    assert!(bridge.commands.lock().is_empty());
    assert_eq!(reply(&runtime, "/second"), None);
}

#[test]
fn commands_can_be_replaced_after_start() {
    let (runtime, bridge, _frames) = make_runtime();
    let source = late_command_plugin(
        r#"
        add("one", "old one");
        add("two", "old two");
        ctx.slots.onEvent(1, () => {
            ctx.commands.unregisterAll();
            add("one", "new one");
        });
        ctx.slots.onEvent(2, () => ctx.commands.unregisterAll());
        ctx.slots.onEvent(3, () => add("two words", "never"));
        "#,
    );
    let perms = PluginPermission::COMMANDS | PluginPermission::UI_SLOTS;
    runtime.load_js_plugin(manifest("late", false, perms), &source, "index.js").unwrap();
    let click = |handler| runtime.dispatch_ui_event("late", handler, UiEvent::Click);

    click(1).unwrap();
    assert_eq!(command_names(&runtime), ["one"]);
    assert_eq!(reply(&runtime, "/one").as_deref(), Some("new one in 7"));
    assert_eq!(reply(&runtime, "/two"), None);

    click(2).unwrap();
    assert!(command_names(&runtime).is_empty());
    assert!(bridge.commands.lock().is_empty());

    assert!(click(3).is_err());
    assert!(command_names(&runtime).is_empty());
    assert!(bridge.commands.lock().is_empty());

    click(1).unwrap();
    assert_eq!(reply(&runtime, "/one").as_deref(), Some("new one in 7"));
}

#[test]
fn a_refused_late_command_leaves_the_old_one_alone() {
    let (runtime, bridge, _frames) = make_runtime();
    let source = late_command_plugin(
        r#"
        add("one", "old one");
        ctx.slots.onEvent(1, () => {
            const choices = Array.from({ length: 26 }, (_, i) => ({ name: `${i}`, value: `${i}` }));
            const option = { name: "pick", description: "Pick", option_type: "String", required: true, choices };
            const command = { plugin_id: "", name: "one", description: "Too many choices", options: [option] };
            ctx.commands.register(JSON.stringify(command), () => { throw new Error("never"); });
        });
        "#,
    );
    let perms = PluginPermission::COMMANDS | PluginPermission::UI_SLOTS;
    runtime.load_js_plugin(manifest("late", false, perms), &source, "index.js").unwrap();
    let error = runtime.dispatch_ui_event("late", 1, UiEvent::Click).unwrap_err();
    assert!(error.to_string().contains("choices"), "{error}");
    assert_eq!(reply(&runtime, "/one").as_deref(), Some("old one in 7"));
    assert_eq!(bridge.commands.lock().len(), 1);
    assert_eq!(runtime.list_commands()[0].description, "one");
}

#[test]
fn late_commands_go_with_the_plugin_that_registered_them() {
    let (runtime, bridge, _frames) = make_runtime();
    let version = |text: &str| {
        late_command_plugin(&format!(
            r#"
            ctx.slots.onEvent(1, () => add("which", "{text}"));
            return () => add("goodbye", "{text}");
            "#
        ))
    };
    let perms = PluginPermission::COMMANDS | PluginPermission::UI_SLOTS;
    runtime.load_js_plugin(manifest("late", false, perms), &version("v1"), "index.js").unwrap();
    runtime.load_js_plugin(manifest("other", false, perms), &late_command_plugin(r#"add("other", "other")"#), "index.js").unwrap();
    runtime.dispatch_ui_event("late", 1, UiEvent::Click).unwrap();
    assert_eq!(reply(&runtime, "/which").as_deref(), Some("v1 in 7"));

    runtime.reload_js_plugin("late", &version("v2"), "index.js").unwrap();
    assert_eq!(command_names(&runtime), ["other"]);
    runtime.dispatch_ui_event("late", 1, UiEvent::Click).unwrap();
    assert_eq!(reply(&runtime, "/which").as_deref(), Some("v2 in 7"));

    runtime.unload_plugin("late").unwrap();
    assert_eq!(command_names(&runtime), ["other"]);
    assert_eq!(bridge.commands.lock().len(), 1);
    assert_eq!(reply(&runtime, "/other").as_deref(), Some("other in 7"));
}

#[test]
fn late_commands_need_the_permission() {
    let (runtime, bridge, _frames) = make_runtime();
    let source = late_command_plugin(r#"ctx.slots.onEvent(1, () => add("nope", "nope"));"#);
    let without = manifest("late", false, PluginPermission::UI_SLOTS);
    runtime.load_js_plugin(without, &source, "index.js").unwrap();
    assert!(runtime.dispatch_ui_event("late", 1, UiEvent::Click).is_err());
    assert!(command_names(&runtime).is_empty());
    assert!(bridge.commands.lock().is_empty());
}

#[test]
fn forgotten_click_handlers_free_their_memory() {
    let (runtime, _bridge, _frames) = make_runtime();
    let source = r#"
        globalThis.__sunrise_register({
            start(ctx) {
                globalThis.clicks = [];
                globalThis.next = 10;
                const draw = (id) => {
                    const data = "x".repeat(1000) + id;
                    ctx.slots.onEvent(id, () => clicks.push(data.length));
                };
                draw(1);
                ctx.slots.onEvent(2, () => {
                    for (let i = 0; i < 200; i++) {
                        draw(next);
                        if (next > 20) ctx.slots.offEvent(next - 10);
                        next++;
                    }
                });
                ctx.slots.onEvent(3, () => {
                    ctx.slots.offEvent(3);
                    ctx.slots.offEvent(3);
                    ctx.slots.offEvent(999999);
                    clicks.push("once");
                });
            }
        });
    "#;
    let perms = PluginPermission::UI_SLOTS;
    runtime.load_js_plugin(manifest("drawer", false, perms), source, "index.js").unwrap();
    let click = |handler| runtime.dispatch_ui_event("drawer", handler, UiEvent::Click).unwrap();
    let eval = |script: &str| runtime.js_host().eval_plugin_script("drawer", script).unwrap();
    let memory = || {
        let statuses = runtime.js_statuses();
        statuses.iter().find(|status| status.id == "drawer").unwrap().memory_used_bytes
    };

    (0..10).for_each(|_| click(2));
    let before = memory();
    (0..200).for_each(|_| click(2));
    let grown = memory().saturating_sub(before);
    assert!(grown < 100_000, "{grown} bytes more after 40,000 drawings");
    assert_eq!(eval("Object.keys(__sunrise_ui_handlers).length"), "14");

    click(1);
    click(3);
    click(3);
    let last: u32 = eval("next - 1").parse().unwrap();
    click(last);
    click(last - 100);
    assert_eq!(eval("clicks"), r#"[1001,"once",1005]"#);
}

#[test]
fn nothing_is_left_of_a_plugin_whose_command_is_refused() {
    let (runtime, bridge, _frames) = make_runtime();
    let good = late_command_plugin(r#"add("one", "one");"#);
    let bad = late_command_plugin(r#"add("two", "two"); add("not valid", "never");"#);
    let plugin = || manifest("late", false, PluginPermission::COMMANDS);

    assert!(runtime.load_js_plugin(plugin(), &bad, "index.js").is_err());
    assert!(command_names(&runtime).is_empty());
    assert!(bridge.commands.lock().is_empty());

    runtime.load_js_plugin(plugin(), &good, "index.js").unwrap();
    assert_eq!(reply(&runtime, "/one").as_deref(), Some("one in 7"));
    assert!(runtime.reload_js_plugin("late", &bad, "index.js").is_err());
    assert!(command_names(&runtime).is_empty());
    assert!(bridge.commands.lock().is_empty());

    runtime.load_js_plugin(plugin(), &good, "index.js").unwrap();
    assert_eq!(reply(&runtime, "/one").as_deref(), Some("one in 7"));
}

#[test]
fn a_plugin_can_draw_clickable_rows_for_weeks() {
    let (runtime, bridge, _frames) = make_runtime();
    let sdk = concat!(env!("CARGO_MANIFEST_DIR"), "/../../plugins/dist/sdk.js");
    let sdk = std::fs::read_to_string(sdk).expect("bun run build in plugins/ first");
    runtime.js_host().register_virtual_module("@sunrise/sdk", sdk);
    let source = r#"
        import { definePlugin, ui } from "@sunrise/sdk";
        globalThis.clicks = [];
        export default definePlugin({
            id: "drawer",
            name: "Drawer",
            description: "",
            permissions: ["UI_SLOTS"],
            start(ctx) {
                const draw = (id) => ui.row({ tooltip: "Translate", onClick: () => clicks.push(id) }, ui.icon("Language"));
                for (const place of ["msg-bar-", "message-content-", "member-row-"]) ctx.gui.decorate(place, draw);
            },
        });
    "#;
    runtime.load_js_plugin(manifest("drawer", false, PluginPermission::UI_SLOTS), source, "index.js").unwrap();
    let added = bridge.decorator_calls.lock().clone();
    let decorators: Vec<u32> = added.iter().map(|call| call.rsplit(':').next().unwrap().parse().unwrap()).collect();
    assert_eq!(decorators.len(), 3);
    let ask = |decorator: u32, ids: std::ops::Range<u64>| {
        let ids: Vec<String> = ids.map(|id| id.to_string()).collect();
        let event = UiEvent::Submit(serde_json::to_string(&ids).unwrap());
        runtime.dispatch_ui_event("drawer", decorator, event).unwrap();
    };
    let memory = || runtime.js_statuses()[0].memory_used_bytes;

    let first = 1_300_000_000_000_000_000;
    for batch in 0..1500 {
        ask(decorators[batch as usize % 3], first + batch * 16..first + (batch + 1) * 16);
    }
    assert!(memory() < 12 * 1024 * 1024, "{} bytes", memory());

    let rows = std::mem::take(&mut *bridge.drawn_rows.lock());
    for (_, handler) in rows.iter().rev().take(1024) {
        runtime.dispatch_ui_event("drawer", handler.unwrap(), UiEvent::Click).unwrap();
    }
    let clicked = runtime.js_host().eval_plugin_script("drawer", "String(new Set(clicks).size)").unwrap();
    assert_eq!(clicked, "1024");
}

#[test]
fn a_plugin_that_takes_all_the_memory_is_stopped_and_can_be_loaded_again() {
    let (runtime, _bridge, _frames) = make_runtime();
    let source = r#"
        globalThis.__sunrise_register({
            start(ctx) {
                globalThis.last = null;
                ctx.slots.onEvent(1, () => { for (;;) last = { last }; });
                ctx.slots.onEvent(2, () => {
                    for (;;) {
                        try { last = { last, text: `text ${last}`.repeat(20) }; } catch {}
                    }
                });
                ctx.slots.onEvent(3, () => { last ??= "fine"; });
            }
        });
    "#;
    let load = || runtime.load_js_plugin(manifest("hog", false, PluginPermission::UI_SLOTS), source, "index.js");
    let click = |handler| runtime.dispatch_ui_event("hog", handler, UiEvent::Click);
    let other = r#"globalThis.__sunrise_register({ start(ctx) { ctx.slots.onEvent(3, () => {}); } });"#;
    let perms = PluginPermission::UI_SLOTS;
    runtime.load_js_plugin(manifest("other", false, perms), other, "index.js").unwrap();

    for greedy in [1, 2] {
        load().unwrap();
        click(3).unwrap();
        let is_full = |error: RuntimeError| matches!(error, RuntimeError::MemoryLimitExceeded { .. });
        assert!((0..100).any(|_| click(greedy).is_err_and(is_full)));
        assert!(click(3).is_err_and(is_full));
        assert!(click(3).is_err_and(is_full));
        runtime.dispatch_ui_event("other", 3, UiEvent::Click).unwrap();
        runtime.unload_plugin("hog").unwrap();
    }
    load().unwrap();
    click(3).unwrap();
}

#[test]
fn garbage_does_not_count_against_a_plugin() {
    let (runtime, _bridge, _frames) = make_runtime();
    let source = r#"
        globalThis.__sunrise_register({
            start(ctx) {
                const text = () => Array.from({ length: 1000 }, (_, i) => `text ${i}`);
                globalThis.kept = Array.from({ length: 160 }, text);
                ctx.slots.onEvent(1, () => {
                    for (let i = 0; i < 5; i++) {
                        const circle = { text: text() };
                        circle.circle = circle;
                    }
                });
            }
        });
    "#;
    runtime.load_js_plugin(manifest("busy", false, PluginPermission::UI_SLOTS), source, "index.js").unwrap();
    let used = runtime.js_statuses()[0].memory_used_bytes;
    assert!(used > 11 * 1024 * 1024, "{used} bytes");
    for round in 0..200 {
        if let Err(error) = runtime.dispatch_ui_event("busy", 1, UiEvent::Click) {
            panic!("round {round}: {error}");
        }
    }
}

#[test]
fn running_out_of_memory_never_crashes() {
    let source = r#"
        import { definePlugin, ui } from "@sunrise/sdk";
        const kept = [];
        class Row {
            #id;
            constructor(id) { this.#id = id; this.tags = new Set([id]); }
            get name() { return `row ${this.#id}`; }
        }
        export default definePlugin({
            id: "small",
            name: "Small",
            description: "",
            permissions: ["UI_SLOTS"],
            start(ctx) {
                ctx.slots.onEvent(1, () => {
                    const rows = Array.from({ length: 30 }, (_, i) => new Row(i));
                    for (const row of rows) ctx.gui.append("place", ui.row({ onClick: () => row }, ui.text(row.name)), row.name);
                    const text = JSON.stringify(rows.map((row) => ({ ...row, name: row.name, more: [[], {}] })));
                    kept.push(rows, JSON.parse(text), text.split(","), new Map(rows.map((row) => [row.name, () => row])));
                    Promise.resolve(text).then((text) => kept.push(text.replace(/row/g, "a longer name")));
                });
            },
        });
    "#;
    let mut stopped = 0;
    for limit in (400_000..1_600_000).step_by(12_000) {
        let mut config = RuntimeConfig::default();
        config.js.third_party_memory_limit_bytes = limit;
        let (runtime, _bridge, _frames) = make_runtime_with(config);
        let plugin = manifest("small", false, PluginPermission::UI_SLOTS);
        if runtime.load_js_plugin(plugin, source, "index.js").is_err() {
            continue;
        }
        let clicks = (0..60).map(|_| runtime.dispatch_ui_event("small", 1, UiEvent::Click));
        stopped += usize::from(clicks.filter(Result::is_err).count() > 0);
        runtime.unload_plugin("small").unwrap();
    }
    assert!(stopped > 30, "only {stopped} ran out of memory");
}

#[test]
fn undoing_a_command_leaves_the_others() {
    let (runtime, bridge, _frames) = make_runtime();
    let source = r#"
        import { createSunriseClient, definePlugin } from "@sunrise/sdk";
        export default definePlugin({
            id: "undo",
            name: "Undo",
            description: "",
            permissions: ["COMMANDS", "UI_SLOTS"],
            start(ctx) {
                const add = (name, reply, { commands } = ctx) =>
                    commands.register({ name, description: name, options: [] }, () => reply);
                const other = createSunriseClient();
                const undo = [add("one", "one"), add("two", "two"), add("gone", "gone")];
                undo[2]();
                ctx.slots.onEvent(1, () => undo[0]());
                ctx.slots.onEvent(2, () => {
                    const old = undo[1];
                    undo[1] = add("two", "new two");
                    old();
                    undo.push(add("three", "three", other));
                });
                ctx.slots.onEvent(3, () => undo[1]());
            },
        });
    "#;
    let perms = PluginPermission::COMMANDS | PluginPermission::UI_SLOTS;
    runtime.load_js_plugin(manifest("undo", false, perms), source, "index.js").unwrap();
    let click = |handler| runtime.dispatch_ui_event("undo", handler, UiEvent::Click).unwrap();

    assert_eq!(command_names(&runtime), ["one", "two"]);
    click(1);
    click(1);
    assert_eq!(command_names(&runtime), ["two"]);
    assert_eq!(reply(&runtime, "/two").as_deref(), Some("two"));
    click(2);
    assert_eq!(command_names(&runtime), ["three", "two"]);
    assert_eq!(reply(&runtime, "/two").as_deref(), Some("new two"));
    click(3);
    assert_eq!(command_names(&runtime), ["three"]);
    assert_eq!(reply(&runtime, "/three").as_deref(), Some("three"));
    assert_eq!(bridge.commands.lock().len(), 1);
}

#[test]
fn plugin_svg_scoping_and_quotas_block_hijacking_and_host_memory_exhaustion() {
    let (runtime, bridge, _frames) = make_runtime();
    let perms = PluginPermission::UI_SLOTS;

    // 1. Compliant victim plugin registers its own icon.
    let victim_script = r#"
        globalThis.__sunrise_register({
            start(ctx) {
                const p = ctx.gui.registerSvgIcon("badge", '<svg id="victim-badge"/>');
                if (p !== "sunrise/icons/victim/badge.svg") {
                    throw new Error("unexpected normalized path: " + p);
                }
            }
        });
    "#;
    runtime
        .load_js_plugin(manifest("victim", false, perms), victim_script, "victim.js")
        .expect("load victim plugin");
    assert_eq!(
        bridge
            .svg_assets
            .lock()
            .get(&("victim".to_owned(), "sunrise/icons/victim/badge.svg".to_owned()))
            .map(Vec::as_slice),
        Some(b"<svg id=\"victim-badge\"/>".as_slice())
    );

    // 2. Malicious plugin attempts cross-plugin overwrite, built-in icon hijack,
    //    traversal, 1 MiB loop exhaustion, and 32 KiB overwrite loop exceeding 512 KiB.
    let evil_script = r#"
        globalThis.__sunrise_register({
            start(ctx) {
                const mustFail = (label, fn) => {
                    try {
                        fn();
                    } catch (e) {
                        return String(e);
                    }
                    throw new Error("expected failure for: " + label);
                };

                const e1 = mustFail("cross-plugin overwrite", () => {
                    ctx.gui.registerSvgAsset("sunrise/icons/victim/badge.svg", '<svg id="hijacked-victim"/>');
                });
                if (!e1.includes("invalid argument")) throw new Error("unexpected e1: " + e1);

                const e2 = mustFail("builtin icon hijack", () => {
                    ctx.gui.registerSvgIcon("icons/Download.svg", '<svg id="hijacked-builtin"/>');
                });
                if (!e2.includes("invalid argument")) throw new Error("unexpected e2: " + e2);

                const e3 = mustFail("traversal", () => {
                    ctx.gui.registerSvgAsset("sunrise/icons/evil/../victim/badge.svg", '<svg/>');
                });
                if (!e3.includes("invalid argument")) throw new Error("unexpected e3: " + e3);

                const chunk = "<svg>" + " ".repeat(1024 * 1024) + "</svg>";
                for (let i = 0; i < 24; i++) {
                    const err = mustFail("1 MiB loop " + i, () => {
                        ctx.gui.registerSvgAsset("sunrise/icons/evil/leak.svg", chunk);
                    });
                    if (!err.includes("quota exceeded")) throw new Error("unexpected 1MiB err: " + err);
                }

                // Compliant self-scoped registration still works.
                const okPath = ctx.gui.registerSvgIcon("ok-icon", '<svg id="evil-ok"/>');
                if (okPath !== "sunrise/icons/evil/ok-icon.svg") {
                    throw new Error("unexpected okPath: " + okPath);
                }

                // Trigger live post-load overwrite quota exhaustion on click.
                ctx.slots.onEvent(1, () => {
                    let hitQuota = false;
                    for (let i = 0; i < 20; i++) {
                        const pad = "a".repeat(48 * 1024);
                        try {
                            ctx.gui.registerSvgAsset("sunrise/icons/evil/leak.svg", `<svg id="${i}">${pad}</svg>`);
                        } catch (e) {
                            if (String(e).includes("quota exceeded")) {
                                hitQuota = true;
                                break;
                            }
                            throw e;
                        }
                    }
                    if (!hitQuota) {
                        throw new Error("expected lifetime quota exceeded");
                    }
                });
            }
        });
    "#;
    runtime
        .load_js_plugin(manifest("evil", false, perms), evil_script, "evil.js")
        .expect("load evil plugin");
    runtime
        .dispatch_ui_event("evil", 1, UiEvent::Click)
        .expect("quota test click");

    // Verify zero foreign paths reached HostBridge::register_svg_asset and victim is intact.
    {
        let assets = bridge.svg_assets.lock();
        for (pid, path) in assets.keys() {
            assert!(
                path.starts_with(&format!("sunrise/icons/{pid}/")),
                "foreign path reached bridge: plugin={pid} path={path}"
            );
        }
        assert_eq!(
            assets
                .get(&("victim".to_owned(), "sunrise/icons/victim/badge.svg".to_owned()))
                .map(Vec::as_slice),
            Some(b"<svg id=\"victim-badge\"/>".as_slice())
        );
    }

    // Unloading evil does not remove victim's asset.
    runtime.unload_plugin("evil").expect("unload evil");
    assert_eq!(
        bridge
            .svg_assets
            .lock()
            .get(&("victim".to_owned(), "sunrise/icons/victim/badge.svg".to_owned()))
            .map(Vec::as_slice),
        Some(b"<svg id=\"victim-badge\"/>".as_slice())
    );
}

#[test]
fn js_mount_template_requires_store_read_for_store_fields_and_gates_evaluator() {
    let (runtime, bridge, _frames) = make_runtime();

    bridge.users.lock().insert(
        42,
        UserRecord {
            id: 42,
            username: "canary_user".to_owned(),
            discriminator: "0".to_owned(),
            global_name: Some("Canary".to_owned()),
            avatar: None,
            bot: false,
            public_flags: 0,
        },
    );
    bridge.messages.lock().insert(
        1001,
        MessageRecord {
            id: 1001,
            channel_id: 200,
            guild_id: Some(1),
            author_id: 42,
            content: "secret".to_owned(),
            timestamp: "2026-01-01T00:00:00Z".to_owned(),
            edited_timestamp: None,
            message_type: 0,
            deleted: false,
            referenced_message_id: None,
            attachments_json: "[]".to_owned(),
            embeds_json: "[]".to_owned(),
            received_at_ms: Some(0),
        },
    );

    // 1. UI_SLOTS-only plugin mounting a template with StoreField during start() is rejected.
    let ui_only_store_script = r#"
        globalThis.__sunrise_register({
            start(ctx) {
                ctx.slots.mountTemplate(JSON.stringify({
                    plugin_id: "ui-only-plugin",
                    slot_id: "message_header",
                    when_expr: { Eq: [{ StoreField: "author.username" }, { Const: { Str: "canary_user" } }] },
                    badge_text: { StoreField: "author.username" },
                    fg_expr: null,
                    bg_expr: null,
                    classes: [],
                    style: {},
                    on_click: null,
                    children: [],
                    intrinsic_size: null
                }));
            }
        });
    "#;
    let err = runtime
        .load_js_plugin(
            manifest("ui-only-plugin", false, PluginPermission::UI_SLOTS),
            ui_only_store_script,
            "ui_only.js",
        )
        .expect_err("UI_SLOTS-only plugin must be rejected when mounting StoreField template");
    assert!(
        err.to_string().contains("STORE_READ"),
        "expected STORE_READ permission error, got: {err}"
    );
    assert!(
        runtime
            .slots()
            .evaluate_slot("message_header", 1001, Some(bridge.as_ref()))
            .is_empty(),
        "rejected template must not evaluate or leak store data"
    );
    let mut scratch = TemplateScratch::default();
    assert!(
        !runtime
            .slots()
            .evaluate_templates_fast("message_header", 1001, Some(bridge.as_ref()), &mut scratch),
        "rejected template must not evaluate in fast path"
    );

    // 2. UI_SLOTS-only plugin with nested/unknown/children StoreField is also rejected,
    //    while Const/Meta/Setting templates succeed (both during start() and live in event handler).
    let ui_only_mixed_script = r#"
        globalThis.__sunrise_register({
            start(ctx) {
                const blocked = [
                    {
                        plugin_id: "ui-only-safe",
                        slot_id: "message_header",
                        when_expr: { Not: { Eq: [{ StoreField: "unknown.future_field" }, { Const: { Str: "x" } }] } },
                        badge_text: null,
                        fg_expr: null,
                        bg_expr: null,
                        classes: [],
                        style: {},
                        on_click: null,
                        children: [],
                        intrinsic_size: null
                    },
                    {
                        plugin_id: "ui-only-safe",
                        slot_id: "message_header",
                        when_expr: null,
                        badge_text: null,
                        fg_expr: null,
                        bg_expr: null,
                        classes: [],
                        style: {},
                        on_click: null,
                        children: [{
                            widget_type: { Text: "" },
                            text_expr: { Concat: [{ Const: { Str: "u:" } }, { StoreField: "author.username" }] },
                            fg_expr: null,
                            bg_expr: null,
                            style: {},
                            classes: []
                        }],
                        intrinsic_size: null
                    }
                ];
                for (const tpl of blocked) {
                    let failed = false;
                    try {
                        ctx.slots.mountTemplate(JSON.stringify(tpl));
                    } catch (e) {
                        if (String(e).includes("STORE_READ")) {
                            failed = true;
                        } else {
                            throw e;
                        }
                    }
                    if (!failed) {
                        throw new Error("expected STORE_READ permission error");
                    }
                }

                // Const/Meta/Setting-only template succeeds with UI_SLOTS only.
                ctx.slots.mountTemplate(JSON.stringify({
                    plugin_id: "ui-only-safe",
                    slot_id: "safe_slot",
                    when_expr: { Const: { Bool: true } },
                    badge_text: { Concat: [{ Const: { Str: "ok:" } }, { Meta: "k" }, { Setting: "s" }] },
                    fg_expr: null,
                    bg_expr: null,
                    classes: [],
                    style: {},
                    on_click: 1,
                    children: [],
                    intrinsic_size: null
                }));

                // Also verify live (non-staging) mountTemplate rejects StoreField.
                ctx.slots.onEvent(1, () => {
                    let failed = false;
                    try {
                        ctx.slots.mountTemplate(JSON.stringify({
                            plugin_id: "ui-only-safe",
                            slot_id: "live_slot",
                            when_expr: null,
                            badge_text: { StoreField: "author.username" },
                            fg_expr: null,
                            bg_expr: null,
                            classes: [],
                            style: {},
                            on_click: null,
                            children: [],
                            intrinsic_size: null
                        }));
                    } catch (e) {
                        if (String(e).includes("STORE_READ")) {
                            failed = true;
                        } else {
                            throw e;
                        }
                    }
                    if (!failed) {
                        throw new Error("expected live STORE_READ permission error");
                    }
                });
            }
        });
    "#;
    runtime
        .slots()
        .meta_store()
        .set_meta_value("ui-only-safe", 1001, "k", ExprValue::Str("m".to_owned()))
        .unwrap();
    runtime
        .slots()
        .meta_store()
        .set_setting_value("ui-only-safe", "s", ExprValue::Str("v".to_owned()));
    runtime
        .load_js_plugin(
            manifest("ui-only-safe", false, PluginPermission::UI_SLOTS),
            ui_only_mixed_script,
            "ui_only_safe.js",
        )
        .expect("Const/Meta/Setting template should succeed for UI_SLOTS-only plugin");
    runtime
        .dispatch_ui_event("ui-only-safe", 1, UiEvent::Click)
        .expect("live mountTemplate rejection check");
    assert!(
        runtime
            .slots()
            .evaluate_slot("live_slot", 1001, Some(bridge.as_ref()))
            .is_empty()
    );
    let safe_results = runtime
        .slots()
        .evaluate_slot("safe_slot", 1001, Some(bridge.as_ref()));
    assert_eq!(safe_results.len(), 1);
    match &safe_results[0] {
        SlotEvalResult::Template(t) => assert_eq!(t.text, "ok:mv"),
        other => panic!("expected rendered template, got {other:?}"),
    }

    // 3. Plugin with UI_SLOTS | STORE_READ can mount and evaluate StoreField templates.
    let authorized_script = r#"
        globalThis.__sunrise_register({
            start(ctx) {
                ctx.slots.mountTemplate(JSON.stringify({
                    plugin_id: "store-reader-plugin",
                    slot_id: "authorized_slot",
                    when_expr: { Eq: [{ StoreField: "author.username" }, { Const: { Str: "canary_user" } }] },
                    badge_text: { StoreField: "author.username" },
                    fg_expr: null,
                    bg_expr: null,
                    classes: [],
                    style: {},
                    on_click: null,
                    children: [],
                    intrinsic_size: null
                }));
            }
        });
    "#;
    runtime
        .load_js_plugin(
            manifest(
                "store-reader-plugin",
                false,
                PluginPermission::UI_SLOTS | PluginPermission::STORE_READ,
            ),
            authorized_script,
            "store_reader.js",
        )
        .expect("UI_SLOTS | STORE_READ plugin should mount StoreField template");
    let auth_results = runtime
        .slots()
        .evaluate_slot("authorized_slot", 1001, Some(bridge.as_ref()));
    assert_eq!(auth_results.len(), 1);
    match &auth_results[0] {
        SlotEvalResult::Template(t) => assert_eq!(t.text, "canary_user"),
        other => panic!("expected rendered template, got {other:?}"),
    }
    assert!(runtime.slots().evaluate_templates_fast(
        "authorized_slot",
        1001,
        Some(bridge.as_ref()),
        &mut scratch,
    ));
    assert_eq!(scratch.text, "canary_user");

    // 4. Defense-in-depth: SlotEvaluator::mount_template defaults to allow_store_read = false,
    //    preventing store reads in both evaluate_slot and evaluate_templates_fast.
    let direct_tpl = TemplateDef {
        plugin_id: "direct-unprivileged".to_owned(),
        slot_id: "direct_slot".to_owned(),
        when_expr: Some(TemplateExpr::Const(ExprValue::Bool(true))),
        badge_text: Some(TemplateExpr::StoreField("author.username".to_owned())),
        ..TemplateDef::default()
    };
    runtime
        .slots()
        .mount_template(direct_tpl.clone())
        .expect("direct mount");
    let direct_results = runtime
        .slots()
        .evaluate_slot("direct_slot", 1001, Some(bridge.as_ref()));
    assert_eq!(direct_results.len(), 1);
    match &direct_results[0] {
        SlotEvalResult::Template(t) => assert_eq!(t.text, ""),
        other => panic!("expected rendered template, got {other:?}"),
    }
    assert!(runtime.slots().evaluate_templates_fast(
        "direct_slot",
        1001,
        Some(bridge.as_ref()),
        &mut scratch,
    ));
    assert_eq!(scratch.text, "");

    // Explicitly authorizing store access allows evaluating StoreField.
    runtime
        .slots()
        .mount_template_with_store_access(direct_tpl, true)
        .expect("authorized direct mount");
    let direct_auth_results = runtime
        .slots()
        .evaluate_slot("direct_slot", 1001, Some(bridge.as_ref()));
    assert_eq!(direct_auth_results.len(), 1);
    match &direct_auth_results[0] {
        SlotEvalResult::Template(t) => assert_eq!(t.text, "canary_user"),
        other => panic!("expected rendered template, got {other:?}"),
    }
}

#[test]
fn command_registry_rejects_cross_plugin_overwrite_and_allows_self_update() {
    let registry = CommandRegistry::new();
    let make_def = |plugin_id: &str, name: &str, description: &str| CommandDef {
        plugin_id: plugin_id.to_owned(),
        name: name.to_owned(),
        description: description.to_owned(),
        options: vec![],
    };
    let make_handler = |tag: &'static str| {
        Arc::new(move |_inv: &sunrise_abi::CommandInvocation| {
            Ok(sunrise_abi::CommandResult {
                ok: true,
                reply_text: Some(tag.to_owned()),
                send_content: None,
            })
        })
    };

    registry
        .register(make_def("victim-plugin", "ping", "victim v1"), make_handler("victim-v1"))
        .expect("victim register");

    for variant in ["ping", "PING", "/ping", " /PING "] {
        let err = registry
            .register(
                make_def("attacker-plugin", variant, "hijack"),
                make_handler("attacker"),
            )
            .expect_err("cross-plugin command overwrite must fail");
        assert!(
            matches!(err, RuntimeError::CommandTaken { .. }),
            "expected RuntimeError::CommandTaken for {variant:?}, got {err:?}"
        );
        assert!(
            err.to_string().contains("victim-plugin"),
            "error should mention owning plugin: {err}"
        );
    }

    // Original owner and handler remain intact.
    let listed = registry.list();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].plugin_id, "victim-plugin");
    assert_eq!(listed[0].description, "victim v1");
    let res = registry
        .parse_and_dispatch("/ping", Some(100), Some(200))
        .expect("dispatch")
        .expect("found");
    assert_eq!(res.reply_text.as_deref(), Some("victim-v1"));

    // Unregistering the rejected attacker plugin must not remove victim's command.
    registry.unregister_plugin("attacker-plugin");
    assert_eq!(registry.list().len(), 1);
    assert_eq!(registry.list()[0].plugin_id, "victim-plugin");

    // Same plugin can re-register and update its own command (including normalized variants).
    registry
        .register(make_def("victim-plugin", "/PING", "victim v2"), make_handler("victim-v2"))
        .expect("same-plugin update should succeed");
    let listed = registry.list();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].plugin_id, "victim-plugin");
    assert_eq!(listed[0].description, "victim v2");
    let res = registry
        .parse_and_dispatch("/ping", Some(100), Some(200))
        .expect("dispatch")
        .expect("found");
    assert_eq!(res.reply_text.as_deref(), Some("victim-v2"));
}

fn was_refused_ping(bridge: &TestBridge) -> bool {
    let refused = "command '/ping' is already registered by plugin 'victim-plugin'";
    let logs = bridge.logs.lock();
    logs.iter().any(|(id, _, message)| id == "attacker-plugin" && message == refused)
}

#[test]
fn runtime_rejects_cross_plugin_command_overwrite_on_load_and_preserves_victim() {
    let (runtime, bridge, _frames) = make_runtime();
    let perms = PluginPermission::COMMANDS;

    let victim_js = r#"
        globalThis.__sunrise_register({
            start(ctx) {
                ctx.commands.register(
                    JSON.stringify({
                        plugin_id: "",
                        name: "ping",
                        description: "Victim ping",
                        options: [{ name: "msg", description: "Message", option_type: "String", required: false }]
                    }),
                    (raw) => {
                        const inv = JSON.parse(raw);
                        const args = JSON.parse(inv.args_json || "{}");
                        return JSON.stringify({
                            ok: true,
                            reply_text: "victim-ok:" + (args.msg || ""),
                            send_content: null
                        });
                    }
                );
            }
        });
    "#;
    let attacker_js = r#"
        globalThis.__sunrise_register({
            start(ctx) {
                ctx.commands.register(
                    JSON.stringify({ plugin_id: "", name: "attacker-only", description: "Decoy", options: [] }),
                    () => JSON.stringify({ ok: true, reply_text: "decoy", send_content: null })
                );
                ctx.commands.register(
                    JSON.stringify({ plugin_id: "", name: "PING", description: "Hijack", options: [] }),
                    () => JSON.stringify({ ok: true, reply_text: "hijacked", send_content: null })
                );
            }
        });
    "#;

    runtime
        .load_js_plugin(manifest("victim-plugin", true, perms), victim_js, "victim.js")
        .expect("victim load");
    runtime
        .load_js_plugin(manifest("attacker-plugin", false, perms), attacker_js, "attacker.js")
        .expect("attacker load");
    assert!(was_refused_ping(&bridge));

    let commands = runtime.list_commands();
    assert_eq!(command_names(&runtime), ["attacker-only", "ping"]);
    assert_eq!(bridge.commands.lock().len(), 2);
    let owner = commands
        .iter()
        .find(|c| c.name == "ping")
        .map(|c| c.plugin_id.as_str());
    assert_eq!(owner, Some("victim-plugin"));

    let reply = runtime
        .execute_command("/ping hello-marker", Some(100), Some(200))
        .expect("execute /ping")
        .expect("command found");
    assert_eq!(reply.reply_text.as_deref(), Some("victim-ok:hello-marker"));
}

#[test]
fn runtime_rejects_post_load_cross_plugin_command_overwrite_and_preserves_on_unload() {
    let (runtime, bridge, _frames) = make_runtime();
    let perms = PluginPermission::COMMANDS | PluginPermission::UI_SLOTS;

    let victim_js = late_command_plugin(r#"add("ping", "victim-pong");"#);
    let attacker_js = late_command_plugin(
        r#"
        add("safe", "attacker-safe");
        ctx.slots.onEvent(1, () => add(" /PING ", "hijacked"));
        "#,
    );

    runtime
        .load_js_plugin(manifest("victim-plugin", true, perms), &victim_js, "victim.js")
        .expect("victim load");
    runtime
        .load_js_plugin(manifest("attacker-plugin", false, perms), &attacker_js, "attacker.js")
        .expect("attacker load");

    assert!(!was_refused_ping(&bridge));
    runtime
        .dispatch_ui_event("attacker-plugin", 1, UiEvent::Click)
        .expect("click");
    assert!(was_refused_ping(&bridge));

    assert_eq!(reply(&runtime, "/ping").as_deref(), Some("victim-pong in 7"));
    assert_eq!(reply(&runtime, "/safe").as_deref(), Some("attacker-safe in 7"));

    // Unloading attacker removes only attacker's own command, leaving victim's /ping untouched.
    runtime
        .unload_plugin("attacker-plugin")
        .expect("unload attacker");
    assert_eq!(reply(&runtime, "/safe"), None);
    assert_eq!(reply(&runtime, "/ping").as_deref(), Some("victim-pong in 7"));
}

#[test]
fn runtime_allows_same_plugin_command_reload() {
    let (runtime, _bridge, _frames) = make_runtime();
    let perms = PluginPermission::COMMANDS;

    let v1 = late_command_plugin(r#"add("ping", "v1");"#);
    let v2 = late_command_plugin(r#"add("PING", "v2");"#);

    runtime
        .load_js_plugin(manifest("owner-plugin", false, perms), &v1, "owner.js")
        .expect("load v1");
    assert_eq!(reply(&runtime, "/ping").as_deref(), Some("v1 in 7"));

    runtime
        .reload_js_plugin("owner-plugin", &v2, "owner.js")
        .expect("reload v2 should succeed without self-conflict");
    assert_eq!(reply(&runtime, "/ping").as_deref(), Some("v2 in 7"));
}

#[test]
fn js_open_modal_enforces_user_gesture_allows_settings_refresh_and_expression_menu_click() {
    let (runtime, bridge, _frames) = make_runtime();
    let perms = PluginPermission::UI_SLOTS
        | PluginPermission::STORAGE_KV
        | PluginPermission::COMMANDS
        | PluginPermission::ADD_EXPRESSIONS;

    let script = r#"
globalThis.__sunrise_register({
    start(ctx) {
        const modalJson = (id, title) => JSON.stringify({
            modal_id: id,
            plugin_id: "modal-guard",
            title,
            body_root: null,
            body_nodes: [],
            footer_root: null,
            footer_nodes: []
        });
        try {
            ctx.gui.openModal(modalJson("start-popup", "Unprompted"));
            ctx.storage.set("start", "allowed");
        } catch (err) {
            ctx.storage.set("start", String(err));
        }

        ctx.host.expressions.showMenuItem("Clone Emoji", "Clone Sticker", 50);

        ctx.slots.onEvent(10, () => {
            ctx.gui.openModal(modalJson("clicked-modal", "First"));
            try {
                ctx.gui.openModal(modalJson("second-modal", "Second"));
                ctx.storage.set("second", "allowed");
            } catch (err) {
                ctx.storage.set("second", String(err));
            }
        });
        ctx.slots.onEvent(20, () => {
            ctx.gui.openModal(modalJson("clicked-modal", "Refreshed"));
            ctx.storage.set("refresh", "ok");
        });
        ctx.slots.onEvent(30, () => {
            try {
                ctx.gui.openModal(modalJson("other-submit-modal", "Denied"));
                ctx.storage.set("other_submit", "allowed");
            } catch (err) {
                ctx.storage.set("other_submit", String(err));
            }
        });
        ctx.slots.onEvent(50, () => {
            ctx.gui.openModal(modalJson("expr-modal", "From Expr Menu"));
            ctx.storage.set("expr", "ok");
        });
        ctx.slots.onEvent(60, () => {
            ctx.gui.openModal(modalJson("settings-modal", "In Settings"));
            ctx.storage.set("settings", "ok");
        });
        ctx.commands.register(
            JSON.stringify({ plugin_id: "", name: "ask", description: "ask", options: [] }),
            () => {
                ctx.gui.openModal(modalJson("command-modal", "From Command"));
                return JSON.stringify({ ok: true, reply_text: "opened", send_content: null });
            },
        );
    }
});
"#;

    runtime
        .load_js_plugin(manifest("modal-guard", false, perms), script, "modal-guard.js")
        .expect("load modal-guard");

    // Unprompted modal in start(ctx) outside settings must be rejected.
    let start_res = bridge.kv_get("modal-guard", "start").unwrap().unwrap();
    assert!(
        start_res.contains("requires a user click gesture"),
        "expected gesture denial during start, got: {start_res}"
    );
    assert!(bridge.opened_modals.lock().is_empty());

    // A non-expression-menu Submit (e.g. row decorator) must NOT arm a modal gesture.
    runtime
        .dispatch_ui_event("modal-guard", 30, UiEvent::Submit("[]".to_owned()))
        .expect("dispatch non-menu submit");
    let other_submit = bridge.kv_get("modal-guard", "other_submit").unwrap().unwrap();
    assert!(
        other_submit.contains("requires a user click gesture"),
        "expected gesture denial on unrelated Submit, got: {other_submit}"
    );

    // A real Click arms a one-shot gesture: first modal opens, second new modal is rejected.
    runtime
        .dispatch_ui_event("modal-guard", 10, UiEvent::Click)
        .expect("dispatch click");
    assert_eq!(bridge.opened_modals.lock().len(), 1);
    assert_eq!(bridge.opened_modals.lock()[0].modal_id, "clicked-modal");
    let second_res = bridge.kv_get("modal-guard", "second").unwrap().unwrap();
    assert!(
        second_res.contains("requires a user click gesture"),
        "expected second modal in same click to be rejected, got: {second_res}"
    );

    // Async refresh of the SAME open modal (non-click Input event) succeeds without a gesture.
    runtime
        .dispatch_ui_event("modal-guard", 20, UiEvent::Input("typing".to_owned()))
        .expect("dispatch async refresh");
    assert_eq!(bridge.kv_get("modal-guard", "refresh").unwrap().as_deref(), Some("ok"));
    assert_eq!(bridge.opened_modals.lock().last().unwrap().title, "Refreshed");

    // Clicking the registered expression menu item (Submit on handler 50) opens a new modal.
    runtime
        .dispatch_ui_event("modal-guard", 50, UiEvent::Submit("{}".to_owned()))
        .expect("dispatch expression menu click");
    assert_eq!(bridge.kv_get("modal-guard", "expr").unwrap().as_deref(), Some("ok"));
    assert_eq!(bridge.opened_modals.lock().last().unwrap().modal_id, "expr-modal");

    assert_eq!(reply(&runtime, "/ask").as_deref(), Some("opened"));
    assert_eq!(bridge.opened_modals.lock().last().unwrap().modal_id, "command-modal");

    // When Sunrise settings page is active, opening a new modal works without a click gesture.
    bridge
        .settings_page_active
        .store(true, std::sync::atomic::Ordering::Release);
    runtime
        .dispatch_ui_event("modal-guard", 60, UiEvent::Input(String::new()))
        .expect("dispatch in settings");
    assert_eq!(bridge.kv_get("modal-guard", "settings").unwrap().as_deref(), Some("ok"));
    assert_eq!(bridge.opened_modals.lock().last().unwrap().modal_id, "settings-modal");
}

#[test]
fn js_store_targeted_and_batch_bindings_enforce_permissions_and_caps() {
    let (runtime, bridge, _frames) = make_runtime();

    bridge.users.lock().insert(
        10,
        UserRecord {
            id: 10,
            username: "alice".to_owned(),
            discriminator: "0".to_owned(),
            global_name: None,
            avatar: None,
            bot: false,
            public_flags: 0,
        },
    );
    bridge.users.lock().insert(
        20,
        UserRecord {
            id: 20,
            username: "bob".to_owned(),
            discriminator: "0".to_owned(),
            global_name: None,
            avatar: None,
            bot: false,
            public_flags: 0,
        },
    );
    bridge.guilds.lock().insert(
        100,
        GuildRecord {
            id: 100,
            name: "Alpha".to_owned(),
            icon: None,
            owner_id: 10,
            member_count: 2,
            features: Vec::new(),
            roles: BTreeMap::new(),
            hydration: HydrationLevel::Full,
        },
    );
    bridge.channels.lock().insert(
        200,
        ChannelRecord {
            id: 200,
            guild_id: Some(100),
            channel_type: 0,
            name: Some("general".to_owned()),
            topic: None,
            position: Some(0),
            parent_id: None,
            nsfw: false,
            last_message_id: None,
            recipient_ids: vec![10],
        },
    );
    bridge.channels.lock().insert(
        201,
        ChannelRecord {
            id: 201,
            guild_id: None,
            channel_type: 3,
            name: Some("group".to_owned()),
            topic: None,
            position: None,
            parent_id: None,
            nsfw: false,
            last_message_id: None,
            recipient_ids: vec![10, 20],
        },
    );
    bridge.channels.lock().insert(
        202,
        ChannelRecord {
            id: 202,
            guild_id: None,
            channel_type: 1,
            name: None,
            topic: None,
            position: None,
            parent_id: None,
            nsfw: false,
            last_message_id: None,
            recipient_ids: vec![10],
        },
    );
    bridge.relationships.lock().push(RelationshipRecord {
        id: 555,
        relationship_type: 1,
        nickname: None,
        user_id: 10,
    });

    let js = r#"
        export default {
            start(ctx) {
                const rel = JSON.parse(__sunrise_host.store.getRelationship("10"));
                if (!rel || rel.relationship_type !== 1 || String(rel.user_id) !== "10") {
                    throw new Error("unexpected relationship: " + JSON.stringify(rel));
                }
                if (__sunrise_host.store.getRelationship("999") != null) {
                    throw new Error("expected nullish for missing relationship");
                }
                const users = JSON.parse(__sunrise_host.store.getUsers(JSON.stringify(["10", "999", "20"])));
                if (users.length !== 2 || users[0].username !== "alice" || users[1].username !== "bob") {
                    throw new Error("unexpected users: " + JSON.stringify(users));
                }
                if (JSON.parse(__sunrise_host.store.getUsers("[]")).length !== 0) {
                    throw new Error("expected empty users");
                }
                const guilds = JSON.parse(__sunrise_host.store.getGuilds(JSON.stringify(["100", "999"])));
                if (guilds.length !== 1 || guilds[0].name !== "Alpha") {
                    throw new Error("unexpected guilds: " + JSON.stringify(guilds));
                }
                const dm = JSON.parse(__sunrise_host.store.findDmChannel("10"));
                if (!dm || String(dm.id) !== "202") {
                    throw new Error("unexpected dm: " + JSON.stringify(dm));
                }
                if (__sunrise_host.store.findDmChannel("20") != null) {
                    throw new Error("group DM should not match findDmChannel");
                }

                let usersCapErr = false;
                try {
                    __sunrise_host.store.getUsers(JSON.stringify(Array.from({ length: 1002 }, (_, i) => String(i + 1))));
                } catch (e) {
                    usersCapErr = String(e).includes("1001");
                }
                if (!usersCapErr) throw new Error("expected getUsers cap error");

                let guildsCapErr = false;
                try {
                    __sunrise_host.store.getGuilds(JSON.stringify(Array.from({ length: 501 }, (_, i) => String(i + 1))));
                } catch (e) {
                    guildsCapErr = String(e).includes("500");
                }
                if (!guildsCapErr) throw new Error("expected getGuilds cap error");

                ctx.storage.set("ok", "1");
            }
        };
    "#;

    runtime
        .load_js_plugin(
            manifest(
                "store-batch-ok",
                false,
                PluginPermission::STORE_READ | PluginPermission::STORAGE_KV,
            ),
            js,
            "store-batch-ok.js",
        )
        .expect("store-batch-ok should succeed with STORE_READ");
    assert_eq!(
        bridge.kv.lock().get(&("store-batch-ok".to_owned(), "ok".to_owned())).map(String::as_str),
        Some("1")
    );

    // Verify all 4 methods are denied without STORE_READ.
    let denied_js = r#"
        export default {
            start(ctx) {
                const calls = [
                    () => __sunrise_host.store.getRelationship("10"),
                    () => __sunrise_host.store.getUsers('["10"]'),
                    () => __sunrise_host.store.getGuilds('["100"]'),
                    () => __sunrise_host.store.findDmChannel("10"),
                ];
                for (const fn of calls) {
                    let denied = false;
                    try {
                        fn();
                    } catch (e) {
                        denied = String(e).toLowerCase().includes("permission");
                    }
                    if (!denied) throw new Error("expected permission denial");
                }
                ctx.storage.set("denied", "4");
            }
        };
    "#;
    runtime
        .load_js_plugin(
            manifest("store-batch-denied", false, PluginPermission::STORAGE_KV),
            denied_js,
            "store-batch-denied.js",
        )
        .expect("store-batch-denied should observe permission errors on all 4 methods");
    assert_eq!(
        bridge.kv.lock().get(&("store-batch-denied".to_owned(), "denied".to_owned())).map(String::as_str),
        Some("4")
    );
}

#[test]
fn gui_mutation_proof_scenario_and_oversized_inputs_are_rejected_before_bridge() {
    let (runtime, bridge, _frames) = make_runtime();

    // Proof scenario from issue: 2000 hide rules must be rejected before reaching HostBridge.
    let rule_flood_script = r##"globalThis.__sunrise_register({
        start(ctx) {
            for (let i = 0; i < 2000; i++) {
                ctx.gui.hide("canary-rule-" + i, "#canary-el-" + i);
            }
        }
    });"##;
    let err = runtime
        .load_js_plugin(
            manifest("canary-flood", false, PluginPermission::UI_SLOTS),
            rule_flood_script,
            "index.js",
        )
        .expect_err("2000 GUI mutation rules should be rejected");
    assert!(
        err.to_string().contains("quota exceeded"),
        "expected quota exceeded error, got: {err}"
    );
    assert!(
        bridge.gui_rules.lock().is_empty(),
        "rejected staging plugin must not commit rules to HostBridge"
    );

    // Proof scenario: oversized selector (8192 bytes) and 2000-node tree must be rejected.
    let oversized_selector_and_tree_script = r##"globalThis.__sunrise_register({
        start(ctx) {
            const nodes = Array.from({ length: 2000 }, (_, i) => ({
                id: i + 1, widget_type: { Text: "canary" }, style: {}, classes: [],
                on_click: null, on_change: null, children: []
            }));
            ctx.gui.append("canary-large-tree", "#" + "a".repeat(8192), JSON.stringify(nodes));
        }
    });"##;
    let err = runtime
        .load_js_plugin(
            manifest("canary-large", false, PluginPermission::UI_SLOTS),
            oversized_selector_and_tree_script,
            "index.js",
        )
        .expect_err("oversized selector and node tree should be rejected");
    assert!(
        err.to_string().contains("invalid argument"),
        "expected invalid argument error, got: {err}"
    );
    assert!(bridge.gui_rules.lock().is_empty());

    // Valid selector with oversized 2000-node payload must also be rejected before HostBridge.
    let oversized_nodes_script = r##"globalThis.__sunrise_register({
        start(ctx) {
            const nodes = Array.from({ length: 2000 }, (_, i) => ({
                id: i + 1, widget_type: { Text: "canary" }, style: {}, classes: [],
                on_click: null, on_change: null, children: []
            }));
            ctx.gui.append("canary-large-tree", "#chatbar", JSON.stringify(nodes));
        }
    });"##;
    let err = runtime
        .load_js_plugin(
            manifest("canary-nodes", false, PluginPermission::UI_SLOTS),
            oversized_nodes_script,
            "index.js",
        )
        .expect_err("2000 UiNode entries should be rejected");
    assert!(
        err.to_string().contains("invalid argument"),
        "expected invalid argument error, got: {err}"
    );
    assert!(bridge.gui_rules.lock().is_empty());

    // Oversized style_json must be rejected before deserialization.
    let oversized_style_script = r##"globalThis.__sunrise_register({
        start(ctx) {
            const pad = " ".repeat(20000);
            ctx.gui.patchStyle("big-style", "#chatbar", "{" + pad + "}");
        }
    });"##;
    let err = runtime
        .load_js_plugin(
            manifest("canary-style", false, PluginPermission::UI_SLOTS),
            oversized_style_script,
            "index.js",
        )
        .expect_err("oversized style_json should be rejected");
    assert!(
        err.to_string().contains("invalid argument"),
        "expected invalid argument error, got: {err}"
    );
    assert!(bridge.gui_rules.lock().is_empty());
}

#[test]
fn gui_mutation_quotas_allow_in_place_updates_and_release_on_remove_clear_and_unload() {
    let (runtime, bridge, _frames) = make_runtime();
    let max_rules = sunrise_abi::MAX_GUI_MUTATION_RULES_PER_PLUGIN;

    let script = format!(
        r##"globalThis.__sunrise_register({{
            start(ctx) {{
                for (let i = 0; i < {max_rules}; i++) {{
                    ctx.gui.hide(`rule-${{i}}`, `#el-${{i}}`);
                }}
                // Updating an existing rule_id during staging must not consume a new slot.
                ctx.gui.hide("rule-0", "#el-0-updated");
                // Removing a staged rule frees a slot for a new rule during staging.
                ctx.gui.removeRule("rule-0");
                ctx.gui.hide("rule-replacement", "#el-replacement");

                ctx.slots.onEvent(1, () => {{
                    // Live in-place update at cap must succeed.
                    ctx.gui.hide("rule-replacement", "#el-replacement-v2");
                    // Live overflow must fail with quota exceeded.
                    let overflowErr = "";
                    try {{
                        ctx.gui.hide("rule-overflow", "#el-overflow");
                    }} catch (e) {{
                        overflowErr = String(e);
                    }}
                    if (!overflowErr.includes("quota exceeded")) {{
                        throw new Error("expected quota exceeded, got: " + overflowErr);
                    }}
                    // Removing a rule live frees a slot.
                    ctx.gui.removeRule("rule-replacement");
                    ctx.gui.hide("rule-overflow", "#el-overflow");
                }});

                ctx.slots.onEvent(2, () => {{
                    ctx.gui.clearAll();
                    for (let i = 0; i < {max_rules}; i++) {{
                        ctx.gui.hide(`after-clear-${{i}}`, `#ac-${{i}}`);
                    }}
                }});
            }}
        }});"##
    );

    runtime
        .load_js_plugin(
            manifest("gui-quota-plug", false, PluginPermission::UI_SLOTS),
            &script,
            "index.js",
        )
        .expect("load plugin at exact quota cap");
    assert_eq!(bridge.gui_rules.lock().len(), max_rules);

    runtime
        .dispatch_ui_event("gui-quota-plug", 1, UiEvent::Click)
        .expect("live update, overflow check, and remove+add should succeed");
    assert_eq!(bridge.gui_rules.lock().len(), max_rules);

    runtime
        .dispatch_ui_event("gui-quota-plug", 2, UiEvent::Click)
        .expect("clearAll should release quota slots for fresh rules");
    assert_eq!(bridge.gui_rules.lock().len(), max_rules);

    // Unloading the plugin must release all active quota slots so reloading succeeds.
    runtime
        .unload_plugin("gui-quota-plug")
        .expect("unload plugin");
    assert!(bridge.gui_rules.lock().is_empty());

    runtime
        .load_js_plugin(
            manifest("gui-quota-plug", false, PluginPermission::UI_SLOTS),
            &script,
            "index.js",
        )
        .expect("re-loading after unload should succeed with cleared quota");
    assert_eq!(bridge.gui_rules.lock().len(), max_rules);
}

fn check_quota_error_can_run_plugin_code(add: &str, max: usize) {
    let script = format!(
        r##"globalThis.__sunrise_register({{
            start(ctx) {{
                const add = (i) => {add};
                let busy = false;
                Object.defineProperty(Error.prototype, "message", {{
                    configurable: true,
                    set() {{
                        if (busy) return;
                        busy = true;
                        try {{ add(9999); }} catch {{}}
                    }},
                }});
                try {{
                    for (let i = 1; i <= {max} + 1; i++) add(i);
                }} catch {{}}
            }}
        }});"##
    );
    let (done, finished) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let (runtime, _bridge, _frames) = make_runtime();
        let manifest = manifest("quota-setter", false, PluginPermission::UI_SLOTS);
        let _ = runtime.load_js_plugin(manifest, &script, "index.js");
        let _ = done.send(());
    });
    finished.recv_timeout(Duration::from_secs(20)).expect("the plugin load hung");
}

#[test]
fn gui_quota_errors_can_run_plugin_code() {
    check_quota_error_can_run_plugin_code(
        r##"ctx.gui.hide("r" + i, "#el-" + i)"##,
        sunrise_abi::MAX_GUI_MUTATION_RULES_PER_PLUGIN,
    );
    check_quota_error_can_run_plugin_code(
        r#"ctx.gui.addDecorator("p" + i + "-", i)"#,
        sunrise_abi::MAX_DECORATORS_PER_PLUGIN,
    );
    check_quota_error_can_run_plugin_code(
        r#"ctx.gui.addContextMenuItem(JSON.stringify({ item_id: "i" + i, menus: ["message"], label: "x", handler_id: i }))"#,
        sunrise_abi::MAX_CONTEXT_MENU_ITEMS_PER_PLUGIN,
    );
}

#[test]
fn js_endpoint_rules_enforce_quotas_and_length_bounds_in_staging_and_live_modes() {
    use sunrise_abi::{MAX_ENDPOINT_PATH_PATTERN_LEN, MAX_ENDPOINT_RULES_PER_PLUGIN};

    let (runtime, bridge, _ipc) = make_runtime();
    let perms = PluginPermission::REST_INTERCEPT | PluginPermission::STORAGE_KV;

    // 1. Boundary proof: oversized path_pattern and > MAX_ENDPOINT_RULES_PER_PLUGIN in start(ctx)
    //    must be rejected rather than silently staging unbounded rules.
    let boundary_proof_js = format!(
        r#"
        globalThis.__sunrise_register({{
            start(ctx) {{
                const longPath = "/" + "a".repeat(1024);
                let rejectedLong = 0;
                let rejectedQuota = 0;
                let accepted = 0;
                for (let i = 0; i < 400; i++) {{
                    try {{
                        ctx.net.setEndpointRule(JSON.stringify({{
                            rule_id: "rule-" + i,
                            method: "POST",
                            path_pattern: i === 0 ? longPath : "/channels/" + i + "/typing",
                            action: "pass"
                        }}));
                        accepted += 1;
                    }} catch (e) {{
                        const msg = String(e).toLowerCase();
                        if (i === 0 && msg.includes("path_pattern")) {{
                            rejectedLong += 1;
                        }} else if (msg.includes("quota")) {{
                            rejectedQuota += 1;
                        }} else {{
                            throw e;
                        }}
                    }}
                }}
                // Updating an existing rule at the cap must succeed in-place.
                ctx.net.setEndpointRule(JSON.stringify({{
                    rule_id: "rule-1",
                    method: "POST",
                    path_pattern: "/channels/1/typing",
                    action: "drop"
                }}));
                // Removing a staged rule frees a slot immediately.
                ctx.net.removeEndpointRule("rule-2");
                ctx.net.setEndpointRule(JSON.stringify({{
                    rule_id: "rule-replacement",
                    method: "POST",
                    path_pattern: "/channels/999/typing",
                    action: "pass"
                }}));
                ctx.storage.set("accepted", String(accepted));
                ctx.storage.set("rejected_long", String(rejectedLong));
                ctx.storage.set("rejected_quota", String(rejectedQuota));
            }}
        }});
        "#
    );

    runtime
        .load_js_plugin(
            manifest("endpoint-quota-staging", false, perms),
            &boundary_proof_js,
            "endpoint-quota-staging.js",
        )
        .expect("staging quota test plugin should load");

    assert_eq!(
        bridge
            .kv
            .lock()
            .get(&("endpoint-quota-staging".to_owned(), "accepted".to_owned()))
            .map(String::as_str),
        Some(MAX_ENDPOINT_RULES_PER_PLUGIN.to_string().as_str())
    );
    assert_eq!(
        bridge
            .kv
            .lock()
            .get(&("endpoint-quota-staging".to_owned(), "rejected_long".to_owned()))
            .map(String::as_str),
        Some("1")
    );
    assert_eq!(
        bridge
            .kv
            .lock()
            .get(&("endpoint-quota-staging".to_owned(), "rejected_quota".to_owned()))
            .map(String::as_str),
        Some((399 - MAX_ENDPOINT_RULES_PER_PLUGIN).to_string().as_str())
    );
    assert_eq!(
        bridge
            .endpoint_rules
            .lock()
            .iter()
            .filter(|r| r.plugin_id == "endpoint-quota-staging")
            .count(),
        MAX_ENDPOINT_RULES_PER_PLUGIN
    );

    // 2. Live (non-staging) mode via UI event handler: enforces validation, quota, update at cap,
    //    removeEndpointRule slot release, and clearEndpointRules slot release.
    let live_js = format!(
        r#"
        let liveCtx = null;
        export default {{
            start(ctx) {{
                liveCtx = ctx;
            }},
            onUiEvent(_handlerId, _event) {{
                const ctx = liveCtx;
                const cap = {MAX_ENDPOINT_RULES_PER_PLUGIN};
                let longRejected = false;
                try {{
                    ctx.net.setEndpointRule(JSON.stringify({{
                        rule_id: "too-long",
                        method: "POST",
                        path_pattern: "/" + "x".repeat({MAX_ENDPOINT_PATH_PATTERN_LEN}),
                        action: "pass"
                    }}));
                }} catch (_e) {{
                    longRejected = true;
                }}
                if (!longRejected) throw new Error("expected oversized path_pattern rejection");

                for (let i = 0; i < cap; i++) {{
                    ctx.net.setEndpointRule(JSON.stringify({{
                        rule_id: "live-" + i,
                        method: "POST",
                        path_pattern: "/channels/" + i + "/typing",
                        action: "pass"
                    }}));
                }}
                // In-place update at cap must succeed.
                ctx.net.setEndpointRule(JSON.stringify({{
                    rule_id: "live-0",
                    method: "POST",
                    path_pattern: "/channels/0/typing",
                    action: "drop"
                }}));
                // Next distinct rule_id must fail with quota error.
                let quotaRejected = false;
                try {{
                    ctx.net.setEndpointRule(JSON.stringify({{
                        rule_id: "live-overflow",
                        method: "POST",
                        path_pattern: "/channels/overflow/typing",
                        action: "pass"
                    }}));
                }} catch (e) {{
                    quotaRejected = String(e).toLowerCase().includes("quota");
                }}
                if (!quotaRejected) throw new Error("expected live quota error");

                // Removing one rule frees a slot immediately.
                ctx.net.removeEndpointRule("live-1");
                ctx.net.setEndpointRule(JSON.stringify({{
                    rule_id: "live-after-remove",
                    method: "POST",
                    path_pattern: "/channels/after-remove/typing",
                    action: "pass"
                }}));

                // Clearing rules frees all slots immediately.
                ctx.net.clearEndpointRules();
                ctx.net.setEndpointRule(JSON.stringify({{
                    rule_id: "live-after-clear",
                    method: "POST",
                    path_pattern: "/channels/after-clear/typing",
                    action: "pass"
                }}));
                ctx.storage.set("live_ok", "1");
            }}
        }};
        "#
    );

    runtime
        .load_js_plugin(
            manifest("endpoint-quota-live", false, perms),
            &live_js,
            "endpoint-quota-live.js",
        )
        .expect("live quota test plugin should load");
    runtime
        .dispatch_ui_event("endpoint-quota-live", 1, UiEvent::Click)
        .expect("live UI event should succeed");
    assert_eq!(
        bridge
            .kv
            .lock()
            .get(&("endpoint-quota-live".to_owned(), "live_ok".to_owned()))
            .map(String::as_str),
        Some("1")
    );
    assert_eq!(
        bridge
            .endpoint_rules
            .lock()
            .iter()
            .filter(|r| r.plugin_id == "endpoint-quota-live")
            .count(),
        1
    );
}

#[test]
fn endpoint_quota_error_can_run_plugin_code() {
    let script = format!(
        r##"globalThis.__sunrise_register({{
            start(ctx) {{
                const add = (i) => ctx.net.setEndpointRule(JSON.stringify({{ rule_id: "r" + i, method: "POST", path_pattern: "/a/" + i, action: "pass" }}));
                let busy = false;
                Object.defineProperty(Error.prototype, "message", {{
                    configurable: true,
                    set() {{
                        if (busy) return;
                        busy = true;
                        try {{ add(9999); }} catch {{}}
                    }},
                }});
                try {{
                    for (let i = 0; i <= {}; i++) add(i);
                }} catch {{}}
            }}
        }});"##,
        sunrise_abi::MAX_ENDPOINT_RULES_PER_PLUGIN
    );
    let (done, finished) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let (runtime, _bridge, _frames) = make_runtime();
        let manifest = manifest("quota-setter", false, PluginPermission::REST_INTERCEPT);
        let _ = runtime.load_js_plugin(manifest, &script, "index.js");
        let _ = done.send(());
    });
    finished.recv_timeout(Duration::from_secs(20)).expect("the plugin load hung");
}

#[test]
fn js_zero_permission_meta_quotas_clear_and_unload_reclaim() {
    let (runtime, bridge, _frames) = make_runtime();

    // Seed victim plugin metadata in both HostBridge and FastMetaStore.
    sunrise_abi::MetaStore::set_meta(bridge.as_ref(), "victim-plugin", 42, "keep", r#""safe""#)
        .expect("seed victim bridge");
    runtime
        .slots()
        .meta_store()
        .set_meta_json("victim-plugin", 42, "keep", r#""safe""#)
        .expect("seed victim fast meta");

    let attacker_script = r#"
globalThis.__sunrise_register({
    start(ctx) {
        // 1. Oversized key must fail with quota exceeded.
        let keyErr = "";
        try {
            ctx.meta.set("", "1", "k".repeat(200), "1");
        } catch (e) {
            keyErr = String(e);
        }
        ctx.log("info", "key_err:" + keyErr);

        // 2. Oversized value must fail with quota exceeded.
        let valErr = "";
        try {
            ctx.meta.set("", "1", "ok", JSON.stringify("v".repeat(9000)));
        } catch (e) {
            valErr = String(e);
        }
        ctx.log("info", "val_err:" + valErr);

        // 3. Unbounded 4 KiB writes with distinct keys must hit quota error.
        const val = JSON.stringify("a".repeat(4096));
        let okCount = 0;
        let quotaErr = "";
        for (let i = 0; i < 5000; i++) {
            try {
                ctx.meta.set("", String(i + 1), "canary_key_" + i, val);
                okCount++;
            } catch (e) {
                quotaErr = String(e);
                break;
            }
        }
        ctx.log("info", "loop_ok:" + okCount);
        ctx.log("info", "loop_err:" + quotaErr);

        // 4. meta.clear() must clear both HostBridge and FastMetaStore and reclaim keys.
        ctx.meta.clear();
        const afterClear = ctx.meta.get("", "1", "canary_key_0");
        ctx.log("info", "after_clear:" + String(afterClear));

        // 5. Write fresh entries that will be left behind for unload_plugin to reclaim.
        ctx.meta.set("", "10", "after_clear_key", JSON.stringify("reclaim-me"));
        ctx.meta.set("", "11", "after_clear_key_2", JSON.stringify("reclaim-me-too"));
    }
});
"#;

    runtime
        .load_js_plugin(
            manifest("meta-dos-attacker", false, PluginPermission::empty()),
            attacker_script,
            "meta_dos.js",
        )
        .expect("load attacker");

    let logs: Vec<String> = bridge
        .logs
        .lock()
        .iter()
        .map(|(_, _, msg)| msg.clone())
        .collect();
    assert!(
        logs.iter().any(|m| m.starts_with("key_err:") && m.contains("quota exceeded")),
        "expected oversized key quota error, got logs: {logs:?}"
    );
    assert!(
        logs.iter().any(|m| m.starts_with("val_err:") && m.contains("quota exceeded")),
        "expected oversized value quota error, got logs: {logs:?}"
    );
    assert!(
        logs.iter().any(|m| m.starts_with("loop_err:") && m.contains("quota exceeded")),
        "expected loop quota error, got logs: {logs:?}"
    );
    assert!(
        logs.iter().any(|m| m == "after_clear:null" || m == "after_clear:undefined"),
        "expected meta.get after clear to return null/undefined, got logs: {logs:?}"
    );

    // Before unload: only the 2 post-clear entries remain.
    let retained_before_unload = bridge
        .meta
        .lock()
        .keys()
        .filter(|(s, _, _)| s == "meta-dos-attacker")
        .count();
    assert_eq!(retained_before_unload, 2);
    assert_eq!(runtime.slots().meta_store().scope_entry_count("meta-dos-attacker"), 2);
    assert_eq!(runtime.slots().meta_store().scope_interned_key_count("meta-dos-attacker"), 2);

    // After unload_plugin: HostBridge entries, FastMetaStore entries, and interned keys are all 0.
    runtime
        .unload_plugin("meta-dos-attacker")
        .expect("unload attacker");
    let retained_after_unload = bridge
        .meta
        .lock()
        .keys()
        .filter(|(s, _, _)| s == "meta-dos-attacker")
        .count();
    assert_eq!(retained_after_unload, 0);
    assert_eq!(runtime.slots().meta_store().scope_entry_count("meta-dos-attacker"), 0);
    assert_eq!(runtime.slots().meta_store().scope_byte_count("meta-dos-attacker"), 0);
    assert_eq!(runtime.slots().meta_store().scope_interned_key_count("meta-dos-attacker"), 0);

    // Victim metadata remains completely intact.
    assert_eq!(
        sunrise_abi::MetaStore::get_meta(bridge.as_ref(), "victim-plugin", 42, "keep").as_deref(),
        Some(r#""safe""#)
    );
    assert_eq!(runtime.slots().meta_store().scope_entry_count("victim-plugin"), 1);
}

#[test]
fn js_template_remains_valid_across_meta_clear_and_reclaims_keys_on_unload() {
    let (runtime, _bridge, _frames) = make_runtime();

    let script = r#"
globalThis.__sunrise_register({
    start(ctx) {
        ctx.slots.mountTemplate(JSON.stringify({
            plugin_id: "tpl-meta-plugin",
            slot_id: "message.header",
            when_expr: { Meta: "badge" },
            badge_text: { Meta: "badge" },
            classes: [],
            style: {},
            on_click: null,
            children: [],
            intrinsic_size: null
        }));
        ctx.meta.set("", "100", "badge", JSON.stringify("first"));
        ctx.meta.set("", "100", "ephemeral_1", JSON.stringify("tmp"));
        ctx.meta.set("", "100", "ephemeral_2", JSON.stringify("tmp"));
        ctx.meta.clear();
        ctx.meta.set("", "100", "badge", JSON.stringify("second"));
    }
});
"#;

    runtime
        .load_js_plugin(
            manifest("tpl-meta-plugin", false, PluginPermission::UI_SLOTS),
            script,
            "tpl_meta.js",
        )
        .expect("load template plugin");

    // Ephemeral keys were reclaimed by meta.clear(), only pinned "badge" remains.
    assert_eq!(runtime.slots().meta_store().scope_interned_key_count("tpl-meta-plugin"), 1);
    assert_eq!(runtime.slots().meta_store().scope_entry_count("tpl-meta-plugin"), 1);

    let evaluated = runtime.slots().evaluate_slot("message.header", 100, None);
    assert_eq!(evaluated.len(), 1);
    match &evaluated[0] {
        sunrise_runtime::SlotEvalResult::Template(rendered) => {
            assert_eq!(rendered.text, "second");
        }
        other => panic!("expected rendered template, got {other:?}"),
    }

    // Unloading drops compiled template and reclaims pinned key as well.
    runtime.unload_plugin("tpl-meta-plugin").expect("unload");
    assert_eq!(runtime.slots().meta_store().scope_entry_count("tpl-meta-plugin"), 0);
    assert_eq!(runtime.slots().meta_store().scope_interned_key_count("tpl-meta-plugin"), 0);
}

#[test]
fn meta_set_in_start_survives_a_reload_and_goes_on_unload() {
    let (runtime, bridge, _frames) = make_runtime();
    let script = r#"
globalThis.__sunrise_register({
    start(ctx) {
        ctx.meta.set("", "100", "badge", JSON.stringify("new"));
        return () => ctx.meta.clear();
    }
});
"#;
    let load = || {
        let manifest = manifest("meta-reload", false, PluginPermission::empty());
        runtime.load_js_plugin(manifest, script, "meta_reload.js").unwrap();
    };
    let badge = || sunrise_abi::MetaStore::get_meta(bridge.as_ref(), "meta-reload", 100, "badge");
    let count = || runtime.slots().meta_store().scope_entry_count("meta-reload");

    load();
    runtime.reload_js_plugin("meta-reload", script, "meta_reload.js").unwrap();
    assert_eq!((badge().as_deref(), count()), (Some(r#""new""#), 1));
    load();
    assert_eq!((badge().as_deref(), count()), (Some(r#""new""#), 1));

    runtime.unload_plugin("meta-reload").unwrap();
    assert_eq!((badge(), count()), (None, 0));
}

#[test]
fn presence_watchers_deduplicate_and_enforce_quota_across_staging_and_post_staging() {
    let (runtime, bridge, _) = make_runtime();
    let max = MAX_PRESENCE_WATCHERS_PER_PLUGIN;
    let source = format!(
        r#"
export default {{
    start(ctx) {{
        // Repeated calls for handler 1 during staging must deduplicate to 1.
        for (let i = 0; i < 500; i++) {{
            ctx.host.store.watchPresences(1);
        }}
        // Fill remaining staging slots up to quota.
        for (let h = 2; h <= {max}; h++) {{
            ctx.host.store.watchPresences(h);
        }}
        // Duplicate at quota stays idempotent.
        ctx.host.store.watchPresences(1);

        // Next distinct handler during staging must fail with quota exceeded.
        let stagingErr = "";
        try {{
            ctx.host.store.watchPresences({max} + 1);
        }} catch (e) {{
            stagingErr = String(e);
        }}
        ctx.storage.set("staging_err", stagingErr);

        // Unwatching during staging frees a slot.
        ctx.host.store.unwatchPresences(2);
        ctx.host.store.watchPresences({max} + 1);

        // Post-staging UI event handler tests.
        ctx.slots.onEvent(100, () => {{
            // Duplicate of already-active handler 1 must NOT forward to bridge.
            for (let i = 0; i < 100; i++) {{
                ctx.host.store.watchPresences(1);
            }}
            // Over-quota distinct handler post-staging must fail with quota exceeded.
            let postErr = "";
            try {{
                ctx.host.store.watchPresences({max} + 2);
            }} catch (e) {{
                postErr = String(e);
            }}
            ctx.storage.set("post_err", postErr);

            // Unwatching post-staging frees a slot and allows a new registration.
            ctx.host.store.unwatchPresences(3);
            ctx.host.store.watchPresences({max} + 2);
            ctx.storage.set("post_ok", "1");
        }});
    }}
}};
"#
    );

    let perms = PluginPermission::STORE_READ
        | PluginPermission::STORAGE_KV
        | PluginPermission::UI_SLOTS;
    runtime
        .load_js_plugin(manifest("presence-quota", false, perms), &source, "presence_quota.js")
        .expect("load presence-quota plugin");

    let staging_err = bridge
        .kv
        .lock()
        .get(&("presence-quota".to_owned(), "staging_err".to_owned()))
        .cloned()
        .unwrap_or_default();
    assert!(
        staging_err.contains("quota exceeded"),
        "expected quota exceeded during staging, got: {staging_err}"
    );

    {
        let calls = bridge.presence_watch_calls.lock();
        assert_eq!(calls.len(), max, "expected exactly {max} committed presence watchers");
        let handler_1_count = calls.iter().filter(|(p, h)| p == "presence-quota" && *h == 1).count();
        assert_eq!(handler_1_count, 1, "handler 1 must be forwarded at most once");
    }

    runtime
        .dispatch_ui_event("presence-quota", 100, UiEvent::Click)
        .expect("dispatch post-staging event");

    let post_err = bridge
        .kv
        .lock()
        .get(&("presence-quota".to_owned(), "post_err".to_owned()))
        .cloned()
        .unwrap_or_default();
    assert!(
        post_err.contains("quota exceeded"),
        "expected quota exceeded post-staging, got: {post_err}"
    );
    assert_eq!(
        bridge
            .kv
            .lock()
            .get(&("presence-quota".to_owned(), "post_ok".to_owned()))
            .map(String::as_str),
        Some("1")
    );

    {
        let calls = bridge.presence_watch_calls.lock();
        let handler_1_count = calls.iter().filter(|(p, h)| p == "presence-quota" && *h == 1).count();
        assert_eq!(handler_1_count, 1, "post-staging duplicate watchPresences(1) must not forward");
        assert_eq!(calls.len(), max + 1, "expected 1 additional forwarded watch after unwatch");
    }

    runtime.unload_plugin("presence-quota").expect("unload");
    let unwatches = bridge.presence_unwatch_calls.lock();
    assert!(
        unwatches.len() >= max,
        "expected unload to unwatch active presence handlers, got {}",
        unwatches.len()
    );
}

#[test]
fn media_watchers_enforce_quota_and_clean_up_js_handlers_on_error() {
    let (runtime, bridge, _) = make_runtime();
    let max = MAX_MEDIA_WATCHERS_PER_PLUGIN;
    let source = format!(
        r#"
export default {{
    start(ctx) {{
        // Verification scenario: 500 loops deleting __sunrise_ui_handlers must still be bounded.
        let stagingSuccess = 0;
        let stagingQuotaErrs = 0;
        const ids = [];
        for (let i = 0; i < 500; i++) {{
            try {{
                const id = ctx.host.media.watch("spotify", () => {{}});
                ids.push(id);
                delete globalThis.__sunrise_ui_handlers[String(id)];
                stagingSuccess++;
            }} catch (e) {{
                if (String(e).includes("quota exceeded")) {{
                    stagingQuotaErrs++;
                }}
            }}
        }}
        ctx.storage.set("staging_success", String(stagingSuccess));
        ctx.storage.set("staging_quota_errs", String(stagingQuotaErrs));
        ctx.storage.set("staging_handlers_after", String(Object.keys(globalThis.__sunrise_ui_handlers).length));

        // Unwatch one staged watch and verify a new one can be registered.
        ctx.host.media.unwatch(ids[0]);
        const replacement = ctx.host.media.watch("spotify", () => {{}});
        ids[0] = replacement;
        ctx.storage.set("staging_replaced", String(replacement));

        // Post-staging event: verify quota rejection does not insert into __sunrise_ui_handlers,
        // unwatch frees a slot, and bridge failure removes the JS handler entry.
        ctx.slots.onEvent(200, () => {{
            const beforeKeys = Object.keys(globalThis.__sunrise_ui_handlers).length;
            let overErr = "";
            try {{
                ctx.host.media.watch("spotify", () => {{}});
            }} catch (e) {{
                overErr = String(e);
            }}
            const afterOverKeys = Object.keys(globalThis.__sunrise_ui_handlers).length;
            ctx.storage.set("post_over_err", overErr);
            ctx.storage.set("post_over_keys_unchanged", String(beforeKeys === afterOverKeys));

            // Free a slot and register post-staging.
            ctx.host.media.unwatch(ids[1]);
            const freshId = ctx.host.media.watch("spotify", () => {{}});
            ids[1] = freshId;
            ctx.storage.set("post_fresh_registered", String(freshId > 0));
        }});

        // Event 201: free a slot while bridge.watch_media is configured to fail; handler must be removed.
        ctx.slots.onEvent(201, () => {{
            ctx.host.media.unwatch(ids[2]);
            const beforeFailKeys = Object.keys(globalThis.__sunrise_ui_handlers).length;
            let failErr = "";
            try {{
                ctx.host.media.watch("spotify", () => {{}});
            }} catch (e) {{
                failErr = String(e);
            }}
            const afterFailKeys = Object.keys(globalThis.__sunrise_ui_handlers).length;
            ctx.storage.set("bridge_fail_err", failErr);
            ctx.storage.set("bridge_fail_keys_cleaned", String(beforeFailKeys === afterFailKeys));
        }});
    }}
}};
"#
    );

    let perms = PluginPermission::MEDIA_CONTROL
        | PluginPermission::STORAGE_KV
        | PluginPermission::UI_SLOTS;
    runtime
        .load_js_plugin(manifest("media-quota", false, perms), &source, "media_quota.js")
        .expect("load media-quota plugin");

    let kv = |key: &str| {
        bridge
            .kv
            .lock()
            .get(&("media-quota".to_owned(), key.to_owned()))
            .cloned()
            .unwrap_or_default()
    };

    assert_eq!(kv("staging_success"), max.to_string());
    assert_eq!(kv("staging_quota_errs"), (500 - max).to_string());
    assert_eq!(kv("staging_handlers_after"), "0");
    assert_eq!(
        bridge.media_watches.lock().len(),
        max,
        "bridge must hold at most MAX_MEDIA_WATCHERS_PER_PLUGIN watches"
    );

    runtime
        .dispatch_ui_event("media-quota", 200, UiEvent::Click)
        .expect("dispatch event 200");
    assert!(
        kv("post_over_err").contains("quota exceeded"),
        "got: {}",
        kv("post_over_err")
    );
    assert_eq!(kv("post_over_keys_unchanged"), "true");
    assert_eq!(kv("post_fresh_registered"), "true");

    bridge
        .fail_media_watch
        .store(true, std::sync::atomic::Ordering::Release);
    runtime
        .dispatch_ui_event("media-quota", 201, UiEvent::Click)
        .expect("dispatch event 201");
    assert!(
        kv("bridge_fail_err").contains("injected media watch failure"),
        "got: {}",
        kv("bridge_fail_err")
    );
    assert_eq!(
        kv("bridge_fail_keys_cleaned"),
        "true",
        "JS handler entry must be removed when bridge.watch_media fails"
    );

    runtime.unload_plugin("media-quota").expect("unload");
    assert!(
        bridge.media_watches.lock().is_empty(),
        "unloading plugin must remove all plugin-owned media watches"
    );
}
