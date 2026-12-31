mod events;

use parking_lot::{Condvar, Mutex};
use rustc_hash::FxHashMap;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use sunrise_abi::ui::{
    BindTarget, ChatbarAnchor, ChatbarButtonSpec, ContextMenuItemSpec, GuiMutationAction,
    GuiMutationRule, GuiSelector, ModalSize, ModalSpec, MotionPreset, PluginSettingsSectionSpec,
    TabItemSpec, TemplateChildSpec,
};
use sunrise_abi::{
    BridgeError, ColorValue, CommandDef, CommandInvocation, CommandResult, Edges,
    EndpointRuleAction, EndpointRuleSpec, FlexDir, HostBridge, HttpMethod, IntrinsicSize,
    KeybindDef, LayerOrder, MAX_GUI_MUTATION_NODES_PER_RULE, NoticeLevel, NoticeRequest,
    PluginGuiMutationQuotaTracker, PluginPermission, PluginSettingDef, PluginSvgQuotaTracker,
    RestRequest, ScrollPolicy, SettingOptionType, SettingSelectChoice, SlotCommitBatch, StyleProps,
    TemplateDef, UiEvent, UiNode, UiOp, WidgetType, normalize_and_validate_plugin_svg_path,
    validate_gui_selector_raw, validate_plugin_svg_bytes, MAX_ENDPOINT_RULES_PER_PLUGIN,
    validate_endpoint_rule_spec,
};
use wasmtime::component::{Component, Linker};
use wasmtime::{Config, Engine, Store, StoreLimits, StoreLimitsBuilder, Trap, UpdateDeadline};

use crate::commands::CommandRegistry;
use crate::error::RuntimeError;
use crate::ipc_rpc::{ActivityPayload, IpcRpcClient};
use crate::js_host::ExternalFetchHandler;
use crate::permissions::{PermissionBroker, enforce_caller_scope};
use crate::slot_evaluator::SlotEvaluator;
use crate::wasm_info::WasmPluginInfo;

wasmtime::component::bindgen!({
    path: "../../wit/sunrise-plugin.wit",
    world: "sunrise-plugin",
});

pub const DEFAULT_WASM_MEMORY_RESERVATION: u64 = 64 * 1024 * 1024;
pub const DEFAULT_WASM_MEMORY_GUARD_SIZE: u64 = 64 * 1024;
pub const DEFAULT_WASM_STORE_MEMORY_LIMIT: usize = 32 * 1024 * 1024;
pub const MAX_CORE_PACKED_STRING_BYTES: usize = 4 * 1024 * 1024;
pub const DEFAULT_WASM_TABLE_ELEMENT_LIMIT: usize = 10_000;
pub const DEFAULT_EPOCH_TICK_MS: u64 = 10;
pub const DEFAULT_EPOCH_DEADLINE_TICKS: u64 = 5;
pub const DEFAULT_WASM_MAX_REQUEST_WAIT_MS: u64 = 30_000;

#[derive(Debug, Clone)]
pub struct WasmHostConfig {
    pub cache_dir: Option<PathBuf>,
    pub memory_reservation_bytes: u64,
    pub memory_guard_bytes: u64,
    pub store_memory_limit_bytes: usize,
    pub table_elements_limit: usize,
    pub epoch_tick_ms: u64,
    pub epoch_deadline_ticks: u64,
    pub max_request_wait_ms: u64,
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
            max_request_wait_ms: DEFAULT_WASM_MAX_REQUEST_WAIT_MS,
        }
    }
}

pub struct WasmPluginState {
    pub plugin_id: String,
    pub broker: PermissionBroker,
    pub bridge: Arc<dyn HostBridge>,
    pub slots: Arc<SlotEvaluator>,
    pub commands: Arc<CommandRegistry>,
    pub rpc: Arc<IpcRpcClient>,
    pub external_fetch: Option<Arc<dyn ExternalFetchHandler>>,
    pub registered_styles: Arc<Mutex<Vec<String>>>,
    pub svg_quotas: Arc<Mutex<PluginSvgQuotaTracker>>,
    pub gui_mutation_quotas: Arc<Mutex<PluginGuiMutationQuotaTracker>>,
    pub active_endpoint_rules: BTreeSet<String>,
    pub limits: StoreLimits,
    is_waiting: Arc<AtomicBool>,
    modal_gesture_armed: bool,
    plugins: Weak<LoadedPlugins>,
    time_limit: Duration,
    max_wait: Duration,
    deadline: Instant,
    wait_left: Duration,
}

impl WasmPluginState {
    fn wait_for<T>(&mut self, run: impl FnOnce(&Self) -> T) -> T {
        let started = Instant::now();
        self.is_waiting.store(true, Ordering::Release);
        let result = run(self);
        self.is_waiting.store(false, Ordering::Release);
        let waited = started.elapsed().min(self.wait_left);
        self.wait_left -= waited;
        self.deadline += waited;
        result
    }
}

fn start_time_limit(store: &mut Store<WasmPluginState>, epoch_deadline_ticks: u64) {
    store.set_epoch_deadline(epoch_deadline_ticks);
    let state = store.data_mut();
    state.deadline = Instant::now() + state.time_limit;
    state.wait_left = state.max_wait;
}

impl From<sunrise::plugin::types::CommandOption> for sunrise_abi::CommandOption {
    fn from(option: sunrise::plugin::types::CommandOption) -> Self {
        use sunrise::plugin::types::CommandChoiceValue;
        Self {
            name: option.name,
            description: option.description,
            option_type: match option.option_type.to_ascii_lowercase().as_str() {
                "integer" => sunrise_abi::CommandOptionType::Integer,
                "boolean" => sunrise_abi::CommandOptionType::Boolean,
                "user" => sunrise_abi::CommandOptionType::User,
                "channel" => sunrise_abi::CommandOptionType::Channel,
                "role" => sunrise_abi::CommandOptionType::Role,
                "number" => sunrise_abi::CommandOptionType::Number,
                _ => sunrise_abi::CommandOptionType::String,
            },
            required: option.required,
            choices: option
                .choices
                .into_iter()
                .map(|choice| sunrise_abi::CommandChoice {
                    name: choice.name,
                    value: match choice.value {
                        CommandChoiceValue::Text(text) => {
                            sunrise_abi::CommandChoiceValue::String(text)
                        }
                        CommandChoiceValue::Integer(value) => {
                            sunrise_abi::CommandChoiceValue::Integer(value)
                        }
                        CommandChoiceValue::Number(value) => {
                            sunrise_abi::CommandChoiceValue::Number(value)
                        }
                    },
                })
                .collect(),
        }
    }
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
        self.set_target_meta(scope, 0, key, value_json)
    }

    fn get_meta(&mut self, scope: String, key: String) -> Option<String> {
        self.get_target_meta(scope, 0, key)
    }

    fn set_target_meta(
        &mut self,
        scope: String,
        target_id: u64,
        key: String,
        value_json: String,
    ) -> Result<(), String> {
        let eff_scope = enforce_caller_scope(&self.plugin_id, Some(&scope))
            .map_err(|e| e.to_string())?;
        self.slots
            .meta_store()
            .set_meta_json(eff_scope, target_id, &key, &value_json)
            .map_err(|e| e.to_string())?;
        self.bridge
            .set_meta(eff_scope, target_id, &key, &value_json)
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    fn get_target_meta(
        &mut self,
        scope: String,
        target_id: u64,
        key: String,
    ) -> Option<String> {
        let eff_scope = enforce_caller_scope(&self.plugin_id, Some(&scope)).ok()?;
        self.bridge.get_meta(eff_scope, target_id, &key)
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
            ops: ops
                .into_iter()
                .map(|op| convert_wit_ui_op(op, &self.plugin_id))
                .collect(),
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
        let children = template
            .children
            .into_iter()
            .map(convert_wit_template_child)
            .collect::<Result<Vec<_>, String>>()?;
        let def = TemplateDef {
            plugin_id: self.plugin_id.clone(),
            slot_id: template.slot_id,
            when_expr,
            badge_text,
            fg_expr,
            bg_expr,
            classes: template.classes,
            style: convert_wit_style(template.style),
            on_click: template.on_click,
            children,
            intrinsic_size: template.intrinsic_size.map(|s| IntrinsicSize {
                width: s.width,
                height: s.height,
                min_height: s.min_height,
            }),
        };
        if def.uses_store_fields() {
            self.broker
                .require(PluginPermission::STORE_READ, "mount-template")
                .map_err(|e| e.to_string())?;
        }
        let allow_store_read = self.broker.has(PluginPermission::STORE_READ);
        self.slots
            .mount_template_with_store_access(def.clone(), allow_store_read)
            .map_err(|e| e.to_string())?;
        self.bridge.mount_template(def).map_err(|e| e.to_string())
    }

    fn unmount_slot(&mut self, slot_id: String) -> Result<(), String> {
        self.unmount_target(slot_id, None)
    }

    fn unmount_target(&mut self, slot_id: String, target_id: Option<u64>) -> Result<(), String> {
        self.broker
            .require(PluginPermission::UI_SLOTS, "unmount-target")
            .map_err(|e| e.to_string())?;
        self.slots
            .unmount_plugin_slot_target(&self.plugin_id, &slot_id, target_id);
        self.bridge
            .unmount_slot_target(&self.plugin_id, &slot_id, target_id)
            .map_err(|e| e.to_string())
    }

    fn slot_status(&mut self, slot_id: String) -> String {
        match self.bridge.slot_status(&slot_id) {
            sunrise_abi::SlotStatus::ActiveNative => "ActiveNative".to_owned(),
            sunrise_abi::SlotStatus::DegradedOverlay => "DegradedOverlay".to_owned(),
            sunrise_abi::SlotStatus::Unavailable => "Unavailable".to_owned(),
        }
    }

    fn register_svg_asset(&mut self, asset_path: String, svg_bytes: Vec<u8>) -> Result<(), String> {
        self.broker
            .require(PluginPermission::UI_SLOTS, "register-svg-asset")
            .map_err(|e| e.to_string())?;
        let normalized = normalize_and_validate_plugin_svg_path(&self.plugin_id, &asset_path)
            .map_err(|e| e.to_string())?;
        validate_plugin_svg_bytes(&svg_bytes).map_err(|e| e.to_string())?;
        self.svg_quotas
            .lock()
            .check_can_register(&self.plugin_id, &normalized, &svg_bytes)
            .map_err(|e| e.to_string())?;
        let bytes_for_quota = svg_bytes.clone();
        self.bridge
            .register_svg_asset(&self.plugin_id, &normalized, svg_bytes)
            .map_err(|e| e.to_string())?;
        self.svg_quotas.lock().record_registered(
            &self.plugin_id,
            normalized,
            &bytes_for_quota,
        );
        Ok(())
    }

    fn upsert_chatbar_button(
        &mut self,
        button: sunrise::plugin::types::ChatbarButtonSpec,
    ) -> Result<(), String> {
        self.broker
            .require(PluginPermission::UI_SLOTS, "upsert-chatbar-button")
            .map_err(|e| e.to_string())?;
        let spec = ChatbarButtonSpec {
            button_id: button.button_id,
            plugin_id: self.plugin_id.clone(),
            anchor: match button.anchor {
                sunrise::plugin::types::ChatbarAnchor::LeftOfGift => ChatbarAnchor::LeftOfGift,
                sunrise::plugin::types::ChatbarAnchor::RightOfEmoji => ChatbarAnchor::RightOfEmoji,
            },
            tooltip: button.tooltip,
            icon_id: button.icon_id,
            active_icon_id: button.active_icon_id,
            svg_asset_path: button.svg_asset_path,
            active_svg_asset_path: button.active_svg_asset_path,
            active: button.active,
            handler_id: button.handler_id,
        };
        self.bridge
            .upsert_chatbar_button(spec)
            .map_err(|e| e.to_string())
    }

    fn remove_chatbar_button(&mut self, button_id: String) -> Result<(), String> {
        self.broker
            .require(PluginPermission::UI_SLOTS, "remove-chatbar-button")
            .map_err(|e| e.to_string())?;
        self.bridge
            .remove_chatbar_button(&self.plugin_id, &button_id)
            .map_err(|e| e.to_string())
    }

    fn add_context_menu_item(
        &mut self,
        item: sunrise::plugin::types::ContextMenuItemSpec,
    ) -> Result<(), String> {
        self.broker
            .require(PluginPermission::UI_SLOTS, "add-context-menu-item")
            .map_err(|e| e.to_string())?;
        let spec = ContextMenuItemSpec {
            item_id: item.item_id,
            plugin_id: self.plugin_id.clone(),
            menus: item.menus.into_iter().map(events::from_wit_menu).collect(),
            label: item.look.label,
            icon: item.look.icon,
            danger: item.look.danger,
            disabled: item.look.disabled,
            has_filter: item.has_filter,
            handler_id: item.handler_id,
        };
        spec.validate()?;
        self.bridge
            .add_context_menu_item(spec)
            .map_err(|e| e.to_string())
    }

    fn remove_context_menu_item(&mut self, item_id: String) -> Result<(), String> {
        self.broker
            .require(PluginPermission::UI_SLOTS, "remove-context-menu-item")
            .map_err(|e| e.to_string())?;
        self.bridge
            .remove_context_menu_item(&self.plugin_id, &item_id)
            .map_err(|e| e.to_string())
    }

    fn register_settings_section(
        &mut self,
        section: sunrise::plugin::types::SettingsSectionSpec,
    ) -> Result<(), String> {
        self.broker
            .require(PluginPermission::UI_SLOTS, "register-settings-section")
            .map_err(|e| e.to_string())?;
        let spec = PluginSettingsSectionSpec {
            section_id: section.section_id,
            plugin_id: self.plugin_id.clone(),
            title: section.title,
            description: section.description,
            root: section.root,
            nodes: section
                .nodes
                .into_iter()
                .map(|n| convert_wit_ui_node(n, &self.plugin_id))
                .collect(),
        };
        self.bridge
            .register_settings_section(spec)
            .map_err(|e| e.to_string())
    }

    fn register_settings_schema(
        &mut self,
        defs: Vec<sunrise::plugin::types::PluginSettingDef>,
    ) -> Result<(), String> {
        let converted = defs
            .into_iter()
            .map(|d| PluginSettingDef {
                key: d.key,
                label: d.label,
                description: d.description,
                option_type: match d.option_type {
                    sunrise::plugin::types::SettingOptionType::Boolean => SettingOptionType::Boolean,
                    sunrise::plugin::types::SettingOptionType::Text => SettingOptionType::String,
                    sunrise::plugin::types::SettingOptionType::Number => SettingOptionType::Number,
                    sunrise::plugin::types::SettingOptionType::Integer => SettingOptionType::Integer,
                    sunrise::plugin::types::SettingOptionType::Select => SettingOptionType::Select,
                    sunrise::plugin::types::SettingOptionType::Slider => SettingOptionType::Slider,
                    sunrise::plugin::types::SettingOptionType::Color => SettingOptionType::Color,
                    sunrise::plugin::types::SettingOptionType::Component => {
                        SettingOptionType::Component
                    }
                    sunrise::plugin::types::SettingOptionType::Secret => SettingOptionType::Secret,
                    sunrise::plugin::types::SettingOptionType::Keybind => SettingOptionType::Keybind,
                    sunrise::plugin::types::SettingOptionType::Button => SettingOptionType::Button,
                    sunrise::plugin::types::SettingOptionType::Custom => SettingOptionType::Custom,
                },
                default_json: d.default_json,
                choices: d
                    .choices
                    .into_iter()
                    .map(|c| SettingSelectChoice {
                        label: c.label,
                        value: c.value,
                    })
                    .collect(),
                min: d.min,
                max: d.max,
                step: d.step,
                restart_needed: d.restart_needed,
            })
            .collect();
        self.bridge
            .register_settings_schema(&self.plugin_id, converted)
            .map_err(|e| e.to_string())
    }

    fn open_modal(&mut self, modal: sunrise::plugin::types::ModalSpec) -> Result<(), String> {
        self.broker
            .require(PluginPermission::UI_SLOTS, "open-modal")
            .map_err(|e| e.to_string())?;
        if !self
            .bridge
            .can_open_modal_without_gesture(&self.plugin_id, &modal.modal_id)
        {
            if !self.modal_gesture_armed {
                return Err(
                    "open-modal requires a user click gesture when opening a new modal outside Sunrise settings"
                        .to_owned(),
                );
            }
            self.modal_gesture_armed = false;
        }
        let spec = ModalSpec {
            modal_id: modal.modal_id,
            plugin_id: self.plugin_id.clone(),
            title: modal.title,
            subtitle: modal.subtitle,
            size: match modal.size {
                sunrise::plugin::types::ModalSize::Small => ModalSize::Small,
                sunrise::plugin::types::ModalSize::Medium => ModalSize::Medium,
                sunrise::plugin::types::ModalSize::Large => ModalSize::Large,
            },
            body_root: modal.body_root,
            body_nodes: modal
                .body_nodes
                .into_iter()
                .map(|n| convert_wit_ui_node(n, &self.plugin_id))
                .collect(),
            footer_root: modal.footer_root,
            footer_nodes: modal
                .footer_nodes
                .into_iter()
                .map(|n| convert_wit_ui_node(n, &self.plugin_id))
                .collect(),
            on_close: modal.on_close,
        };
        self.bridge.open_modal(spec).map_err(|e| e.to_string())
    }

    fn close_modal(&mut self, modal_id: Option<String>) -> Result<(), String> {
        self.broker
            .require(PluginPermission::UI_SLOTS, "close-modal")
            .map_err(|e| e.to_string())?;
        self.bridge
            .close_modal(&self.plugin_id, modal_id.as_deref())
            .map_err(|e| e.to_string())
    }

    fn upsert_gui_mutation(
        &mut self,
        rule: sunrise::plugin::types::GuiMutationRule,
    ) -> Result<(), String> {
        self.broker
            .require(PluginPermission::UI_SLOTS, "upsert-gui-mutation")
            .map_err(|e| e.to_string())?;
        validate_gui_selector_raw(&rule.selector).map_err(|e| e.to_string())?;
        let selector = GuiSelector::parse(&rule.selector)
            .ok_or_else(|| format!("invalid gui selector: {}", rule.selector))?;
        if rule.nodes.len() > MAX_GUI_MUTATION_NODES_PER_RULE {
            return Err(BridgeError::InvalidArgument(format!(
                "gui mutation rule exceeds maximum node count of {MAX_GUI_MUTATION_NODES_PER_RULE} (got {})",
                rule.nodes.len()
            ))
            .to_string());
        }
        let nodes: Vec<UiNode> = rule
            .nodes
            .into_iter()
            .map(|n| convert_wit_ui_node(n, &self.plugin_id))
            .collect();
        let root = rule.root.or_else(|| nodes.first().map(|n| n.id));
        let action = match rule.mode.to_ascii_lowercase().as_str() {
            "prepend" => GuiMutationAction::Prepend { root, nodes },
            "append" => GuiMutationAction::Append { root, nodes },
            "replace" | "replacechildren" | "replace-children" => {
                GuiMutationAction::ReplaceChildren { root, nodes }
            }
            "removechildren" | "remove-children" => GuiMutationAction::RemoveChildren,
            "hide" => GuiMutationAction::Hide,
            "patchstyle" | "patch-style" => GuiMutationAction::PatchStyle {
                style: rule.style.map(convert_wit_style).unwrap_or_default(),
            },
            other => return Err(format!("unknown gui mutation mode: {other}")),
        };
        let rule_id = rule.rule_id;
        let converted = GuiMutationRule {
            rule_id: rule_id.clone(),
            plugin_id: self.plugin_id.clone(),
            selector,
            action,
        };
        self.gui_mutation_quotas
            .lock()
            .check_can_upsert(&converted)
            .map_err(|e| e.to_string())?;
        self.bridge
            .upsert_gui_mutation(converted)
            .map_err(|e| e.to_string())?;
        self.gui_mutation_quotas
            .lock()
            .record_upserted(&self.plugin_id, rule_id);
        Ok(())
    }

    fn remove_gui_mutation(&mut self, rule_id: String) -> Result<(), String> {
        self.broker
            .require(PluginPermission::UI_SLOTS, "remove-gui-mutation")
            .map_err(|e| e.to_string())?;
        self.bridge
            .remove_gui_mutation(&self.plugin_id, &rule_id)
            .map_err(|e| e.to_string())?;
        self.gui_mutation_quotas
            .lock()
            .record_removed(&self.plugin_id, &rule_id);
        Ok(())
    }

    fn upsert_endpoint_rule(
        &mut self,
        rule: sunrise::plugin::types::EndpointRuleSpec,
    ) -> Result<(), String> {
        self.broker
            .require(PluginPermission::REST_INTERCEPT, "upsert-endpoint-rule")
            .map_err(|e| e.to_string())?;
        let converted = EndpointRuleSpec {
            rule_id: rule.rule_id,
            plugin_id: self.plugin_id.clone(),
            method: rule.method.to_ascii_uppercase(),
            path_pattern: rule.path_pattern,
            action: match rule.action {
                sunrise::plugin::types::EndpointRuleAction::DropRequest => EndpointRuleAction::Drop,
                sunrise::plugin::types::EndpointRuleAction::PassRequest => EndpointRuleAction::Pass,
            },
        };
        validate_endpoint_rule_spec(&converted)?;
        if !self.active_endpoint_rules.contains(&converted.rule_id)
            && self.active_endpoint_rules.len() >= MAX_ENDPOINT_RULES_PER_PLUGIN
        {
            return Err(format!(
                "plugin {} exceeded endpoint rule quota of {MAX_ENDPOINT_RULES_PER_PLUGIN}",
                self.plugin_id
            ));
        }
        let rule_id = converted.rule_id.clone();
        self.bridge
            .upsert_endpoint_rule(converted)
            .map_err(|e| e.to_string())?;
        self.active_endpoint_rules.insert(rule_id);
        Ok(())
    }

    fn remove_endpoint_rule(&mut self, rule_id: String) -> Result<(), String> {
        self.broker
            .require(PluginPermission::REST_INTERCEPT, "remove-endpoint-rule")
            .map_err(|e| e.to_string())?;
        self.bridge
            .remove_endpoint_rule(&self.plugin_id, &rule_id)
            .map_err(|e| e.to_string())?;
        self.active_endpoint_rules.remove(&rule_id);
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
        let scoped_id = crate::scoped_style_id(&self.plugin_id, &style_id)
            .map_err(|e| e.to_string())?;
        let sheet = sunrise_css::compile_stylesheet_with_options(
            &source,
            &sunrise_css::CompileOptions {
                id: &scoped_id,
                default_layer: layer_order,
                load_fonts: false,
                ..sunrise_css::CompileOptions::default()
            },
        );
        self.bridge
            .upsert_stylesheet(sheet)
            .map_err(|e| e.to_string())?;
        let mut reg = self.registered_styles.lock();
        if !reg.contains(&scoped_id) {
            reg.push(scoped_id);
        }
        Ok(())
    }

    fn remove_stylesheet(&mut self, style_id: String) -> Result<(), String> {
        self.broker
            .require(PluginPermission::STYLESHEETS, "remove-stylesheet")
            .map_err(|e| e.to_string())?;
        let scoped_id = crate::scoped_style_id(&self.plugin_id, &style_id)
            .map_err(|e| e.to_string())?;
        self.bridge
            .remove_stylesheet(&scoped_id)
            .map_err(|e| e.to_string())?;
        self.registered_styles.lock().retain(|s| s != &scoped_id);
        Ok(())
    }

    fn set_stylesheet_enabled(&mut self, style_id: String, enabled: bool) -> Result<(), String> {
        self.broker
            .require(PluginPermission::STYLESHEETS, "set-stylesheet-enabled")
            .map_err(|e| e.to_string())?;
        let scoped_id = crate::scoped_style_id(&self.plugin_id, &style_id)
            .map_err(|e| e.to_string())?;
        self.bridge
            .set_stylesheet_enabled(&scoped_id, enabled)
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
        let abi_req = events::from_wit_request(req)?;
        let checked = self
            .broker
            .check_rest_request(&abi_req)
            .map_err(|e| e.to_string())?;
        let resp = self
            .wait_for(|state| {
                let (done, answer) = std::sync::mpsc::channel();
                state.bridge.dispatch_rest_async(
                    &state.plugin_id,
                    checked,
                    Box::new(move |reply| drop(done.send(reply))),
                );
                answer.recv_timeout(state.wait_left).unwrap_or_else(|_| {
                    Err(BridgeError::Internal(
                        "there was no answer in time".to_owned(),
                    ))
                })
            })
            .map_err(|e| e.to_string())?
            .scrubbed();
        Ok(events::to_wit_response(&resp))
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

    fn fetch_url(&mut self, url: String, options_json: Option<String>) -> Result<String, String> {
        let access = self
            .broker
            .check_network_url_access(&url)
            .map_err(|e| e.to_string())?;
        self.wait_for(|state| {
            let Some(handler) = &state.external_fetch else {
                return Err("there is no network here".to_owned());
            };
            let (done, answer) = std::sync::mpsc::channel();
            let done = Box::new(move |reply| drop(done.send(reply)));
            handler.fetch(
                &state.plugin_id,
                &url,
                options_json.as_deref(),
                access.allow_private_ips,
                done,
            );
            answer
                .recv_timeout(state.wait_left)
                .unwrap_or_else(|_| Err("there was no answer in time".to_owned()))
        })
    }

    fn register_command(
        &mut self,
        cmd: sunrise::plugin::types::CommandDef,
    ) -> Result<(), String> {
        self.broker
            .require(PluginPermission::COMMANDS, "register-command")
            .map_err(|e| e.to_string())?;
        let def = CommandDef {
            plugin_id: self.plugin_id.clone(),
            name: cmd.name,
            description: cmd.description,
            options: cmd.options.into_iter().map(Into::into).collect(),
        };
        add_command(&self.commands, self.bridge.as_ref(), self.plugins.clone(), def)
            .map_err(|e| e.to_string())
    }

    fn unregister_commands(&mut self) -> Result<(), String> {
        self.broker
            .require(PluginPermission::COMMANDS, "unregister-commands")
            .map_err(|e| e.to_string())?;
        self.commands.unregister_plugin(&self.plugin_id);
        self.bridge
            .unregister_plugin_commands(&self.plugin_id)
            .map_err(|e| e.to_string())
    }

    fn register_keybind(
        &mut self,
        action_id: String,
        label: String,
        shortcut: String,
        handler: u32,
    ) -> Result<(), String> {
        self.broker
            .require(PluginPermission::KEYBINDS, "register-keybind")
            .map_err(|e| e.to_string())?;
        self.bridge
            .register_keybind(KeybindDef {
                action_id,
                plugin_id: self.plugin_id.clone(),
                label,
                shortcut,
                handler_id: Some(handler),
            })
            .map_err(|e| e.to_string())
    }

    fn unregister_keybinds(&mut self) -> Result<(), String> {
        self.broker
            .require(PluginPermission::KEYBINDS, "unregister-keybinds")
            .map_err(|e| e.to_string())?;
        self.bridge
            .unregister_plugin_keybinds(&self.plugin_id)
            .map_err(|e| e.to_string())
    }

    fn set_rpc_activity(&mut self, activity_json: String) -> Result<(), String> {
        self.broker
            .require(PluginPermission::LOCAL_IPC, "set-rpc-activity")
            .map_err(|e| e.to_string())?;
        let activity: ActivityPayload =
            serde_json::from_str(&activity_json).map_err(|e| e.to_string())?;
        self.rpc
            .set_activity(&self.plugin_id, activity)
            .map_err(|e| e.to_string())
    }

    fn clear_rpc_activity(&mut self) -> Result<(), String> {
        self.broker
            .require(PluginPermission::LOCAL_IPC, "clear-rpc-activity")
            .map_err(|e| e.to_string())?;
        self.rpc
            .clear_activity(&self.plugin_id)
            .map_err(|e| e.to_string())
    }

    fn show_notice(
        &mut self,
        level: sunrise::plugin::types::NoticeLevel,
        message: String,
        duration_ms: u32,
    ) {
        let abi_level = match level {
            sunrise::plugin::types::NoticeLevel::Info => NoticeLevel::Info,
            sunrise::plugin::types::NoticeLevel::Success => NoticeLevel::Success,
            sunrise::plugin::types::NoticeLevel::Warning => NoticeLevel::Warning,
            sunrise::plugin::types::NoticeLevel::Error => NoticeLevel::Error,
        };
        self.bridge.show_notice(NoticeRequest {
            plugin_id: self.plugin_id.clone(),
            level: abi_level,
            message,
            duration_ms,
        });
    }
}

struct EpochTickerState {
    active_calls: usize,
    stopped: bool,
}

struct EpochTickerControl {
    state: Mutex<EpochTickerState>,
    condvar: Condvar,
    epoch_ticks: AtomicU64,
}

struct ActiveEpochGuard {
    ticker: Arc<EpochTickerControl>,
}

impl EpochTickerControl {
    fn new() -> Self {
        Self {
            state: Mutex::new(EpochTickerState {
                active_calls: 0,
                stopped: false,
            }),
            condvar: Condvar::new(),
            epoch_ticks: AtomicU64::new(0),
        }
    }

    fn enter(self: &Arc<Self>) -> ActiveEpochGuard {
        let mut state = self.state.lock();
        state.active_calls += 1;
        if state.active_calls == 1 {
            self.condvar.notify_one();
        }
        drop(state);
        ActiveEpochGuard {
            ticker: Arc::clone(self),
        }
    }

    fn stop(&self) {
        let mut state = self.state.lock();
        state.stopped = true;
        self.condvar.notify_all();
    }

    fn epoch_ticks(&self) -> u64 {
        self.epoch_ticks.load(Ordering::Relaxed)
    }
}

impl Drop for ActiveEpochGuard {
    fn drop(&mut self) {
        let mut state = self.ticker.state.lock();
        state.active_calls = state.active_calls.saturating_sub(1);
    }
}

enum LoadedWasmPlugin {
    Component {
        store: Store<WasmPluginState>,
        bindings: SunrisePlugin,
        registered_styles: Arc<Mutex<Vec<String>>>,
        epoch_deadline_ticks: u64,
        ticker: Arc<EpochTickerControl>,
    },
    Core {
        store: Store<StoreLimits>,
        instance: wasmtime::Instance,
        epoch_deadline_ticks: u64,
        ticker: Arc<EpochTickerControl>,
    },
}

struct PluginSlot {
    plugin: Mutex<Option<LoadedWasmPlugin>>,
    is_waiting: Arc<AtomicBool>,
    has_crashed: AtomicBool,
    hears: events::Hears,
}

type LoadedPlugins = Mutex<FxHashMap<String, Arc<PluginSlot>>>;

fn find_plugin(plugins: &LoadedPlugins, plugin_id: &str) -> Result<Arc<PluginSlot>, RuntimeError> {
    let plugin = plugins.lock().get(plugin_id).cloned();
    plugin.ok_or_else(|| RuntimeError::PluginNotFound(plugin_id.to_owned()))
}

impl LoadedWasmPlugin {
    fn run_command(&mut self, invocation: &CommandInvocation) -> Result<CommandResult, RuntimeError> {
        match self {
            LoadedWasmPlugin::Component {
                store,
                bindings,
                registered_styles: _,
                epoch_deadline_ticks,
                ticker,
            } => {
                let _epoch_guard = ticker.enter();
                start_time_limit(store, *epoch_deadline_ticks);
                let invocation = sunrise::plugin::types::CommandInvocation {
                    command_name: invocation.command_name.clone(),
                    channel_id: invocation.channel_id,
                    guild_id: invocation.guild_id,
                    args_json: invocation.args_json.clone(),
                };
                store.data_mut().modal_gesture_armed = true;
                let result = bindings
                    .sunrise_plugin_events()
                    .call_on_command(&mut *store, &invocation);
                store.data_mut().modal_gesture_armed = false;
                let result = result.map_err(explain_trap)?;
                Ok(CommandResult {
                    ok: result.ok,
                    reply_text: result.reply_text,
                    send_content: result.send_content,
                })
            }
            LoadedWasmPlugin::Core {
                store,
                instance,
                epoch_deadline_ticks,
                ticker,
            } => {
                let _epoch_guard = ticker.enter();
                store.set_epoch_deadline(*epoch_deadline_ticks);
                let func = instance
                    .get_typed_func::<(i32, i32, i32, i32, i64, i64), i64>(
                        &mut *store,
                        "sunrise_on_command",
                    )
                    .map_err(|e| RuntimeError::Wasm(e.to_string()))?;
                let (n_ptr, n_len) =
                    write_guest_bytes(store, instance, invocation.command_name.as_bytes())?;
                let (a_ptr, a_len) =
                    write_guest_bytes(store, instance, invocation.args_json.as_bytes())?;
                let channel_id = invocation.channel_id.unwrap_or(0) as i64;
                let guild_id = invocation.guild_id.unwrap_or(0) as i64;
                let packed = func
                    .call(&mut *store, (n_ptr, n_len, a_ptr, a_len, channel_id, guild_id))
                    .map_err(explain_trap)?;
                free_guest_bytes(store, instance, n_ptr, n_len);
                free_guest_bytes(store, instance, a_ptr, a_len);
                let result_json = read_and_free_packed_string(store, instance, packed as u64)?
                    .ok_or_else(|| RuntimeError::Wasm("sunrise_on_command returned null".to_owned()))?;
                Ok(serde_json::from_str(&result_json)?)
            }
        }
    }
}

fn explain_trap(err: wasmtime::Error) -> RuntimeError {
    RuntimeError::Wasm(match err.downcast_ref::<Trap>() {
        Some(Trap::Interrupt) => "the plugin took too long".to_owned(),
        Some(Trap::CannotEnterComponent) => {
            "the plugin crashed before, turn it off and on again".to_owned()
        }
        _ => err.root_cause().to_string(),
    })
}

fn add_command(
    commands: &CommandRegistry,
    bridge: &dyn HostBridge,
    plugins: Weak<LoadedPlugins>,
    def: CommandDef,
) -> Result<(), RuntimeError> {
    let plugin_id = def.plugin_id.clone();
    let handler = Arc::new(move |invocation: &CommandInvocation| {
        let not_found = || RuntimeError::PluginNotFound(plugin_id.clone());
        let plugins = plugins.upgrade().ok_or_else(not_found)?;
        let plugin = find_plugin(&plugins, &plugin_id)?;
        let mut plugin = plugin.plugin.lock();
        plugin
            .as_mut()
            .ok_or_else(not_found)?
            .run_command(invocation)
    });
    commands.register_on(bridge, def, handler)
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

struct EngineBundle {
    engine: Engine,
    linker: Linker<WasmPluginState>,
    ticker: Arc<EpochTickerControl>,
    ticker_handle: Option<JoinHandle<()>>,
}

impl Drop for EngineBundle {
    fn drop(&mut self) {
        self.ticker.stop();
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
    rpc: Arc<IpcRpcClient>,
    external_fetch: Option<Arc<dyn ExternalFetchHandler>>,
    engine: OnceLock<EngineBundle>,
    init_lock: Mutex<()>,
    plugins: Arc<LoadedPlugins>,
    svg_quotas: Arc<Mutex<PluginSvgQuotaTracker>>,
    gui_mutation_quotas: Arc<Mutex<PluginGuiMutationQuotaTracker>>,
    cache_hits: std::sync::atomic::AtomicU64,
    cache_misses: std::sync::atomic::AtomicU64,
}

impl WasmHost {
    pub fn new(
        config: WasmHostConfig,
        bridge: Arc<dyn HostBridge>,
        slots: Arc<SlotEvaluator>,
        commands: Arc<CommandRegistry>,
        rpc: Arc<IpcRpcClient>,
        external_fetch: Option<Arc<dyn ExternalFetchHandler>>,
    ) -> Self {
        Self {
            config,
            bridge,
            slots,
            commands,
            rpc,
            external_fetch,
            engine: OnceLock::new(),
            init_lock: Mutex::new(()),
            plugins: Arc::new(Mutex::new(FxHashMap::default())),
            svg_quotas: Arc::new(Mutex::new(PluginSvgQuotaTracker::new())),
            gui_mutation_quotas: Arc::new(Mutex::new(PluginGuiMutationQuotaTracker::new())),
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

    pub fn epoch_tick_count(&self) -> u64 {
        self.engine.get().map_or(0, |bundle| bundle.ticker.epoch_ticks())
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

        let ticker = Arc::new(EpochTickerControl::new());
        let ticker_clone = ticker.clone();
        let engine_clone = engine.clone();
        let tick_duration = Duration::from_millis(self.config.epoch_tick_ms.max(1));
        let ticker_handle = std::thread::Builder::new()
            .name("sunrise-wasm-epoch".to_owned())
            .spawn(move || {
                let mut state = ticker_clone.state.lock();
                loop {
                    while !state.stopped && state.active_calls == 0 {
                        ticker_clone.condvar.wait(&mut state);
                    }
                    if state.stopped {
                        break;
                    }
                    let next_tick = Instant::now() + tick_duration;
                    while !state.stopped && state.active_calls > 0 {
                        let wait_result = ticker_clone.condvar.wait_until(&mut state, next_tick);
                        if wait_result.timed_out() || Instant::now() >= next_tick {
                            break;
                        }
                    }
                    if state.stopped {
                        break;
                    }
                    if state.active_calls == 0 {
                        continue;
                    }
                    ticker_clone.epoch_ticks.fetch_add(1, Ordering::Relaxed);
                    drop(state);
                    engine_clone.increment_epoch();
                    state = ticker_clone.state.lock();
                }
            })
            .map_err(|e| RuntimeError::Wasm(e.to_string()))?;

        let _ = self.engine.set(EngineBundle {
            engine,
            linker,
            ticker,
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
        broker: PermissionBroker,
        wasm_bytes: &[u8],
    ) -> Result<WasmPluginInfo, RuntimeError> {
        let info = WasmPluginInfo::read(wasm_bytes)?;
        if info.id != broker.plugin_id() {
            return Err(RuntimeError::Wasm(format!(
                "plugin id {:?} does not match host-assigned id {:?}",
                info.id,
                broker.plugin_id()
            )));
        }
        match detect_wasm_format(wasm_bytes)? {
            WasmArtifactFormat::Component => self.load_component_bytes(broker, &info, wasm_bytes)?,
            WasmArtifactFormat::Core => self.load_core_plugin_bytes(broker, &info, wasm_bytes)?,
        }
        Ok(info)
    }

    fn load_core_plugin_bytes(
        &self,
        broker: PermissionBroker,
        info: &WasmPluginInfo,
        wasm_bytes: &[u8],
    ) -> Result<(), RuntimeError> {
        let bundle = self.ensure_engine()?;
        let module = self.load_or_compile_core_module(&bundle.engine, wasm_bytes)?;
        let mut store = Store::new(&bundle.engine, self.make_limits());
        store.limiter(|lim| lim);
        let _epoch_guard = bundle.ticker.enter();
        store.set_epoch_deadline(self.config.epoch_deadline_ticks);
        let instance = wasmtime::Instance::new(&mut store, &module, &[])
            .map_err(|e| RuntimeError::Wasm(e.to_string()))?;
        let on_start = instance
            .get_typed_func::<(), i32>(&mut store, "sunrise_on_start")
            .map_err(|e| RuntimeError::Wasm(e.to_string()))?;
        let plugin_id = info.id.clone();
        let _ = self.unload_plugin(&plugin_id);
        store.set_epoch_deadline(self.config.epoch_deadline_ticks);
        let rc = on_start
            .call(&mut store, ())
            .map_err(|e| RuntimeError::Wasm(e.to_string()))?;
        if rc != 0 {
            return Err(RuntimeError::Plugin {
                plugin_id,
                message: format!("sunrise_on_start failed with code {rc}"),
            });
        }
        let commands = read_core_commands(&mut store, &instance)?;
        drop(_epoch_guard);
        let plugin = LoadedWasmPlugin::Core {
            store,
            instance,
            epoch_deadline_ticks: self.config.epoch_deadline_ticks,
            ticker: bundle.ticker.clone(),
        };
        self.add_plugin(info, plugin, Arc::default(), events::Hears::new(&broker, &info.events));
        if commands.is_empty() {
            return Ok(());
        }
        if let Err(err) = broker.require(PluginPermission::COMMANDS, "sunrise_commands") {
            self.bridge.log_plugin(&plugin_id, "warn", &err.to_string());
            return Ok(());
        }
        for mut def in commands {
            def.plugin_id.clone_from(&plugin_id);
            let plugins = Arc::downgrade(&self.plugins);
            if let Err(err) = add_command(&self.commands, self.bridge.as_ref(), plugins, def) {
                let _ = self.unload_plugin(&plugin_id);
                return Err(err);
            }
        }
        Ok(())
    }

    fn load_component_bytes(
        &self,
        broker: PermissionBroker,
        info: &WasmPluginInfo,
        wasm_bytes: &[u8],
    ) -> Result<(), RuntimeError> {
        let bundle = self.ensure_engine()?;
        let component = self.load_or_compile_component(&bundle.engine, wasm_bytes)?;
        let limits = self.make_limits();
        let tick_ms = self.config.epoch_tick_ms.max(1);
        let hears = events::Hears::new(&broker, &info.events);
        let is_waiting = Arc::new(AtomicBool::new(false));
        let registered_styles = Arc::new(Mutex::new(Vec::new()));
        let state = WasmPluginState {
            plugin_id: broker.plugin_id().to_owned(),
            broker,
            bridge: self.bridge.clone(),
            slots: self.slots.clone(),
            commands: self.commands.clone(),
            rpc: self.rpc.clone(),
            external_fetch: self.external_fetch.clone(),
            registered_styles: registered_styles.clone(),
            svg_quotas: self.svg_quotas.clone(),
            gui_mutation_quotas: self.gui_mutation_quotas.clone(),
            active_endpoint_rules: BTreeSet::new(),
            limits,
            is_waiting: is_waiting.clone(),
            modal_gesture_armed: false,
            plugins: Arc::downgrade(&self.plugins),
            time_limit: Duration::from_millis(tick_ms * self.config.epoch_deadline_ticks),
            max_wait: Duration::from_millis(self.config.max_request_wait_ms),
            deadline: Instant::now(),
            wait_left: Duration::ZERO,
        };
        let mut store = Store::new(&bundle.engine, state);
        store.limiter(|s| &mut s.limits);
        store.epoch_deadline_callback(move |store| {
            let left = store.data().deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(UpdateDeadline::Interrupt);
            }
            let ticks = left.as_millis() as u64 / tick_ms + 1;
            Ok(UpdateDeadline::Continue(ticks))
        });
        let _epoch_guard = bundle.ticker.enter();
        start_time_limit(&mut store, self.config.epoch_deadline_ticks);
        let bindings = SunrisePlugin::instantiate(&mut store, &component, &bundle.linker)
            .map_err(|e| RuntimeError::Wasm(e.to_string()))?;
        let plugin_id = info.id.clone();
        let _ = self.unload_plugin(&plugin_id);
        start_time_limit(&mut store, self.config.epoch_deadline_ticks);
        let started = bindings
            .sunrise_plugin_lifecycle()
            .call_on_start(&mut store)
            .map_err(|e| RuntimeError::Wasm(e.to_string()))
            .and_then(|started| {
                started.map_err(|msg| RuntimeError::Plugin {
                    plugin_id: plugin_id.clone(),
                    message: msg,
                })
            });
        drop(_epoch_guard);
        if let Err(err) = started {
            let styles = std::mem::take(&mut *registered_styles.lock());
            self.remove_registrations(&plugin_id, styles);
            return Err(err);
        }
        let plugin = LoadedWasmPlugin::Component {
            store,
            bindings,
            registered_styles,
            epoch_deadline_ticks: self.config.epoch_deadline_ticks,
            ticker: bundle.ticker.clone(),
        };
        self.add_plugin(info, plugin, is_waiting, hears);
        Ok(())
    }

    fn add_plugin(
        &self,
        info: &WasmPluginInfo,
        plugin: LoadedWasmPlugin,
        is_waiting: Arc<AtomicBool>,
        hears: events::Hears,
    ) {
        let slot = PluginSlot {
            plugin: Mutex::new(Some(plugin)),
            is_waiting,
            has_crashed: AtomicBool::new(false),
            hears,
        };
        self.plugins.lock().insert(info.id.clone(), Arc::new(slot));
    }

    pub fn unload_plugin(&self, plugin_id: &str) -> Result<(), RuntimeError> {
        let slot = self.plugins.lock().remove(plugin_id);
        let plugin = slot
            .and_then(|slot| slot.plugin.lock().take())
            .ok_or_else(|| RuntimeError::PluginNotFound(plugin_id.to_owned()))?;
        let mut styles_to_remove = Vec::new();
        match plugin {
            LoadedWasmPlugin::Component {
                mut store,
                bindings,
                registered_styles,
                epoch_deadline_ticks,
                ticker,
            } => {
                let _epoch_guard = ticker.enter();
                start_time_limit(&mut store, epoch_deadline_ticks);
                let _ = bindings.sunrise_plugin_lifecycle().call_on_stop(&mut store);
                styles_to_remove = std::mem::take(&mut *registered_styles.lock());
            }
            LoadedWasmPlugin::Core {
                mut store,
                instance,
                epoch_deadline_ticks,
                ticker,
            } => {
                let _epoch_guard = ticker.enter();
                store.set_epoch_deadline(epoch_deadline_ticks);
                if let Ok(stop_fn) = instance.get_typed_func::<(), ()>(&mut store, "sunrise_on_stop") {
                    let _ = stop_fn.call(&mut store, ());
                }
            }
        }
        self.remove_registrations(plugin_id, styles_to_remove);
        Ok(())
    }

    fn remove_registrations(&self, plugin_id: &str, styles: Vec<String>) {
        self.slots.unmount_plugin(plugin_id);
        self.slots.meta_store().clear_plugin_meta(plugin_id);
        let _ = self.bridge.unmount_plugin_slots(plugin_id);
        self.gui_mutation_quotas.lock().clear_active(plugin_id);
        let _ = self.bridge.clear_meta_scope(plugin_id);
        let _ = self.bridge.clear_plugin_gui_mutations(plugin_id);
        self.svg_quotas.lock().clear_active_paths(plugin_id);
        let _ = self.bridge.unregister_plugin_svg_assets(plugin_id);
        let _ = self.bridge.clear_plugin_chatbar_buttons(plugin_id);
        let _ = self.bridge.clear_plugin_context_menu_items(plugin_id);
        let _ = self.bridge.clear_plugin_settings_sections(plugin_id);
        let _ = self.bridge.clear_settings_schema(plugin_id);
        let _ = self.bridge.clear_plugin_modals(plugin_id);
        let _ = self.bridge.clear_plugin_endpoint_rules(plugin_id);
        self.commands.unregister_plugin(plugin_id);
        let _ = self.bridge.unregister_plugin_commands(plugin_id);
        let _ = self.bridge.unregister_plugin_keybinds(plugin_id);
        for style_id in styles {
            let _ = self.bridge.remove_stylesheet(&style_id);
        }
    }

    pub fn on_setting_change(
        &self,
        plugin_id: &str,
        key: &str,
        value_json: &str,
    ) -> Result<(), RuntimeError> {
        let slot = find_plugin(&self.plugins, plugin_id)?;
        let mut plugin = slot.plugin.lock();
        let plugin = plugin
            .as_mut()
            .ok_or_else(|| RuntimeError::PluginNotFound(plugin_id.to_owned()))?;
        match plugin {
            LoadedWasmPlugin::Component {
                store,
                bindings,
                registered_styles: _,
                epoch_deadline_ticks,
                ticker,
            } => {
                let _epoch_guard = ticker.enter();
                start_time_limit(store, *epoch_deadline_ticks);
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
                ticker,
            } => {
                let _epoch_guard = ticker.enter();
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

    pub fn dispatch_ui_event(
        &self,
        plugin_id: &str,
        handler_id: u32,
        event: &UiEvent,
    ) -> Result<(), RuntimeError> {
        let slot = find_plugin(&self.plugins, plugin_id)?;
        let mut plugin = slot.plugin.lock();
        let plugin = plugin
            .as_mut()
            .ok_or_else(|| RuntimeError::PluginNotFound(plugin_id.to_owned()))?;
        match plugin {
            LoadedWasmPlugin::Component {
                store,
                bindings,
                registered_styles: _,
                epoch_deadline_ticks,
                ticker,
            } => {
                let _epoch_guard = ticker.enter();
                start_time_limit(store, *epoch_deadline_ticks);
                store.data_mut().modal_gesture_armed =
                    matches!(event, UiEvent::Click | UiEvent::Toggle(_) | UiEvent::MenuClick(_));
                let wit_event = match event {
                    UiEvent::Click => sunrise::plugin::types::UiEvent::Click,
                    UiEvent::Toggle(b) => sunrise::plugin::types::UiEvent::Toggle(*b),
                    UiEvent::Input(s) => sunrise::plugin::types::UiEvent::Input(s.clone()),
                    UiEvent::Select(s) => sunrise::plugin::types::UiEvent::Select(s.clone()),
                    UiEvent::Slider(v) => sunrise::plugin::types::UiEvent::Slider(*v),
                    UiEvent::Submit(s) => sunrise::plugin::types::UiEvent::Submit(s.clone()),
                    UiEvent::TabChange(s) => sunrise::plugin::types::UiEvent::TabChange(s.clone()),
                    UiEvent::Radio(s) => sunrise::plugin::types::UiEvent::Radio(s.clone()),
                    UiEvent::MenuClick(target) => {
                        sunrise::plugin::types::UiEvent::MenuClick(events::to_wit_target(*target))
                    }
                    UiEvent::Dismiss => sunrise::plugin::types::UiEvent::Dismiss,
                };
                let result = bindings
                    .sunrise_plugin_events()
                    .call_on_ui_event(&mut *store, handler_id, &wit_event);
                store.data_mut().modal_gesture_armed = false;
                result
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
                ticker,
            } => {
                let _epoch_guard = ticker.enter();
                store.set_epoch_deadline(*epoch_deadline_ticks);
                let event_json = serde_json::to_vec(event)?;
                let (ptr, len) = write_guest_bytes(store, instance, &event_json)?;
                let func = instance
                    .get_typed_func::<(i32, i32, i32), i32>(&mut *store, "sunrise_on_ui_event")
                    .map_err(|e| RuntimeError::Wasm(e.to_string()))?;
                let rc = func
                    .call(&mut *store, (handler_id as i32, ptr, len))
                    .map_err(|e| RuntimeError::Wasm(e.to_string()))?;
                free_guest_bytes(store, instance, ptr, len);
                if rc == 0 {
                    Ok(())
                } else {
                    Err(RuntimeError::Plugin {
                        plugin_id: plugin_id.to_owned(),
                        message: format!("sunrise_on_ui_event failed with code {rc}"),
                    })
                }
            }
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
        let _epoch_guard = bundle.ticker.enter();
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
        let _epoch_guard = bundle.ticker.enter();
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
    if len > MAX_CORE_PACKED_STRING_BYTES {
        return Err(RuntimeError::Wasm(format!(
            "packed string length {len} exceeds maximum allowed size of {MAX_CORE_PACKED_STRING_BYTES} bytes"
        )));
    }
    let end = ptr.checked_add(len).ok_or_else(|| {
        RuntimeError::Wasm("packed string pointer and length overflowed".to_owned())
    })?;
    let memory = instance
        .get_memory(&mut *store, "memory")
        .ok_or_else(|| RuntimeError::Wasm("core wasm missing memory export".to_owned()))?;
    let text_result = {
        let data = memory.data(&*store);
        let slice = data.get(ptr..end).ok_or_else(|| {
            RuntimeError::Wasm(format!(
                "packed string range {ptr}..{end} is out of bounds for guest memory size {}",
                data.len()
            ))
        })?;
        std::str::from_utf8(slice)
            .map(str::to_owned)
            .map_err(|e| RuntimeError::Wasm(e.to_string()))
    };
    if let (Ok(ptr_i32), Ok(len_i32)) = (i32::try_from(ptr), i32::try_from(len)) {
        free_guest_bytes(store, instance, ptr_i32, len_i32);
    }
    Ok(Some(text_result?))
}

fn read_core_commands(
    store: &mut Store<StoreLimits>,
    instance: &wasmtime::Instance,
) -> Result<Vec<CommandDef>, RuntimeError> {
    let Some(func) = instance.get_func(&mut *store, "sunrise_commands") else {
        return Ok(Vec::new());
    };
    let packed = func
        .typed::<(), i64>(&*store)
        .and_then(|func| func.call(&mut *store, ()))
        .map_err(|e| RuntimeError::Wasm(e.to_string()))?;
    match read_and_free_packed_string(store, instance, packed as u64)? {
        Some(commands_json) => Ok(serde_json::from_str(&commands_json)?),
        None => Ok(Vec::new()),
    }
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

fn convert_wit_motion(m: sunrise::plugin::types::MotionPreset) -> MotionPreset {
    match m {
        sunrise::plugin::types::MotionPreset::Switch => MotionPreset::Switch,
        sunrise::plugin::types::MotionPreset::Checkbox => MotionPreset::Checkbox,
        sunrise::plugin::types::MotionPreset::Radio => MotionPreset::Radio,
        sunrise::plugin::types::MotionPreset::Snappy => MotionPreset::Snappy,
        sunrise::plugin::types::MotionPreset::Popout => MotionPreset::Popout,
        sunrise::plugin::types::MotionPreset::Tab => MotionPreset::Tab,
        sunrise::plugin::types::MotionPreset::Modal => MotionPreset::Modal,
        sunrise::plugin::types::MotionPreset::Overlay => MotionPreset::Overlay,
        sunrise::plugin::types::MotionPreset::Drawer => MotionPreset::Drawer,
        sunrise::plugin::types::MotionPreset::Spinner => MotionPreset::Spinner,
        sunrise::plugin::types::MotionPreset::CustomSpring(s) => MotionPreset::CustomSpring {
            stiffness: s.stiffness,
            damping: s.damping,
            mass: s.mass,
        },
        sunrise::plugin::types::MotionPreset::CustomBezier(b) => MotionPreset::CustomBezier {
            p1x: b.p1x,
            p1y: b.p1y,
            p2x: b.p2x,
            p2y: b.p2y,
            duration_ms: b.duration_ms,
        },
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
        flex_grow: s.flex_grow,
        flex_shrink: s.flex_shrink,
        flex_wrap: s.flex_wrap,
        align_items: s.align_items,
        justify_content: s.justify_content,
        min_width: s.min_width,
        min_height: s.min_height,
        max_width: s.max_width,
        max_height: s.max_height,
        overflow: s.overflow,
        show_on_hover: None,
        cursor: s.cursor,
        hover: None,
        focus: None,
        motion: s.motion.map(convert_wit_motion),
        hide_below: None,
        hover_motion: None,
    }
}

fn convert_wit_widget_type(w: sunrise::plugin::types::WidgetType) -> WidgetType {
    match w {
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
        sunrise::plugin::types::WidgetType::Checkbox(spec) => WidgetType::Checkbox {
            checked: spec.checked,
            label: spec.label,
            disabled: spec.disabled,
        },
        sunrise::plugin::types::WidgetType::Radio(spec) => WidgetType::Radio {
            selected: spec.selected,
            value: spec.value,
            label: spec.label,
            disabled: spec.disabled,
        },
        sunrise::plugin::types::WidgetType::Progress(spec) => WidgetType::Progress {
            value: spec.value,
            indeterminate: spec.indeterminate,
            label: spec.label,
        },
        sunrise::plugin::types::WidgetType::Spinner(size) => WidgetType::Spinner { size },
        sunrise::plugin::types::WidgetType::Tabs(spec) => WidgetType::Tabs {
            active: spec.active,
            items: spec
                .items
                .into_iter()
                .map(|t| TabItemSpec {
                    id: t.id,
                    label: t.label,
                    badge: t.badge,
                })
                .collect(),
        },
        sunrise::plugin::types::WidgetType::Card(spec) => WidgetType::Card {
            title: spec.title,
            subtitle: spec.subtitle,
            collapsible: spec.collapsible,
            open: spec.open,
        },
        sunrise::plugin::types::WidgetType::Markdown(md) => WidgetType::Markdown(md),
    }
}

fn convert_wit_template_child(
    c: sunrise::plugin::types::TemplateChildSpec,
) -> Result<TemplateChildSpec, String> {
    Ok(TemplateChildSpec {
        widget_type: convert_wit_widget_type(c.widget),
        text_expr: c
            .text_expr_json
            .as_deref()
            .map(serde_json::from_str)
            .transpose()
            .map_err(|e| e.to_string())?,
        fg_expr: c
            .fg_expr_json
            .as_deref()
            .map(serde_json::from_str)
            .transpose()
            .map_err(|e| e.to_string())?,
        bg_expr: c
            .bg_expr_json
            .as_deref()
            .map(serde_json::from_str)
            .transpose()
            .map_err(|e| e.to_string())?,
        style: convert_wit_style(c.style),
        classes: c.classes,
    })
}

fn convert_wit_ui_node(n: sunrise::plugin::types::UiNode, caller_plugin_id: &str) -> UiNode {
    let mut style = convert_wit_style(n.style);
    style.hover = n.hover.map(|h| Box::new(convert_wit_style(h)));
    style.focus = n.focus.map(|f| Box::new(convert_wit_style(f)));
    UiNode {
        id: n.id,
        widget_type: convert_wit_widget_type(n.widget),
        style,
        classes: n.classes,
        on_click: n.on_click,
        on_change: n.on_change,
        children: n.children,
        key: n.key,
        tooltip: n.tooltip,
        bind: n.bind.map(|b| match b {
            sunrise::plugin::types::BindTarget::Setting(s) => BindTarget::Setting {
                plugin_id: caller_plugin_id.to_owned(),
                key: s.key,
            },
            sunrise::plugin::types::BindTarget::Local(l) => BindTarget::Local {
                surface_id: l.surface_id,
                key: l.key,
            },
        }),
        disabled: n.disabled,
    }
}

fn convert_wit_ui_op(op: sunrise::plugin::types::UiOp, caller_plugin_id: &str) -> UiOp {
    match op {
        sunrise::plugin::types::UiOp::ReplaceTree(r) => UiOp::ReplaceTree {
            root: r.root,
            nodes: r
                .nodes
                .into_iter()
                .map(|n| convert_wit_ui_node(n, caller_plugin_id))
                .collect(),
        },
        sunrise::plugin::types::UiOp::UpsertNode(n) => {
            UiOp::UpsertNode(convert_wit_ui_node(n, caller_plugin_id))
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ipc_rpc::IpcRpcClient;
    use crate::template_eval::FastMetaStore;
    use sunrise::plugin::host::Host;
    use sunrise_abi::{BridgeError, MetaStore, SlotCommitSink, Snowflake};

    #[derive(Default)]
    struct RecordingBridge {
        meta: Mutex<BTreeMap<(String, Snowflake, String), String>>,
        templates: Mutex<Vec<TemplateDef>>,
        batches: Mutex<Vec<SlotCommitBatch>>,
        settings_sections: Mutex<Vec<PluginSettingsSectionSpec>>,
        modals: Mutex<Vec<ModalSpec>>,
        settings_page_active: std::sync::atomic::AtomicBool,
        gui_rules: Mutex<Vec<GuiMutationRule>>,
    }

    impl sunrise_abi::ShadowStoreReader for RecordingBridge {
        fn get_user(&self, _id: Snowflake) -> Option<sunrise_abi::UserRecord> { None }
        fn get_guild(&self, _id: Snowflake) -> Option<sunrise_abi::GuildRecord> { None }
        fn get_channel(&self, _id: Snowflake) -> Option<sunrise_abi::ChannelRecord> { None }
        fn get_member(&self, _g: Snowflake, _u: Snowflake) -> Option<sunrise_abi::MemberRecord> { None }
        fn get_message(&self, _id: Snowflake) -> Option<sunrise_abi::MessageRecord> { None }
        fn get_voice_state(&self, _id: Snowflake) -> Option<sunrise_abi::VoiceStateRecord> { None }
        fn get_presence(&self, _id: Snowflake) -> Option<sunrise_abi::PresenceRecord> { None }
        fn get_relationships(&self) -> Vec<sunrise_abi::RelationshipRecord> { Vec::new() }
        fn is_message_deleted(&self, _id: Snowflake) -> bool { false }
        fn get_message_edits(&self, _id: Snowflake) -> Vec<sunrise_abi::MessageEdit> { Vec::new() }
        fn get_read_state(&self, _id: Snowflake) -> Option<sunrise_abi::ReadStateRecord> { None }
        fn current_user_id(&self) -> Option<Snowflake> { None }
    }

    impl MetaStore for RecordingBridge {
        fn get_meta(&self, scope: &str, id: Snowflake, key: &str) -> Option<String> {
            self.meta
                .lock()
                .get(&(scope.to_owned(), id, key.to_owned()))
                .cloned()
        }
        fn set_meta(
            &self,
            scope: &str,
            id: Snowflake,
            key: &str,
            value_json: &str,
        ) -> Result<(), BridgeError> {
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

    impl SlotCommitSink for RecordingBridge {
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
        fn slot_status(&self, _slot_id: &str) -> sunrise_abi::SlotStatus {
            sunrise_abi::SlotStatus::ActiveNative
        }
        fn upsert_gui_mutation(&self, rule: GuiMutationRule) -> Result<(), BridgeError> {
            self.gui_rules.lock().push(rule);
            Ok(())
        }
        fn register_settings_section(
            &self,
            section: PluginSettingsSectionSpec,
        ) -> Result<(), BridgeError> {
            self.settings_sections.lock().push(section);
            Ok(())
        }
        fn open_modal(&self, modal: ModalSpec) -> Result<(), BridgeError> {
            self.modals.lock().push(modal);
            Ok(())
        }
        fn can_open_modal_without_gesture(&self, plugin_id: &str, modal_id: &str) -> bool {
            if self.settings_page_active.load(std::sync::atomic::Ordering::Acquire) {
                return true;
            }
            self.modals
                .lock()
                .last()
                .is_some_and(|m| m.plugin_id == plugin_id && m.modal_id == modal_id)
        }
    }

    impl sunrise_abi::StylesheetRegistry for RecordingBridge {
        fn upsert_stylesheet(&self, _s: sunrise_abi::CompiledStylesheet) -> Result<(), BridgeError> { Ok(()) }
        fn remove_stylesheet(&self, _id: &str) -> Result<(), BridgeError> { Ok(()) }
        fn set_stylesheet_enabled(&self, _id: &str, _e: bool) -> Result<(), BridgeError> { Ok(()) }
        fn list_stylesheet_ids(&self) -> Vec<String> { Vec::new() }
    }
    impl sunrise_abi::StorageProvider for RecordingBridge {
        fn kv_get(&self, _ns: &str, _k: &str) -> Result<Option<String>, BridgeError> { Ok(None) }
        fn kv_set(&self, _ns: &str, _k: &str, _v: &str, _t: Option<u64>) -> Result<(), BridgeError> { Ok(()) }
        fn kv_delete(&self, _ns: &str, _k: &str) -> Result<(), BridgeError> { Ok(()) }
        fn kv_list_keys(&self, _ns: &str, _p: &str) -> Result<Vec<String>, BridgeError> { Ok(Vec::new()) }
        fn kv_bytes_used(&self, _ns: &str) -> Result<u64, BridgeError> { Ok(0) }
        fn config_get(&self, _p: &str) -> Result<Option<String>, BridgeError> { Ok(None) }
        fn config_set(&self, _p: &str, _c: &str) -> Result<(), BridgeError> { Ok(()) }
        fn secret_get(&self, _ns: &str, _k: &str) -> Result<Option<String>, BridgeError> { Ok(None) }
        fn secret_set(&self, _ns: &str, _k: &str, _v: &str) -> Result<(), BridgeError> { Ok(()) }
        fn secret_delete(&self, _ns: &str, _k: &str) -> Result<(), BridgeError> { Ok(()) }
    }
    impl sunrise_abi::RestDispatcher for RecordingBridge {
        fn dispatch_rest(&self, _p: &str, _r: RestRequest) -> Result<sunrise_abi::RestResponse, BridgeError> {
            Err(BridgeError::Unavailable("unused".into()))
        }
    }
    impl sunrise_abi::ActionKeybindRegistry for RecordingBridge {
        fn register_keybind(&self, _k: KeybindDef) -> Result<(), BridgeError> { Ok(()) }
        fn unregister_plugin_keybinds(&self, _p: &str) -> Result<(), BridgeError> { Ok(()) }
        fn register_command(&self, _c: CommandDef) -> Result<(), BridgeError> { Ok(()) }
        fn unregister_plugin_commands(&self, _p: &str) -> Result<(), BridgeError> { Ok(()) }
        fn list_commands(&self) -> Vec<CommandDef> { Vec::new() }
    }
    impl sunrise_abi::MessageBox for RecordingBridge {
        fn move_reply(&self, _r: sunrise_abi::ReplyMove) -> Result<(), BridgeError> { Ok(()) }
    }
    impl sunrise_abi::AccountActions for RecordingBridge {}
    impl sunrise_abi::Expressions for RecordingBridge {}
    impl sunrise_abi::RowDecorator for RecordingBridge {}
    impl sunrise_abi::LoadedMessages for RecordingBridge {}
    impl sunrise_abi::MediaControl for RecordingBridge {}
    impl sunrise_abi::PresenceFeed for RecordingBridge {}
    impl sunrise_abi::VoiceVolume for RecordingBridge {}
    impl sunrise_abi::SyntheticGatewayInjector for RecordingBridge {
        fn enqueue_synthetic_dispatch(&self, _r: sunrise_abi::SyntheticReplayRequest) -> Result<(), BridgeError> { Ok(()) }
    }
    impl sunrise_abi::PluginNotifier for RecordingBridge {
        fn log_plugin(&self, _p: &str, _l: &str, _m: &str) {}
        fn show_notice(&self, _n: NoticeRequest) {}
    }

    fn make_wasm_state(
        plugin_id: &str,
        scopes: &[&str],
        bridge: Arc<RecordingBridge>,
        slots: Arc<SlotEvaluator>,
    ) -> WasmPluginState {
        let (rpc, _rx) = IpcRpcClient::mock();
        WasmPluginState {
            plugin_id: plugin_id.to_owned(),
            broker: PermissionBroker::from_scopes(plugin_id, scopes).expect("broker"),
            bridge,
            slots,
            commands: Arc::new(CommandRegistry::new()),
            plugins: Weak::new(),
            rpc: Arc::new(rpc),
            external_fetch: None,
            time_limit: Duration::from_secs(1),
            max_wait: Duration::from_secs(1),
            deadline: Instant::now() + Duration::from_secs(1),
            wait_left: Duration::from_secs(1),
            limits: StoreLimitsBuilder::new().build(),
            is_waiting: Arc::default(),
            modal_gesture_armed: false,
            registered_styles: Arc::new(Mutex::new(Vec::new())),
            svg_quotas: Arc::new(Mutex::new(PluginSvgQuotaTracker::new())),
            gui_mutation_quotas: Arc::new(Mutex::new(PluginGuiMutationQuotaTracker::new())),
            active_endpoint_rules: BTreeSet::new(),
        }
    }

    fn wit_style() -> sunrise::plugin::types::StyleProps {
        sunrise::plugin::types::StyleProps {
            direction: None,
            gap: None,
            padding: None,
            margin: None,
            width: None,
            height: None,
            radius: None,
            bg: None,
            fg: None,
            border_width: None,
            border_color: None,
            opacity: None,
            font_size: None,
            font_weight: None,
            monospace: None,
            flex_grow: None,
            flex_shrink: None,
            flex_wrap: None,
            align_items: None,
            justify_content: None,
            min_width: None,
            min_height: None,
            max_width: None,
            max_height: None,
            overflow: None,
            cursor: None,
            motion: None,
        }
    }

    fn wit_setting_node(id: u32, spoofed_plugin_id: &str, key: &str) -> sunrise::plugin::types::UiNode {
        sunrise::plugin::types::UiNode {
            id,
            widget: sunrise::plugin::types::WidgetType::Toggle(true),
            style: wit_style(),
            hover: None,
            focus: None,
            classes: Vec::new(),
            on_click: None,
            on_change: None,
            children: Vec::new(),
            key: None,
            tooltip: None,
            bind: Some(sunrise::plugin::types::BindTarget::Setting(
                sunrise::plugin::types::SettingBind {
                    plugin_id: spoofed_plugin_id.to_owned(),
                    key: key.to_owned(),
                },
            )),
            disabled: false,
        }
    }

    #[test]
    fn wasm_meta_bindings_enforce_caller_scope() {
        let bridge = Arc::new(RecordingBridge::default());
        let slots = Arc::new(SlotEvaluator::new(Arc::new(FastMetaStore::new())));
        bridge
            .set_meta("plugin-b", 0, "secret", r#""victim-0""#)
            .unwrap();
        bridge
            .set_meta("plugin-b", 12345, "canary", r#""victim-12345""#)
            .unwrap();
        slots
            .meta_store()
            .set_meta_json("plugin-b", 12345, "canary", r#""victim-12345""#)
            .unwrap();

        let mut state = make_wasm_state("plugin-a", &[], bridge.clone(), slots.clone());

        // Cross-plugin reads return None and cross-plugin writes fail.
        assert_eq!(state.get_meta("plugin-b".into(), "secret".into()), None);
        assert_eq!(
            state.get_target_meta("plugin-b".into(), 12345, "canary".into()),
            None
        );
        assert!(
            state
                .set_meta("plugin-b".into(), "secret".into(), r#""pwned""#.into())
                .is_err()
        );
        assert!(
            state
                .set_target_meta(
                    "plugin-b".into(),
                    12345,
                    "canary".into(),
                    r#""pwned""#.into()
                )
                .is_err()
        );

        // Victim metadata remains intact.
        assert_eq!(
            bridge.get_meta("plugin-b", 0, "secret").as_deref(),
            Some(r#""victim-0""#)
        );
        assert_eq!(
            bridge.get_meta("plugin-b", 12345, "canary").as_deref(),
            Some(r#""victim-12345""#)
        );

        // Self and empty scopes continue to work.
        state
            .set_meta(String::new(), "own".into(), r#""ok1""#.into())
            .expect("empty scope");
        assert_eq!(
            state.get_meta("plugin-a".into(), "own".into()).as_deref(),
            Some(r#""ok1""#)
        );
        state
            .set_target_meta("plugin-a".into(), 99, "k".into(), r#""ok2""#.into())
            .expect("self scope");
        assert_eq!(
            state.get_target_meta(String::new(), 99, "k".into()).as_deref(),
            Some(r#""ok2""#)
        );
    }

    #[test]
    fn wasm_mount_template_and_ui_nodes_enforce_caller_identity() {
        let bridge = Arc::new(RecordingBridge::default());
        let slots = Arc::new(SlotEvaluator::new(Arc::new(FastMetaStore::new())));
        let mut state = make_wasm_state("plugin-a", &["ui:slots"], bridge.clone(), slots.clone());

        let tpl = sunrise::plugin::types::TemplateDef {
            plugin_id: "plugin-b".to_owned(),
            slot_id: "message.header".to_owned(),
            when_expr_json: None,
            badge_text_json: None,
            fg_expr_json: None,
            bg_expr_json: None,
            classes: Vec::new(),
            style: wit_style(),
            on_click: None,
            children: Vec::new(),
            intrinsic_size: None,
        };
        state.mount_template(tpl).expect("mount_template");
        assert_eq!(bridge.templates.lock().len(), 1);
        assert_eq!(bridge.templates.lock()[0].plugin_id, "plugin-a");

        // Unmounting plugin-a removes the template completely.
        bridge.unmount_plugin_slots("plugin-a").unwrap();
        assert!(bridge.templates.lock().is_empty());

        // BindTarget::Setting is forced to plugin-a across all WIT UI node ingestion paths.
        state
            .commit_ui_ops(
                "message.header".into(),
                42,
                vec![
                    sunrise::plugin::types::UiOp::ReplaceTree(
                        sunrise::plugin::types::ReplaceTreeOp {
                            root: Some(1),
                            nodes: vec![wit_setting_node(1, "plugin-b", "k1")],
                        },
                    ),
                    sunrise::plugin::types::UiOp::UpsertNode(wit_setting_node(2, "plugin-b", "k2")),
                ],
                sunrise::plugin::types::IntrinsicSize {
                    width: None,
                    height: None,
                    min_height: None,
                },
                sunrise::plugin::types::ScrollPolicy::Reserve,
            )
            .expect("commit_ui_ops");

        state
            .register_settings_section(sunrise::plugin::types::SettingsSectionSpec {
                section_id: "sec".into(),
                title: "Sec".into(),
                description: "Desc".into(),
                root: Some(1),
                nodes: vec![wit_setting_node(1, "plugin-b", "k3")],
            })
            .expect("register_settings_section");

        state.modal_gesture_armed = true;
        state
            .open_modal(sunrise::plugin::types::ModalSpec {
                modal_id: "m1".into(),
                title: "Modal".into(),
                subtitle: None,
                size: sunrise::plugin::types::ModalSize::Medium,
                body_root: Some(1),
                body_nodes: vec![wit_setting_node(1, "plugin-b", "k4")],
                footer_root: Some(2),
                footer_nodes: vec![wit_setting_node(2, "plugin-b", "k5")],
                on_close: None,
            })
            .expect("open_modal");

        state
            .upsert_gui_mutation(sunrise::plugin::types::GuiMutationRule {
                rule_id: "r1".into(),
                selector: "#chatbar".into(),
                mode: "append".into(),
                root: Some(1),
                nodes: vec![wit_setting_node(1, "plugin-b", "k6")],
                style: None,
            })
            .expect("upsert_gui_mutation");

        let assert_setting_owner = |node: &UiNode, expected_key: &str| {
            assert_eq!(
                node.bind,
                Some(BindTarget::Setting {
                    plugin_id: "plugin-a".to_owned(),
                    key: expected_key.to_owned(),
                })
            );
        };

        let batches = bridge.batches.lock();
        match &batches[0].ops[0] {
            UiOp::ReplaceTree { nodes, .. } => assert_setting_owner(&nodes[0], "k1"),
            _ => panic!("expected ReplaceTree"),
        }
        match &batches[0].ops[1] {
            UiOp::UpsertNode(node) => assert_setting_owner(node, "k2"),
            _ => panic!("expected UpsertNode"),
        }
        assert_setting_owner(&bridge.settings_sections.lock()[0].nodes[0], "k3");
        assert_setting_owner(&bridge.modals.lock()[0].body_nodes[0], "k4");
        assert_setting_owner(&bridge.modals.lock()[0].footer_nodes[0], "k5");
        match &bridge.gui_rules.lock()[0].action {
            GuiMutationAction::Append { nodes, .. } => assert_setting_owner(&nodes[0], "k6"),
            _ => panic!("expected Append"),
        }
    }

    #[test]
    fn wasm_register_svg_asset_enforces_scoping_and_quotas() {
        use sunrise::plugin::host::Host as _;

        let bridge = Arc::new(RecordingBridge::default());
        let slots = Arc::new(SlotEvaluator::new(Arc::new(crate::FastMetaStore::new())));
        let mut state = make_wasm_state("evil-wasm", &["ui:slots"], bridge.clone(), slots);

        for bad in [
            "sunrise/icons/victim/badge.svg",
            "icons/Download.svg",
            "../victim/badge.svg",
            "badge.png",
            "badge.svg#rot=3",
        ] {
            let err = state
                .register_svg_asset(bad.to_owned(), b"<svg/>".to_vec())
                .unwrap_err();
            assert!(err.contains("invalid argument"), "unexpected error for {bad}: {err}");
        }

        let big = vec![b'x'; sunrise_abi::MAX_PLUGIN_SVG_ASSET_BYTES + 1];
        let err = state
            .register_svg_asset("badge.svg".to_owned(), big)
            .unwrap_err();
        assert!(err.contains("quota exceeded"), "unexpected error: {err}");

        state
            .register_svg_asset("badge".to_owned(), b"<svg id=\"ok\"/>".to_vec())
            .expect("compliant wasm svg");
        state
            .register_svg_asset(
                "sunrise/icons/evil-wasm/second.svg".to_owned(),
                b"<svg id=\"ok2\"/>".to_vec(),
            )
            .expect("compliant scoped wasm svg");

        let mut quota_hit = false;
        for i in 0..10u8 {
            let mut buf = vec![b'a'; 64 * 1024];
            buf[0] = i;
            if let Err(err) = state.register_svg_asset("leak.svg".to_owned(), buf) {
                assert!(err.contains("quota exceeded"), "unexpected error: {err}");
                quota_hit = true;
                break;
            }
        }
        assert!(quota_hit, "expected lifetime svg byte quota error");
    }

    #[test]
    fn wasm_upsert_gui_mutation_enforces_quotas_and_limits() {
        use sunrise::plugin::host::Host as _;

        let bridge = Arc::new(RecordingBridge::default());
        let slots = Arc::new(SlotEvaluator::new(Arc::new(crate::FastMetaStore::new())));
        let mut state = make_wasm_state("evil-wasm", &["ui:slots"], bridge.clone(), slots);

        // Oversized selector rejected before reaching bridge.
        let err = state
            .upsert_gui_mutation(sunrise::plugin::types::GuiMutationRule {
                rule_id: "r-big-sel".into(),
                selector: format!("#{}", "a".repeat(8192)),
                mode: "hide".into(),
                root: None,
                nodes: Vec::new(),
                style: None,
            })
            .expect_err("oversized selector should be rejected");
        assert!(err.contains("invalid argument"), "unexpected error: {err}");
        assert!(bridge.gui_rules.lock().is_empty());

        // Oversized UiNode vector rejected before reaching bridge.
        let too_many_nodes = (0..=sunrise_abi::MAX_GUI_MUTATION_NODES_PER_RULE)
            .map(|i| wit_setting_node((i + 1) as u32, "evil-wasm", "k"))
            .collect();
        let err = state
            .upsert_gui_mutation(sunrise::plugin::types::GuiMutationRule {
                rule_id: "r-big-tree".into(),
                selector: "#chatbar".into(),
                mode: "append".into(),
                root: Some(1),
                nodes: too_many_nodes,
                style: None,
            })
            .expect_err("oversized node count should be rejected");
        assert!(err.contains("invalid argument"), "unexpected error: {err}");
        assert!(bridge.gui_rules.lock().is_empty());

        // Fill per-plugin active rule quota.
        for i in 0..sunrise_abi::MAX_GUI_MUTATION_RULES_PER_PLUGIN {
            state
                .upsert_gui_mutation(sunrise::plugin::types::GuiMutationRule {
                    rule_id: format!("r-{i}"),
                    selector: format!("#el-{i}"),
                    mode: "hide".into(),
                    root: None,
                    nodes: Vec::new(),
                    style: None,
                })
                .expect("within quota");
        }
        assert_eq!(
            bridge.gui_rules.lock().len(),
            sunrise_abi::MAX_GUI_MUTATION_RULES_PER_PLUGIN
        );

        // Updating an existing rule_id must succeed without consuming a new slot.
        state
            .upsert_gui_mutation(sunrise::plugin::types::GuiMutationRule {
                rule_id: "r-0".into(),
                selector: "#el-updated".into(),
                mode: "hide".into(),
                root: None,
                nodes: Vec::new(),
                style: None,
            })
            .expect("in-place update should succeed");

        // Adding one more distinct rule_id must fail with quota exceeded.
        let err = state
            .upsert_gui_mutation(sunrise::plugin::types::GuiMutationRule {
                rule_id: "r-overflow".into(),
                selector: "#el-overflow".into(),
                mode: "hide".into(),
                root: None,
                nodes: Vec::new(),
                style: None,
            })
            .expect_err("overflow rule should be rejected");
        assert!(err.contains("quota exceeded"), "unexpected error: {err}");

        // Removing a rule frees a quota slot.
        state
            .remove_gui_mutation("r-0".into())
            .expect("remove_gui_mutation");
        state
            .upsert_gui_mutation(sunrise::plugin::types::GuiMutationRule {
                rule_id: "r-overflow".into(),
                selector: "#el-overflow".into(),
                mode: "hide".into(),
                root: None,
                nodes: Vec::new(),
                style: None,
            })
            .expect("slot should be available after remove");
    }

    #[test]
    fn wasm_mount_template_requires_store_read_for_store_fields() {
        let bridge = Arc::new(RecordingBridge::default());
        let slots = Arc::new(SlotEvaluator::new(Arc::new(FastMetaStore::new())));
        let mut ui_only = make_wasm_state("ui-only-wasm", &["ui:slots"], bridge.clone(), slots.clone());

        let base_tpl = || sunrise::plugin::types::TemplateDef {
            plugin_id: "ui-only-wasm".to_owned(),
            slot_id: "message.header".to_owned(),
            when_expr_json: None,
            badge_text_json: None,
            fg_expr_json: None,
            bg_expr_json: None,
            classes: Vec::new(),
            style: wit_style(),
            on_click: None,
            children: Vec::new(),
            intrinsic_size: None,
        };

        // Top-level StoreField in when_expr, badge_text, fg_expr, bg_expr (including nested & unknown).
        let store_cases = [
            {
                let mut t = base_tpl();
                t.when_expr_json = Some(
                    r#"{"Eq":[{"StoreField":"author.username"},{"Const":{"Str":"canary"}}]}"#
                        .to_owned(),
                );
                t
            },
            {
                let mut t = base_tpl();
                t.badge_text_json = Some(r#"{"StoreField":"author.username"}"#.to_owned());
                t
            },
            {
                let mut t = base_tpl();
                t.fg_expr_json = Some(
                    r##"{"Concat":[{"Const":{"Str":"#"}},{"StoreField":"unknown.future_field"}]}"##
                        .to_owned(),
                );
                t
            },
            {
                let mut t = base_tpl();
                t.bg_expr_json = Some(r#"{"StoreField":"presence.status"}"#.to_owned());
                t
            },
            {
                let mut t = base_tpl();
                t.children = vec![sunrise::plugin::types::TemplateChildSpec {
                    widget: sunrise::plugin::types::WidgetType::Text(String::new()),
                    text_expr_json: Some(r#"{"StoreField":"user.username"}"#.to_owned()),
                    fg_expr_json: None,
                    bg_expr_json: None,
                    style: wit_style(),
                    classes: Vec::new(),
                }];
                t
            },
            {
                let mut t = base_tpl();
                t.children = vec![sunrise::plugin::types::TemplateChildSpec {
                    widget: sunrise::plugin::types::WidgetType::Text(String::new()),
                    text_expr_json: None,
                    fg_expr_json: Some(r#"{"StoreField":"user.bot"}"#.to_owned()),
                    bg_expr_json: None,
                    style: wit_style(),
                    classes: Vec::new(),
                }];
                t
            },
            {
                let mut t = base_tpl();
                t.children = vec![sunrise::plugin::types::TemplateChildSpec {
                    widget: sunrise::plugin::types::WidgetType::Text(String::new()),
                    text_expr_json: None,
                    fg_expr_json: None,
                    bg_expr_json: Some(r#"{"StoreField":"channel.nsfw"}"#.to_owned()),
                    style: wit_style(),
                    classes: Vec::new(),
                }];
                t
            },
        ];

        for (idx, tpl) in store_cases.into_iter().enumerate() {
            let err = ui_only
                .mount_template(tpl)
                .expect_err(&format!("case {idx} should fail without STORE_READ"));
            assert!(
                err.contains("STORE_READ"),
                "case {idx} expected STORE_READ error, got: {err}"
            );
        }
        assert!(
            bridge.templates.lock().is_empty(),
            "rejected templates must not reach bridge"
        );

        // Non-store template (Const / Meta / Setting) still succeeds for UI_SLOTS-only plugin.
        let mut safe_tpl = base_tpl();
        safe_tpl.when_expr_json = Some(r#"{"Const":{"Bool":true}}"#.to_owned());
        safe_tpl.badge_text_json = Some(
            r#"{"Concat":[{"Meta":"tag"},{"Setting":"suffix"}]}"#.to_owned(),
        );
        ui_only
            .mount_template(safe_tpl)
            .expect("non-store template should mount with ui:slots only");
        assert_eq!(bridge.templates.lock().len(), 1);

        // Plugin with ui:slots + store:read can mount StoreField templates.
        let mut with_store = make_wasm_state(
            "store-wasm",
            &["ui:slots", "store:read"],
            bridge.clone(),
            slots.clone(),
        );
        let mut store_tpl = base_tpl();
        store_tpl.plugin_id = "store-wasm".to_owned();
        store_tpl.when_expr_json = Some(r#"{"StoreField":"message.deleted"}"#.to_owned());
        store_tpl.badge_text_json = Some(r#"{"StoreField":"author.username"}"#.to_owned());
        with_store
            .mount_template(store_tpl)
            .expect("StoreField template should mount with ui:slots + store:read");
        assert_eq!(bridge.templates.lock().len(), 2);
    }

    #[test]
    fn wasm_open_modal_enforces_user_gesture_and_allows_settings_or_same_modal_refresh() {
        let bridge = Arc::new(RecordingBridge::default());
        let slots = Arc::new(SlotEvaluator::new(Arc::new(FastMetaStore::new())));
        let mut state = make_wasm_state("wasm-modal", &["ui:slots"], bridge.clone(), slots);

        let make_spec = |id: &str, title: &str| sunrise::plugin::types::ModalSpec {
            modal_id: id.to_owned(),
            title: title.to_owned(),
            subtitle: None,
            size: sunrise::plugin::types::ModalSize::Medium,
            body_root: None,
            body_nodes: Vec::new(),
            footer_root: None,
            footer_nodes: Vec::new(),
            on_close: None,
        };

        // Unprompted open_modal outside settings is rejected.
        let err = state
            .open_modal(make_spec("m1", "Unprompted"))
            .expect_err("open_modal without gesture should fail");
        assert!(
            err.contains("requires a user click gesture"),
            "unexpected error: {err}"
        );
        assert!(bridge.modals.lock().is_empty());

        // Arming the click gesture allows opening one modal and consumes the gesture.
        state.modal_gesture_armed = true;
        state
            .open_modal(make_spec("m1", "Opened"))
            .expect("open_modal with click gesture should succeed");
        assert!(!state.modal_gesture_armed, "gesture must be consumed");

        // Opening a different modal without a fresh gesture is rejected.
        let err = state
            .open_modal(make_spec("m2", "Second"))
            .expect_err("second modal without fresh gesture should fail");
        assert!(err.contains("requires a user click gesture"));

        // Refreshing the same open modal succeeds asynchronously without a gesture.
        state
            .open_modal(make_spec("m1", "Refreshed"))
            .expect("refreshing open modal should succeed without gesture");
        assert_eq!(bridge.modals.lock().last().unwrap().title, "Refreshed");

        // Opening a new modal while Sunrise settings page is active succeeds without a gesture.
        bridge
            .settings_page_active
            .store(true, std::sync::atomic::Ordering::Release);
        state
            .open_modal(make_spec("m3", "In Settings"))
            .expect("open_modal in settings page should succeed");
        assert_eq!(bridge.modals.lock().last().unwrap().modal_id, "m3");
    }

    #[test]
    fn wasm_upsert_endpoint_rule_enforces_validation_and_quota() {
        use sunrise_abi::MAX_ENDPOINT_PATH_PATTERN_LEN;

        let bridge = Arc::new(RecordingBridge::default());
        let slots = Arc::new(SlotEvaluator::new(Arc::new(FastMetaStore::new())));
        let mut state = make_wasm_state("wasm-net", &["rest:intercept"], bridge, slots);

        let make_rule = |id: &str, path: &str, action: sunrise::plugin::types::EndpointRuleAction| {
            sunrise::plugin::types::EndpointRuleSpec {
                rule_id: id.to_owned(),
                method: "POST".to_owned(),
                path_pattern: path.to_owned(),
                action,
            }
        };

        // Oversized path_pattern is rejected before reaching the bridge.
        let err = state
            .upsert_endpoint_rule(make_rule(
                "oversized",
                &format!("/{}", "a".repeat(MAX_ENDPOINT_PATH_PATTERN_LEN)),
                sunrise::plugin::types::EndpointRuleAction::PassRequest,
            ))
            .expect_err("oversized path_pattern should fail");
        assert!(err.contains("path_pattern"), "unexpected err: {err}");

        // Register up to MAX_ENDPOINT_RULES_PER_PLUGIN distinct rules.
        for i in 0..MAX_ENDPOINT_RULES_PER_PLUGIN {
            state
                .upsert_endpoint_rule(make_rule(
                    &format!("rule-{i}"),
                    &format!("/channels/{i}/typing"),
                    sunrise::plugin::types::EndpointRuleAction::PassRequest,
                ))
                .expect("rule within quota should succeed");
        }

        // In-place update at the cap succeeds.
        state
            .upsert_endpoint_rule(make_rule(
                "rule-0",
                "/channels/0/typing",
                sunrise::plugin::types::EndpointRuleAction::DropRequest,
            ))
            .expect("in-place update at cap should succeed");

        // Next distinct rule_id fails with a quota error.
        let err = state
            .upsert_endpoint_rule(make_rule(
                "rule-overflow",
                "/channels/overflow/typing",
                sunrise::plugin::types::EndpointRuleAction::PassRequest,
            ))
            .expect_err("exceeding quota should fail");
        assert!(err.contains("quota"), "unexpected err: {err}");

        // Removing a rule frees a slot immediately.
        state
            .remove_endpoint_rule("rule-1".to_owned())
            .expect("remove_endpoint_rule should succeed");
        state
            .upsert_endpoint_rule(make_rule(
                "rule-replacement",
                "/channels/replacement/typing",
                sunrise::plugin::types::EndpointRuleAction::PassRequest,
            ))
            .expect("freed slot should allow new rule");
    }

    #[test]
    fn wasm_zero_permission_meta_quotas_and_unload_reclaim() {
        let bridge = Arc::new(RecordingBridge::default());
        let slots = Arc::new(SlotEvaluator::new(Arc::new(FastMetaStore::new())));
        let host = WasmHost::new(
            WasmHostConfig::default(),
            bridge.clone(),
            slots.clone(),
            Arc::new(CommandRegistry::new()),
            Arc::new(IpcRpcClient::auto()),
            None,
        );

        // Seed victim metadata in both bridge and FastMetaStore.
        bridge
            .set_meta("plugin-b", 1, "victim", r#""intact""#)
            .unwrap();
        slots
            .meta_store()
            .set_meta_json("plugin-b", 1, "victim", r#""intact""#)
            .unwrap();

        let mut state = make_wasm_state("plugin-a", &[], bridge.clone(), slots.clone());

        // Oversized key and oversized value are rejected without mutating bridge or FastMetaStore.
        let long_key = "k".repeat(sunrise_abi::MAX_META_KEY_BYTES + 1);
        let err = state
            .set_meta(String::new(), long_key, "1".into())
            .expect_err("oversized key must fail");
        assert!(err.contains("quota exceeded"), "unexpected error: {err}");

        let long_val = format!("\"{}\"", "a".repeat(sunrise_abi::MAX_META_VALUE_BYTES));
        let err = state
            .set_target_meta(String::new(), 1, "k".into(), long_val)
            .expect_err("oversized value must fail");
        assert!(err.contains("quota exceeded"), "unexpected error: {err}");
        assert_eq!(
            bridge.meta.lock().keys().filter(|(s, _, _)| s == "plugin-a").count(),
            0
        );

        // Unbounded 4 KiB writes hit byte quota cleanly.
        let blob = format!("\"{}\"", "a".repeat(4096));
        let mut accepted = 0usize;
        let mut hit_quota = false;
        for i in 0..5000u64 {
            match state.set_target_meta(String::new(), i + 1, "blob".into(), blob.clone()) {
                Ok(()) => accepted += 1,
                Err(e) if e.contains("quota exceeded") => {
                    hit_quota = true;
                    break;
                }
                Err(other) => panic!("unexpected error: {other}"),
            }
        }
        assert!(hit_quota, "expected byte quota error");
        assert!(accepted > 0);
        assert_eq!(
            bridge.meta.lock().keys().filter(|(s, _, _)| s == "plugin-a").count(),
            accepted
        );
        assert_eq!(slots.meta_store().scope_entry_count("plugin-a"), accepted);

        // Overwriting an existing key succeeds and does not double-count entries.
        state
            .set_target_meta(String::new(), 1, "blob".into(), r#""small""#.into())
            .expect("overwrite existing key must succeed");
        assert_eq!(slots.meta_store().scope_entry_count("plugin-a"), accepted);

        // Unloading plugin reclaims both HostBridge and FastMetaStore entries + interned keys.
        host.remove_registrations("plugin-a", Vec::new());
        assert_eq!(
            bridge.meta.lock().keys().filter(|(s, _, _)| s == "plugin-a").count(),
            0
        );
        assert_eq!(slots.meta_store().scope_entry_count("plugin-a"), 0);
        assert_eq!(slots.meta_store().scope_byte_count("plugin-a"), 0);
        assert_eq!(slots.meta_store().scope_interned_key_count("plugin-a"), 0);

        // Victim metadata remains untouched.
        assert_eq!(
            bridge.get_meta("plugin-b", 1, "victim").as_deref(),
            Some(r#""intact""#)
        );
        assert_eq!(slots.meta_store().scope_entry_count("plugin-b"), 1);
    }
}
