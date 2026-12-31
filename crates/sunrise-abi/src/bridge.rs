use bitflags::bitflags;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use thiserror::Error;

use crate::css::CompiledStylesheet;
use crate::plugin_api::{
    AccountActions, Expressions, LoadedMessages, MediaControl, PresenceFeed, RowDecorator,
    VoiceVolume,
};
use crate::proto::{
    CommandDef, DeleteKey, EndpointRuleSpec, KeybindDef, ReplyMove, RestRequest, RestResponse,
    SyntheticReplayRequest,
};
use crate::store::{ShadowStoreReader, Snowflake};
use crate::ui::{
    ChatbarButtonSpec, ContextMenuItemSpec, GuiMutationRule, HandlerId, MenuType, ModalSpec,
    PluginSettingsSectionSpec, SlotCommitBatch, SlotDiagnostics, SlotStatus, TemplateDef,
    TitleBarButtonSpec,
};

#[derive(Debug, Error)]
pub enum BridgeError {
    #[error("permission denied: {0}")]
    PermissionDenied(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("invalid argument: {0}")]
    InvalidArgument(String),
    #[error("quota exceeded: {0}")]
    QuotaExceeded(String),
    #[error("rate limited: retry after {retry_after_ms}ms")]
    RateLimited { retry_after_ms: u64 },
    #[error("unavailable: {0}")]
    Unavailable(String),
    #[error("io error: {0}")]
    Io(String),
    #[error("internal error: {0}")]
    Internal(String),
}

bitflags! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
    pub struct PluginPermission: u32 {
        const STORE_READ         = 1 << 0;
        const GATEWAY_LISTEN     = 1 << 1;
        const GATEWAY_MUTATE     = 1 << 2;
        const GATEWAY_REPLAY     = 1 << 3;
        const REST_SEND          = 1 << 4;
        const REST_INTERCEPT     = 1 << 5;
        const UI_SLOTS           = 1 << 6;
        const STYLESHEETS        = 1 << 7;
        const STORAGE_KV         = 1 << 8;
        const STORAGE_SECRETS    = 1 << 9;
        const COMMANDS           = 1 << 10;
        const KEYBINDS           = 1 << 11;
        const EXTERNAL_FETCH     = 1 << 12;
        const LOCAL_IPC          = 1 << 13;
        const MESSAGE_BOX        = 1 << 14;
        const MESSAGE_SEND       = 1 << 15;
        const MEDIA_CONTROL      = 1 << 16;
        const ACCOUNT_ACTIONS    = 1 << 17;
        const VOICE_VOLUME       = 1 << 18;
        const ADD_EXPRESSIONS    = 1 << 19;
        const MESSAGE_DELETE     = 1 << 20;
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginManifest {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub authors: Vec<String>,
    pub entry: String,
    pub builtin: bool,
    pub is_wasm: bool,
    pub permissions: PluginPermission,
    pub subscribed_events: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SettingOptionType {
    Boolean,
    String,
    Number,
    Integer,
    Select,
    Slider,
    Color,
    Component,
    Secret,
    Keybind,
    Button,
    Custom,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SettingSelectChoice {
    pub label: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginSettingDef {
    pub key: String,
    pub label: String,
    pub description: String,
    pub option_type: SettingOptionType,
    pub default_json: String,
    pub choices: Vec<SettingSelectChoice>,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub step: Option<f64>,
    pub restart_needed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NoticeLevel {
    Info,
    Success,
    Warning,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoticeRequest {
    pub plugin_id: String,
    pub level: NoticeLevel,
    pub message: String,
    pub duration_ms: u32,
}

pub const MAX_META_KEY_BYTES: usize = 128;
pub const MAX_META_VALUE_BYTES: usize = 8 * 1024;
pub const MAX_META_ENTRIES_PER_PLUGIN: usize = 65_536;
pub const MAX_META_BYTES_PER_PLUGIN: usize = 8 * 1024 * 1024;
pub const MAX_META_KEYS_PER_PLUGIN: usize = 4096;

pub trait MetaStore: Send + Sync {
    fn get_meta(&self, scope: &str, id: Snowflake, key: &str) -> Option<String>;
    fn set_meta(&self, scope: &str, id: Snowflake, key: &str, value_json: &str) -> Result<(), BridgeError>;
    fn remove_meta(&self, scope: &str, id: Snowflake, key: &str) -> Result<(), BridgeError>;
    fn snapshot_meta(&self, scope: &str, id: Snowflake) -> BTreeMap<String, String>;
    fn clear_meta_scope(&self, scope: &str) -> Result<(), BridgeError>;
}

pub trait SlotCommitSink: Send + Sync {
    fn commit_slot_batch(&self, batch: SlotCommitBatch) -> Result<(), BridgeError>;
    fn mount_template(&self, template: TemplateDef) -> Result<(), BridgeError>;
    fn unmount_plugin_slots(&self, plugin_id: &str) -> Result<(), BridgeError>;
    fn unmount_slot_target(
        &self,
        _plugin_id: &str,
        _slot_id: &str,
        _target_id: Option<Snowflake>,
    ) -> Result<(), BridgeError> {
        Ok(())
    }
    fn forget_handler(&self, _plugin_id: &str, _handler_id: HandlerId) {}
    fn slot_status(&self, slot_id: &str) -> SlotStatus;
    fn slot_diagnostics(&self) -> Vec<SlotDiagnostics> {
        Vec::new()
    }
    fn upsert_gui_mutation(&self, _rule: GuiMutationRule) -> Result<(), BridgeError> {
        Ok(())
    }
    fn remove_gui_mutation(&self, _plugin_id: &str, _rule_id: &str) -> Result<(), BridgeError> {
        Ok(())
    }
    fn clear_plugin_gui_mutations(&self, _plugin_id: &str) -> Result<(), BridgeError> {
        Ok(())
    }
    fn register_svg_asset(
        &self,
        _plugin_id: &str,
        _asset_path: &str,
        _svg_bytes: Vec<u8>,
    ) -> Result<(), BridgeError> {
        Ok(())
    }
    fn unregister_plugin_svg_assets(&self, _plugin_id: &str) -> Result<(), BridgeError> {
        Ok(())
    }
    fn upsert_chatbar_button(&self, _button: ChatbarButtonSpec) -> Result<(), BridgeError> {
        Ok(())
    }
    fn remove_chatbar_button(&self, _plugin_id: &str, _button_id: &str) -> Result<(), BridgeError> {
        Ok(())
    }
    fn clear_plugin_chatbar_buttons(&self, _plugin_id: &str) -> Result<(), BridgeError> {
        Ok(())
    }
    fn upsert_title_bar_button(&self, _button: TitleBarButtonSpec) -> Result<(), BridgeError> {
        Ok(())
    }
    fn remove_title_bar_button(&self, _plugin_id: &str, _button_id: &str) -> Result<(), BridgeError> {
        Ok(())
    }
    fn clear_plugin_title_bar_buttons(&self, _plugin_id: &str) -> Result<(), BridgeError> {
        Ok(())
    }
    fn add_context_menu_item(&self, _item: ContextMenuItemSpec) -> Result<(), BridgeError> {
        Ok(())
    }
    fn can_add_context_menu_item(&self, _menu: MenuType) -> bool {
        false
    }

    fn remove_context_menu_item(&self, _plugin_id: &str, _item_id: &str) -> Result<(), BridgeError> {
        Ok(())
    }

    fn clear_plugin_context_menu_items(&self, _plugin_id: &str) -> Result<(), BridgeError> {
        Ok(())
    }
    fn register_settings_section(
        &self,
        _section: PluginSettingsSectionSpec,
    ) -> Result<(), BridgeError> {
        Ok(())
    }
    fn clear_plugin_settings_sections(&self, _plugin_id: &str) -> Result<(), BridgeError> {
        Ok(())
    }
    fn register_settings_schema(
        &self,
        _plugin_id: &str,
        _defs: Vec<PluginSettingDef>,
    ) -> Result<(), BridgeError> {
        Ok(())
    }
    fn clear_settings_schema(&self, _plugin_id: &str) -> Result<(), BridgeError> {
        Ok(())
    }
    fn open_modal(&self, _modal: ModalSpec) -> Result<(), BridgeError> {
        Ok(())
    }
    fn can_open_modal_without_gesture(&self, _plugin_id: &str, _modal_id: &str) -> bool {
        false
    }
    fn close_modal(&self, _plugin_id: &str, _modal_id: Option<&str>) -> Result<(), BridgeError> {
        Ok(())
    }
    fn clear_plugin_modals(&self, _plugin_id: &str) -> Result<(), BridgeError> {
        Ok(())
    }
    fn upsert_endpoint_rule(&self, _rule: EndpointRuleSpec) -> Result<(), BridgeError> {
        Ok(())
    }
    fn remove_endpoint_rule(&self, _plugin_id: &str, _rule_id: &str) -> Result<(), BridgeError> {
        Ok(())
    }
    fn clear_plugin_endpoint_rules(&self, _plugin_id: &str) -> Result<(), BridgeError> {
        Ok(())
    }
}

pub trait StylesheetRegistry: Send + Sync {
    fn upsert_stylesheet(&self, sheet: CompiledStylesheet) -> Result<(), BridgeError>;
    fn upsert_stylesheet_with_enabled(
        &self,
        sheet: CompiledStylesheet,
        enabled: bool,
    ) -> Result<(), BridgeError> {
        let id = sheet.id.clone();
        self.upsert_stylesheet(sheet)?;
        if !enabled {
            self.set_stylesheet_enabled(&id, false)?;
        }
        Ok(())
    }
    fn remove_stylesheet(&self, stylesheet_id: &str) -> Result<(), BridgeError>;
    fn set_stylesheet_enabled(&self, stylesheet_id: &str, enabled: bool) -> Result<(), BridgeError>;
    fn list_stylesheet_ids(&self) -> Vec<String>;
}

pub trait StorageProvider: Send + Sync {
    fn kv_get(&self, namespace: &str, key: &str) -> Result<Option<String>, BridgeError>;
    fn kv_set(&self, namespace: &str, key: &str, value_json: &str, ttl_secs: Option<u64>) -> Result<(), BridgeError>;
    fn kv_delete(&self, namespace: &str, key: &str) -> Result<(), BridgeError>;
    fn kv_list_keys(&self, namespace: &str, prefix: &str) -> Result<Vec<String>, BridgeError>;
    fn kv_bytes_used(&self, namespace: &str) -> Result<u64, BridgeError>;

    fn config_get(&self, plugin_id: &str) -> Result<Option<String>, BridgeError>;
    fn config_set(&self, plugin_id: &str, config_json: &str) -> Result<(), BridgeError>;

    fn secret_get(&self, namespace: &str, key: &str) -> Result<Option<String>, BridgeError>;
    fn secret_set(&self, namespace: &str, key: &str, value: &str) -> Result<(), BridgeError>;
    fn secret_delete(&self, namespace: &str, key: &str) -> Result<(), BridgeError>;
}

pub type RestDone = Box<dyn FnOnce(Result<RestResponse, BridgeError>) + Send>;

pub trait RestDispatcher: Send + Sync {
    fn dispatch_rest(&self, plugin_id: &str, request: RestRequest) -> Result<RestResponse, BridgeError>;

    fn dispatch_rest_async(&self, plugin_id: &str, request: RestRequest, done: RestDone) {
        done(self.dispatch_rest(plugin_id, request));
    }
}

pub trait ActionKeybindRegistry: Send + Sync {
    fn register_keybind(&self, keybind: KeybindDef) -> Result<(), BridgeError>;
    fn unregister_plugin_keybinds(&self, plugin_id: &str) -> Result<(), BridgeError>;
    fn register_command(&self, command: CommandDef) -> Result<(), BridgeError>;
    fn unregister_plugin_commands(&self, plugin_id: &str) -> Result<(), BridgeError>;
    fn list_commands(&self) -> Vec<CommandDef>;
}

pub trait MessageBox: Send + Sync {
    fn move_reply(&self, reply: ReplyMove) -> Result<(), BridgeError>;

    fn can_delete_on_click(&self) -> bool {
        false
    }

    fn delete_on_click(&self, _plugin_id: &str, _key: Option<DeleteKey>) -> Result<(), BridgeError> {
        Ok(())
    }
}

pub trait SyntheticGatewayInjector: Send + Sync {
    fn enqueue_synthetic_dispatch(&self, request: SyntheticReplayRequest) -> Result<(), BridgeError>;
}

pub trait PluginNotifier: Send + Sync {
    fn log_plugin(&self, plugin_id: &str, level: &str, message: &str);
    fn show_notice(&self, notice: NoticeRequest);
}

pub trait HostBridge:
    ShadowStoreReader
    + MetaStore
    + SlotCommitSink
    + StylesheetRegistry
    + StorageProvider
    + RestDispatcher
    + ActionKeybindRegistry
    + MessageBox
    + AccountActions
    + Expressions
    + RowDecorator
    + LoadedMessages
    + MediaControl
    + PresenceFeed
    + VoiceVolume
    + SyntheticGatewayInjector
    + PluginNotifier
    + Send
    + Sync
{
}

impl<T> HostBridge for T where
    T: ShadowStoreReader
        + MetaStore
        + SlotCommitSink
        + StylesheetRegistry
        + StorageProvider
        + RestDispatcher
        + ActionKeybindRegistry
        + MessageBox
        + AccountActions
        + Expressions
        + RowDecorator
        + LoadedMessages
        + MediaControl
        + PresenceFeed
        + VoiceVolume
        + SyntheticGatewayInjector
        + PluginNotifier
        + Send
        + Sync
{
}
