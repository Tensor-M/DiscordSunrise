//! The Sunrise page in Discord's settings: its data, its state and what its controls do.
//! `page` builds what it looks like, `settings_shell` puts it into Discord's settings.

use parking_lot::{Mutex, RwLock};
use rustc_hash::FxHashSet;
use std::os::windows::process::CommandExt;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Once, OnceLock};
use sunrise_abi::{HandlerId, ModalSpec};

use crate::animations::global_motion_engine;
use crate::interaction::{
    ControlValue, clear_retained_targets_for_surface, forget_pending_values,
    forget_settings_page_elements, set_focused_input_key,
    set_open_select_overlay, set_pending_value, shown_bool,
};
use crate::picker::copy_text_to_windows_clipboard;
use crate::redraw::{RedrawSurface, redraw_surface};

mod page;

pub use crate::settings_shell::*;
pub use page::build_settings_page;
pub(crate) use page::{is_outside_pane, pane_anchor_id};

const CREATE_NO_WINDOW_FLAG: u32 = 0x0800_0000;
const TWO_COLUMNS_FROM_PX: f32 = 660.0;
const THREE_COLUMNS_FROM_PX: f32 = 1220.0;
const GRID_HYSTERESIS_PX: f32 = 24.0;
const DEFAULT_GRID_COLUMNS: usize = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SunriseSettingsTab {
    #[default]
    Plugins,
    Marketplace,
    Themes,
    Settings,
}

impl SunriseSettingsTab {
    pub fn index(self) -> usize {
        match self {
            Self::Plugins => 0,
            Self::Marketplace => 1,
            Self::Themes => 2,
            Self::Settings => 3,
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "plugins" => Some(Self::Plugins),
            "marketplace" | "market" => Some(Self::Marketplace),
            "themes" => Some(Self::Themes),
            "settings" => Some(Self::Settings),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Plugins => "plugins",
            Self::Marketplace => "marketplace",
            Self::Themes => "themes",
            Self::Settings => "settings",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PluginFilterMode {
    #[default]
    All,
    Enabled,
    Disabled,
}

impl PluginFilterMode {
    pub const ALL: [Self; 3] = [Self::All, Self::Enabled, Self::Disabled];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Enabled => "enabled",
            Self::Disabled => "disabled",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|m| m.as_str() == name)
    }

    pub fn cycle(self) -> Self {
        match self {
            Self::All => Self::Enabled,
            Self::Enabled => Self::Disabled,
            Self::Disabled => Self::All,
        }
    }

    pub fn label(self, marketplace: bool) -> &'static str {
        match (self, marketplace) {
            (Self::All, _) => "Show All",
            (Self::Enabled, false) => "Enabled",
            (Self::Disabled, false) => "Disabled",
            (Self::Enabled, true) => "Installed",
            (Self::Disabled, true) => "Available",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PluginCategoryFilter {
    #[default]
    All,
    Enabled,
    Privacy,
    Utility,
    Chat,
    Appearance,
}

impl PluginCategoryFilter {
    pub const ALL: [Self; 6] = [
        Self::All,
        Self::Enabled,
        Self::Privacy,
        Self::Utility,
        Self::Chat,
        Self::Appearance,
    ];

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.as_str() == name)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Enabled => "enabled",
            Self::Privacy => "privacy",
            Self::Utility => "utility",
            Self::Chat => "chat",
            Self::Appearance => "appearance",
        }
    }

    pub fn label(self, marketplace: bool) -> &'static str {
        match (self, marketplace) {
            (Self::All, _) => "All",
            (Self::Enabled, false) => "Enabled",
            (Self::Enabled, true) => "Installed",
            (Self::Privacy, _) => "Privacy",
            (Self::Utility, _) => "Utility",
            (Self::Chat, _) => "Chat",
            (Self::Appearance, _) => "Appearance",
        }
    }

    pub fn matches_category(self, category: &str, active_or_installed: bool) -> bool {
        match self {
            Self::All => true,
            Self::Enabled => active_or_installed,
            Self::Privacy => category.eq_ignore_ascii_case("privacy"),
            Self::Utility => category.eq_ignore_ascii_case("utility"),
            Self::Chat => category.eq_ignore_ascii_case("chat"),
            Self::Appearance => category.eq_ignore_ascii_case("appearance"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MarketplaceReportReason {
    #[default]
    MalwareSuspicious,
    BrokenCrashes,
    CopyrightImpersonation,
    SpamAbuse,
}

impl MarketplaceReportReason {
    pub fn code(self) -> &'static str {
        match self {
            Self::MalwareSuspicious => "malware_suspicious",
            Self::BrokenCrashes => "broken_crashes",
            Self::CopyrightImpersonation => "copyright_impersonation",
            Self::SpamAbuse => "spam_abuse",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::MalwareSuspicious => "Malware / Suspicious",
            Self::BrokenCrashes => "Broken / Crashes",
            Self::CopyrightImpersonation => "Copyright / Impersonation",
            Self::SpamAbuse => "Spam / Abuse",
        }
    }

    pub const ALL: [Self; 4] = [
        Self::MalwareSuspicious,
        Self::BrokenCrashes,
        Self::CopyrightImpersonation,
        Self::SpamAbuse,
    ];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditListingField {
    Description,
    DiscordInvite,
    Readme,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NativeSettingsAction {
    TogglePlugin { plugin_id: String, next_enabled: bool },
    TogglePluginSetting { plugin_id: String, key: String, next_value: bool },
    UpdatePluginSetting { plugin_id: String, key: String, value_json: String },
    /// Presses a button among a plugin's settings.
    RunPluginAction { plugin_id: String, key: String },
    ResetPluginSettings { plugin_id: String },
    ToggleTheme { theme_id: String, next_enabled: bool },
    ToggleTelemetryShield { next_enabled: bool },
    InstallMarketplacePlugin { plugin_id: String },
    UninstallMarketplacePlugin { plugin_id: String },
    RefreshMarketplace,
    SubmitMarketplaceReport { plugin_id: String, reason: String, details: String },
    UpdateOwnedMarketplaceListing {
        plugin_id: String,
        description: String,
        discord_server: Option<String>,
        readme_markdown: String,
    },
    CloseCustomModal { plugin_id: String, modal_id: String, on_close: Option<HandlerId> },
    OpenSafeModeDrawer,
    StartElementPicker,
    OpenRuntimeConsole,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct NativePluginSettingItem {
    pub key: String,
    pub label: String,
    pub description: String,
    pub bool_value: Option<bool>,
    pub text_value: String,
    pub select_options: Vec<(String, String)>,
    pub selected_value: String,
    /// Value, minimum, maximum and step.
    pub slider: Option<(f32, f32, f32, f32)>,
    /// A number typed into a text field, for settings without limits.
    pub numeric: bool,
    /// Has no value, only something to do.
    pub is_action: bool,
    /// Shown as dots.
    pub is_secret: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct NativePluginRow {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub category: String,
    pub enabled: bool,
    pub settings: Vec<NativePluginSettingItem>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NativeAuthorBadge {
    pub name: String,
    pub role: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NativeMarketplaceEntry {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub readme_markdown: String,
    pub category: String,
    pub authors: Vec<NativeAuthorBadge>,
    pub discord_server: Option<String>,
    pub permissions: Vec<String>,
    pub sha256: String,
    pub verified_signature: bool,
    pub installed: bool,
    pub owned_by_user: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NativeThemeRow {
    pub id: String,
    pub name: String,
    pub description: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct NativeSettingsPageSnapshot {
    pub build_version: String,
    pub telemetry_shield_enabled: bool,
    pub blocked_telemetry_count: u64,
    pub quarantined_count: usize,
    pub plugins: Vec<NativePluginRow>,
    pub marketplace: Vec<NativeMarketplaceEntry>,
    pub themes: Vec<NativeThemeRow>,
    pub marketplace_registry_url: String,
    pub marketplace_status: String,
}

impl NativeSettingsPageSnapshot {
    /// None if the plugin is not installed.
    fn is_plugin_enabled(&self, plugin_id: &str) -> Option<bool> {
        match self.plugins.iter().find(|p| p.id == plugin_id) {
            Some(plugin) => Some(plugin.enabled),
            None => self.installed_package(plugin_id).map(|_| true),
        }
    }

    fn installed_package(&self, plugin_id: &str) -> Option<&NativeMarketplaceEntry> {
        self.package(plugin_id).filter(|m| m.installed)
    }

    fn package(&self, plugin_id: &str) -> Option<&NativeMarketplaceEntry> {
        self.marketplace.iter().find(|m| m.id == plugin_id)
    }

    /// The setting that `{plugin}__{setting}` stands for. Plugin ids and setting keys can have
    /// `__` in them too, so only known ones say where to cut.
    fn setting<'a>(
        &'a self,
        compound: &'a str,
    ) -> Option<(&'a NativePluginRow, &'a NativePluginSettingItem)> {
        self.setting_with_rest(compound)
            .find(|(_, _, rest)| rest.is_empty())
            .map(|(plugin, item, _)| (plugin, item))
    }

    /// Every setting `text` can start with, and what comes after it.
    fn setting_with_rest<'a>(
        &'a self,
        text: &'a str,
    ) -> impl Iterator<Item = (&'a NativePluginRow, &'a NativePluginSettingItem, &'a str)> {
        self.plugins.iter().flat_map(move |plugin| {
            let keys = text
                .strip_prefix(plugin.id.as_str())
                .and_then(|rest| rest.strip_prefix("__"));
            plugin.settings.iter().filter_map(move |item| {
                let rest = keys?.strip_prefix(item.key.as_str())?;
                Some((plugin, item, rest))
            })
        })
    }

    /// The plugin, setting and value that `{plugin}__{setting}__{value}` stands for.
    fn setting_option(&self, text: &str) -> Option<(String, String, String)> {
        self.setting_with_rest(text).find_map(|(plugin, item, rest)| {
            let value = rest.strip_prefix("__")?;
            item.select_options
                .iter()
                .any(|(v, _)| v == value)
                .then(|| (plugin.id.clone(), item.key.clone(), value.to_owned()))
        })
    }
}

#[derive(Clone, Default)]
struct SettingsUiState {
    active_tab: SunriseSettingsTab,
    search_query: String,
    search_focused: bool,
    filter_mode: PluginFilterMode,
    filter_dropdown_open: bool,
    category_filter: PluginCategoryFilter,
    active_plugin_modal_id: Option<String>,
    /// `{plugin}__{setting}` of the select list that is open in the plugin's settings.
    modal_open_select_key: Option<String>,
    active_custom_modal: Option<ModalSpec>,
    selected_marketplace_id: Option<String>,
    open_overflow_menu_id: Option<String>,
    report_modal_plugin_id: Option<String>,
    report_reason: MarketplaceReportReason,
    edit_modal_plugin_id: Option<String>,
    edit_field_focus: Option<EditListingField>,
    edit_description: String,
    edit_discord_invite: String,
    edit_readme: String,
    edit_error: Option<String>,
    submit_guide_open: bool,
    error_banner: Option<String>,
    last_copied_manifest: Option<String>,
    /// Packages whose install animation must not show because they are being removed.
    suppressed_installs: FxHashSet<String>,
}

impl SettingsUiState {
    fn is_text_input_focused(&self) -> bool {
        self.search_focused
            || (self.edit_modal_plugin_id.is_some() && self.edit_field_focus.is_some())
    }

    /// The text being typed into, and how many bytes it may hold.
    fn focused_text(&mut self) -> Option<(&mut String, usize)> {
        if self.edit_modal_plugin_id.is_none() {
            return self.search_focused.then_some((&mut self.search_query, 96));
        }
        Some(match self.edit_field_focus? {
            EditListingField::Description => (&mut self.edit_description, 240),
            EditListingField::DiscordInvite => (&mut self.edit_discord_invite, 128),
            EditListingField::Readme => (&mut self.edit_readme, 4096),
        })
    }

    fn clear_text_focus(&mut self) -> bool {
        let had_focus = self.search_focused || self.edit_field_focus.is_some();
        self.search_focused = false;
        self.edit_field_focus = None;
        had_focus
    }

    fn close_menus(&mut self) -> bool {
        let had_menu = self.filter_dropdown_open
            || self.open_overflow_menu_id.is_some()
            || self.modal_open_select_key.is_some();
        self.filter_dropdown_open = false;
        self.open_overflow_menu_id = None;
        self.modal_open_select_key = None;
        had_menu
    }

    /// Closes every dialog of the page itself. Returns whether one was open.
    fn close_dialogs(&mut self) -> bool {
        let had_dialog = self.active_plugin_modal_id.is_some()
            || self.report_modal_plugin_id.is_some()
            || self.edit_modal_plugin_id.is_some();
        self.active_plugin_modal_id = None;
        self.report_modal_plugin_id = None;
        self.edit_modal_plugin_id = None;
        self.edit_field_focus = None;
        self.edit_error = None;
        had_dialog
    }

    fn reset_overlays(&mut self) {
        self.close_menus();
        self.close_dialogs();
        self.clear_text_focus();
    }
}

type ActionCallback = Arc<dyn Fn(NativeSettingsAction) + Send + Sync>;

static CALLBACKS_INIT: Once = Once::new();
static PAGE_SNAPSHOT: OnceLock<RwLock<NativeSettingsPageSnapshot>> = OnceLock::new();
static ACTION_CALLBACK: Mutex<Option<ActionCallback>> = Mutex::new(None);
static SETTINGS_UI_STATE: OnceLock<Mutex<SettingsUiState>> = OnceLock::new();
static SETTINGS_TEXT_INPUT_FOCUSED: AtomicBool = AtomicBool::new(false);
static NATIVE_ACTION_CLICKS: AtomicU64 = AtomicU64::new(0);
static GRID_COLUMNS: AtomicUsize = AtomicUsize::new(DEFAULT_GRID_COLUMNS);

fn snapshot_store() -> &'static RwLock<NativeSettingsPageSnapshot> {
    PAGE_SNAPSHOT.get_or_init(|| RwLock::new(NativeSettingsPageSnapshot::default()))
}

fn ui_state() -> &'static Mutex<SettingsUiState> {
    SETTINGS_UI_STATE.get_or_init(|| Mutex::new(SettingsUiState::default()))
}

fn update_state<R>(change: impl FnOnce(&mut SettingsUiState) -> R) -> R {
    let mut st = ui_state().lock();
    let out = change(&mut st);
    SETTINGS_TEXT_INPUT_FOCUSED.store(st.is_text_input_focused(), Ordering::Release);
    out
}

/// For changes within the page. A different tab or dialog refreshes the whole window instead,
/// because the page's height changes with it.
fn redraw_page() {
    redraw_surface(RedrawSurface::SettingsPage);
}

fn ensure_shell_callbacks() {
    CALLBACKS_INIT.call_once(|| {
        crate::settings_shell::register_settings_page_callbacks(
            page::render_native_page_into_div,
            || {
                let closed_modal = update_state(|st| {
                    st.reset_overlays();
                    st.selected_marketplace_id = None;
                    st.error_banner = None;
                    st.last_copied_manifest = None;
                    st.active_custom_modal.take()
                });
                set_focused_input_key(None);
                page::forget_motion();
                forget_settings_page_elements();
                notify_custom_modal_closed(closed_modal);
            },
        );
    });
}

pub fn activate_sunrise_settings_page() -> bool {
    ensure_shell_callbacks();
    crate::settings_shell::activate_sunrise_settings_page()
}

pub fn register_native_settings_action_callback(
    cb: impl Fn(NativeSettingsAction) + Send + Sync + 'static,
) {
    ensure_shell_callbacks();
    *ACTION_CALLBACK.lock() = Some(Arc::new(cb));
}

/// The callback can lead back here, so it never runs under the lock.
fn emit_native_settings_action(act: NativeSettingsAction) {
    NATIVE_ACTION_CLICKS.fetch_add(1, Ordering::Relaxed);
    let callback = ACTION_CALLBACK.lock().clone();
    if let Some(callback) = callback {
        callback(act);
    }
}

fn notify_custom_modal_closed(closed: Option<ModalSpec>) {
    if let Some(spec) = closed {
        emit_native_settings_action(NativeSettingsAction::CloseCustomModal {
            plugin_id: spec.plugin_id,
            modal_id: spec.modal_id,
            on_close: spec.on_close,
        });
    }
}

pub fn native_settings_action_clicks() -> u64 {
    NATIVE_ACTION_CLICKS.load(Ordering::Relaxed)
}

pub fn responsive_grid_columns(pane_width: f32) -> usize {
    if pane_width < TWO_COLUMNS_FROM_PX {
        1
    } else if pane_width < THREE_COLUMNS_FROM_PX {
        2
    } else {
        3
    }
}

pub fn current_settings_grid_columns() -> usize {
    GRID_COLUMNS.load(Ordering::Acquire)
}

pub fn record_live_settings_pane_width(width: f32) {
    if !width.is_finite() || !(240.0..=16384.0).contains(&width) {
        return;
    }
    let shown = current_settings_grid_columns();
    // A pane right at a limit must not flip back and forth when a scroll bar comes and goes.
    let settled = responsive_grid_columns(width - GRID_HYSTERESIS_PX)
        ..=responsive_grid_columns(width + GRID_HYSTERESIS_PX);
    if settled.contains(&shown) {
        return;
    }
    GRID_COLUMNS.store(responsive_grid_columns(width), Ordering::Release);
    invalidate_phoenix_window();
}

pub fn validate_discord_invite_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 128 {
        return None;
    }
    if trimmed
        .bytes()
        .any(|b| b <= 0x20 || b >= 0x7F || matches!(b, b'?' | b'#' | b'\\' | b'@'))
    {
        return None;
    }
    let code = trimmed
        .strip_prefix("https://discord.gg/")
        .or_else(|| trimmed.strip_prefix("https://discord.com/invite/"))
        .or_else(|| trimmed.strip_prefix("https://www.discord.com/invite/"))?;
    let code = code.trim_end_matches('/');
    if code.is_empty() || code.len() > 64 || code.contains('/') || code.contains("..") {
        return None;
    }
    if !code
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return None;
    }
    Some(format!("https://discord.gg/{code}"))
}

fn is_background_mode() -> bool {
    std::env::var("SUNRISE_BACKGROUND")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
}

fn open_validated_discord_invite(raw_url: &str) -> bool {
    let Some(safe_url) = validate_discord_invite_url(raw_url) else {
        return false;
    };
    if is_background_mode() {
        return true;
    }
    std::process::Command::new("rundll32.exe")
        .args(["url.dll,FileProtocolHandler", &safe_url])
        .creation_flags(CREATE_NO_WINDOW_FLAG)
        .spawn()
        .is_ok()
}

pub fn update_native_settings_snapshot(snapshot: NativeSettingsPageSnapshot) {
    ensure_shell_callbacks();
    let suppressed = update_state(|st| {
        let suppressed = st.suppressed_installs.clone();
        for m in snapshot.marketplace.iter().filter(|m| !m.installed) {
            st.suppressed_installs.remove(&m.id);
        }
        suppressed
    });
    {
        let mut engine = global_motion_engine().lock();
        for m in &snapshot.marketplace {
            if m.installed && !suppressed.contains(&m.id) {
                engine.mark_install_completed(&m.id);
            }
        }
    }
    let has_changed = {
        let mut shown = snapshot_store().write();
        // The page does not show this count, and it goes up all the time.
        shown.blocked_telemetry_count = snapshot.blocked_telemetry_count;
        let has_changed = *shown != snapshot;
        *shown = snapshot;
        has_changed
    };
    if has_changed && crate::settings_shell::is_sunrise_settings_page_active() {
        invalidate_phoenix_window();
    }
}

pub fn is_settings_animation_active() -> bool {
    global_motion_engine().lock().has_active_tracks()
}

/// Moves the page's animations on by hand. Rendering does this by itself.
pub fn tick_settings_animations_dt(dt_secs: f32) -> bool {
    global_motion_engine().lock().step_dt(dt_secs)
}

pub fn is_settings_text_input_focused() -> bool {
    crate::settings_shell::is_sunrise_settings_page_active()
        && SETTINGS_TEXT_INPUT_FOCUSED.load(Ordering::Relaxed)
}

/// Text fields whose text is kept here and not in the interaction store.
pub fn is_settings_text_field(element_id: &str) -> bool {
    element_id == "sunrise-search-input" || edit_field_from_id(element_id).is_some()
}

fn edit_field_from_id(element_id: &str) -> Option<EditListingField> {
    match element_id {
        "sunrise-market-edit-field-desc" => Some(EditListingField::Description),
        "sunrise-market-edit-field-discord" => Some(EditListingField::DiscordInvite),
        "sunrise-market-edit-field-readme" => Some(EditListingField::Readme),
        _ => None,
    }
}

pub fn active_settings_tab() -> SunriseSettingsTab {
    ui_state().lock().active_tab
}

pub fn set_active_settings_tab(tab: SunriseSettingsTab) {
    ensure_shell_callbacks();
    update_state(|st| {
        st.active_tab = tab;
        st.reset_overlays();
        st.error_banner = None;
        st.last_copied_manifest = None;
        st.category_filter = PluginCategoryFilter::All;
        st.filter_mode = PluginFilterMode::All;
        st.selected_marketplace_id = None;
        st.submit_guide_open = false;
    });
    set_focused_input_key(None);
    invalidate_phoenix_window();
}

pub fn is_filter_dropdown_open() -> bool {
    ui_state().lock().filter_dropdown_open
}

pub fn set_filter_dropdown_open(open: bool) {
    ensure_shell_callbacks();
    update_state(|st| {
        st.close_menus();
        st.clear_text_focus();
        st.filter_dropdown_open = open;
    });
    set_focused_input_key(None);
    redraw_page();
}

pub fn active_filter_mode() -> PluginFilterMode {
    ui_state().lock().filter_mode
}

pub fn active_plugin_settings_modal_id() -> Option<String> {
    ui_state().lock().active_plugin_modal_id.clone()
}

pub fn open_plugin_settings_modal(plugin_id: &str) -> bool {
    ensure_shell_callbacks();
    if snapshot_store().read().is_plugin_enabled(plugin_id).is_none() {
        return false;
    }
    let replaced = update_state(|st| {
        st.reset_overlays();
        st.active_plugin_modal_id = Some(plugin_id.to_owned());
        st.active_custom_modal.take()
    });
    set_focused_input_key(None);
    notify_custom_modal_closed(replaced);
    invalidate_phoenix_window();
    true
}

pub fn open_select_id() -> Option<String> {
    let st = ui_state().lock();
    st.modal_open_select_key
        .clone()
        .or_else(|| st.filter_dropdown_open.then(|| "filter-mode".to_owned()))
}

pub fn active_modal_id() -> Option<String> {
    let st = ui_state().lock();
    if let Some(pid) = &st.active_plugin_modal_id {
        return Some(format!("plugin-settings:{pid}"));
    }
    if let Some(spec) = &st.active_custom_modal {
        return Some(spec.modal_id.clone());
    }
    if let Some(pid) = &st.report_modal_plugin_id {
        return Some(format!("report:{pid}"));
    }
    st.edit_modal_plugin_id
        .as_ref()
        .map(|pid| format!("edit:{pid}"))
}

pub fn open_custom_modal(spec: ModalSpec) {
    ensure_shell_callbacks();
    let (is_update, replaced) = update_state(|st| {
        st.reset_overlays();
        let is_update = st
            .active_custom_modal
            .as_ref()
            .is_some_and(|cur| cur.plugin_id == spec.plugin_id && cur.modal_id == spec.modal_id);
        let replaced = st.active_custom_modal.replace(spec).filter(|_| !is_update);
        (is_update, replaced)
    });
    if !is_update {
        // Typing must not go on into a field that the dialog now covers.
        set_focused_input_key(None);
    }
    notify_custom_modal_closed(replaced);
    invalidate_phoenix_window();
}

pub fn close_custom_modal(plugin_id: Option<&str>, modal_id: Option<&str>) -> bool {
    ensure_shell_callbacks();
    let closed = update_state(|st| {
        let is_meant = st.active_custom_modal.as_ref().is_some_and(|cur| {
            plugin_id.is_none_or(|p| cur.plugin_id == p)
                && modal_id.is_none_or(|m| cur.modal_id == m)
        });
        if is_meant {
            st.active_custom_modal.take()
        } else {
            None
        }
    });
    if closed.is_none() {
        return false;
    }
    set_focused_input_key(None);
    notify_custom_modal_closed(closed);
    invalidate_phoenix_window();
    true
}

pub fn clear_plugin_modals(plugin_id: &str) -> bool {
    close_custom_modal(Some(plugin_id), None)
}

pub fn active_custom_modal_id() -> Option<String> {
    ui_state()
        .lock()
        .active_custom_modal
        .as_ref()
        .map(|m| m.modal_id.clone())
}

pub fn close_active_modal() -> bool {
    ensure_shell_callbacks();
    let (had_dialog, custom) = update_state(|st| {
        st.modal_open_select_key = None;
        (st.close_dialogs(), st.active_custom_modal.take())
    });
    if !had_dialog && custom.is_none() {
        return false;
    }
    set_focused_input_key(None);
    notify_custom_modal_closed(custom);
    invalidate_phoenix_window();
    true
}

pub fn dismiss_active_settings_overlay_on_escape() -> bool {
    if !crate::settings_shell::is_sunrise_settings_page_active() {
        return false;
    }
    if update_state(SettingsUiState::close_menus) {
        redraw_page();
        return true;
    }
    if close_active_modal() {
        return true;
    }
    if ui_state().lock().selected_marketplace_id.is_some() {
        close_marketplace_detail();
        return true;
    }
    false
}

pub fn marketplace_install_progress(plugin_id: &str) -> Option<f32> {
    if ui_state().lock().suppressed_installs.contains(plugin_id) {
        return None;
    }
    global_motion_engine().lock().install_progress(plugin_id)
}

pub fn set_settings_error_banner(error: Option<String>) {
    ensure_shell_callbacks();
    if error.is_some() {
        global_motion_engine().lock().cancel_all_installs();
    }
    update_state(|st| st.error_banner = error);
    invalidate_phoenix_window();
}

pub fn settings_search_query() -> String {
    ui_state().lock().search_query.clone()
}

pub fn set_settings_search_query(query: impl Into<String>) {
    ensure_shell_callbacks();
    update_state(|st| st.search_query = query.into());
    invalidate_phoenix_window();
}

pub fn selected_marketplace_detail_id() -> Option<String> {
    ui_state().lock().selected_marketplace_id.clone()
}

pub fn open_marketplace_detail(plugin_id: &str) -> bool {
    ensure_shell_callbacks();
    if snapshot_store().read().package(plugin_id).is_none() {
        return false;
    }
    show_marketplace_page(Some(plugin_id));
    true
}

pub fn close_marketplace_detail() {
    ensure_shell_callbacks();
    show_marketplace_page(None);
}

fn show_marketplace_page(plugin_id: Option<&str>) {
    update_state(|st| {
        st.reset_overlays();
        st.selected_marketplace_id = plugin_id.map(str::to_owned);
        st.last_copied_manifest = None;
        if plugin_id.is_some() {
            st.active_tab = SunriseSettingsTab::Marketplace;
        }
    });
    set_focused_input_key(None);
    invalidate_phoenix_window();
}

pub fn last_copied_manifest_summary() -> Option<String> {
    ui_state().lock().last_copied_manifest.clone()
}

pub fn reset_settings_ui_state_for_tests() {
    ensure_shell_callbacks();
    global_motion_engine().lock().reset();
    page::forget_motion();
    update_state(|st| *st = SettingsUiState::default());
    GRID_COLUMNS.store(DEFAULT_GRID_COLUMNS, Ordering::Release);
    set_focused_input_key(None);
    set_open_select_overlay(None);
    forget_pending_values();
    clear_retained_targets_for_surface("sunrise-");
    crate::prepaint::clear_settings_hitboxes();
}

pub fn clear_settings_focus_on_outside_click() {
    if !crate::settings_shell::is_sunrise_settings_page_active() {
        return;
    }
    if update_state(SettingsUiState::clear_text_focus) {
        redraw_page();
    }
}

pub fn handle_settings_text_char(codepoint: u32) -> bool {
    if !is_settings_text_input_focused() {
        return false;
    }
    let Some(ch) = char::from_u32(codepoint) else {
        return false;
    };
    if ch.is_control() {
        return true;
    }
    let typed = update_state(|st| {
        let is_invite = st.edit_field_focus == Some(EditListingField::DiscordInvite);
        let Some((text, max_len)) = st.focused_text() else {
            return false;
        };
        if text.len() + ch.len_utf8() <= max_len && !(is_invite && ch.is_whitespace()) {
            text.push(ch);
        }
        st.edit_error = None;
        true
    });
    if typed {
        redraw_page();
    }
    typed
}

pub fn handle_settings_text_key_down(vk: u32) -> bool {
    if !is_settings_text_input_focused() {
        return false;
    }
    const VK_BACK_U32: u32 = 0x08;
    const VK_TAB_U32: u32 = 0x09;
    const VK_RETURN_U32: u32 = 0x0D;
    const VK_ESCAPE_U32: u32 = 0x1B;

    let handled = update_state(|st| {
        let field = st.edit_field_focus;
        let Some((text, max_len)) = st.focused_text() else {
            return false;
        };
        match vk {
            VK_BACK_U32 => {
                text.pop();
            }
            VK_ESCAPE_U32 if field.is_none() && !text.is_empty() => text.clear(),
            VK_ESCAPE_U32 => {
                st.clear_text_focus();
            }
            VK_RETURN_U32 if field == Some(EditListingField::Readme) => {
                if text.len() < max_len {
                    text.push('\n');
                }
            }
            VK_RETURN_U32 => {
                st.clear_text_focus();
            }
            VK_TAB_U32 => {
                st.edit_field_focus = field.map(|f| match f {
                    EditListingField::Description => EditListingField::DiscordInvite,
                    EditListingField::DiscordInvite => EditListingField::Readme,
                    EditListingField::Readme => EditListingField::Description,
                });
            }
            _ => return false,
        }
        true
    });
    if handled {
        redraw_page();
    }
    handled
}

fn format_number_json(v: f32) -> String {
    if (v - v.round()).abs() < 1e-4 {
        format!("{}", v.round() as i64)
    } else {
        format!("{v:.3}")
    }
}

fn emit_setting_value(plugin_id: &str, key: &str, value_json: String) {
    emit_native_settings_action(NativeSettingsAction::UpdatePluginSetting {
        plugin_id: plugin_id.to_owned(),
        key: key.to_owned(),
        value_json,
    });
    redraw_page();
}

/// Runs what the page element with this id does. The page gives its elements ids and leaves the
/// rest to this, so a click, a test and the QA pipe all take the same path.
pub fn dispatch_native_settings_hit(element_id: &str) -> bool {
    ensure_shell_callbacks();
    if !element_id.starts_with("sunrise-") {
        return false;
    }
    dispatch_view_control(element_id)
        || dispatch_dialog_control(element_id)
        || dispatch_plugin_control(element_id)
        || dispatch_package_control(element_id)
        || crate::interaction::dispatch_registered_target(element_id, None)
}

/// Tabs, search, filters and the tools on the settings tab.
fn dispatch_view_control(element_id: &str) -> bool {
    if let Some(tab) = element_id
        .strip_prefix("sunrise-tab-")
        .and_then(SunriseSettingsTab::from_name)
    {
        set_active_settings_tab(tab);
        return true;
    }
    if let Some(category) = element_id
        .strip_prefix("sunrise-cat-")
        .and_then(PluginCategoryFilter::from_name)
    {
        update_state(|st| {
            st.category_filter = category;
            st.clear_text_focus();
        });
        invalidate_phoenix_window();
        return true;
    }
    if let Some(mode) = element_id
        .strip_prefix("sunrise-dropdown-item-")
        .and_then(PluginFilterMode::from_name)
    {
        update_state(|st| {
            st.filter_mode = mode;
            st.close_menus();
        });
        invalidate_phoenix_window();
        return true;
    }
    match element_id {
        "sunrise-search-input" | "sunrise-search-clear" => {
            set_focused_input_key(None);
            update_state(|st| {
                st.close_menus();
                st.search_focused = true;
                st.edit_field_focus = None;
                if element_id == "sunrise-search-clear" {
                    st.search_query.clear();
                }
            });
            redraw_page();
        }
        "sunrise-filter-dropdown-trigger" | "sunrise-filter-mode" => {
            set_filter_dropdown_open(!is_filter_dropdown_open());
        }
        "sunrise-dropdown-scrim" => {
            update_state(SettingsUiState::close_menus);
            redraw_page();
        }
        "sunrise-error-dismiss" => {
            update_state(|st| st.error_banner = None);
            redraw_page();
        }
        "sunrise-quickcss-drawer" => {
            emit_native_settings_action(NativeSettingsAction::OpenSafeModeDrawer);
        }
        "sunrise-element-picker" => {
            emit_native_settings_action(NativeSettingsAction::StartElementPicker);
        }
        "sunrise-runtime-console" => {
            emit_native_settings_action(NativeSettingsAction::OpenRuntimeConsole);
        }
        _ => return false,
    }
    true
}

fn dispatch_dialog_control(element_id: &str) -> bool {
    if let Some(field) = edit_field_from_id(element_id) {
        set_focused_input_key(None);
        update_state(|st| {
            st.edit_field_focus = Some(field);
            st.search_focused = false;
        });
        redraw_page();
        return true;
    }
    if let Some(reason) = element_id
        .strip_prefix("sunrise-market-report-reason-")
        .and_then(|code| {
            MarketplaceReportReason::ALL
                .into_iter()
                .find(|r| r.code() == code)
        })
    {
        update_state(|st| st.report_reason = reason);
        redraw_page();
        return true;
    }
    match element_id {
        "sunrise-modal-scrim"
        | "sunrise-modal-close"
        | "sunrise-modal-done"
        | "sunrise-market-report-cancel"
        | "sunrise-market-edit-cancel" => close_active_modal(),
        "sunrise-modal-card" => {
            if update_state(SettingsUiState::close_menus) {
                redraw_page();
            }
            true
        }
        "sunrise-market-report-submit" => {
            submit_report();
            true
        }
        "sunrise-market-edit-save" => {
            save_edited_listing();
            true
        }
        _ => false,
    }
}

fn submit_report() {
    let Some((plugin_id, reason)) = update_state(|st| {
        st.error_banner = None;
        let plugin_id = st.report_modal_plugin_id.take()?;
        Some((plugin_id, st.report_reason))
    }) else {
        return;
    };
    emit_native_settings_action(NativeSettingsAction::SubmitMarketplaceReport {
        plugin_id,
        reason: reason.code().to_owned(),
        details: "Submitted from Sunrise Marketplace UI".to_owned(),
    });
    invalidate_phoenix_window();
}

fn save_edited_listing() {
    let listing = update_state(|st| {
        let plugin_id = st.edit_modal_plugin_id.clone()?;
        let invite = st.edit_discord_invite.trim();
        let discord_server = validate_discord_invite_url(invite);
        if discord_server.is_none() && !invite.is_empty() {
            st.edit_error = Some(
                "Use an invite link like https://discord.gg/code or https://discord.com/invite/code."
                    .to_owned(),
            );
            return None;
        }
        st.close_dialogs();
        st.error_banner = None;
        Some(NativeSettingsAction::UpdateOwnedMarketplaceListing {
            plugin_id,
            description: st.edit_description.clone(),
            discord_server,
            readme_markdown: st.edit_readme.clone(),
        })
    });
    if let Some(listing) = listing {
        emit_native_settings_action(listing);
    }
    invalidate_phoenix_window();
}

/// Switches of plugins and themes, and the controls inside a plugin's settings.
fn dispatch_plugin_control(element_id: &str) -> bool {
    if let Some(pid) = element_id
        .strip_prefix("sunrise-plugin-gear-")
        .or_else(|| element_id.strip_prefix("sunrise-market-gear-"))
    {
        return open_plugin_settings_modal(pid);
    }
    if let Some(pid) = element_id.strip_prefix("sunrise-plugin-toggle-") {
        let reported = snapshot_store().read().is_plugin_enabled(pid);
        return toggle(element_id, reported, |next_enabled| {
            NativeSettingsAction::TogglePlugin {
                plugin_id: pid.to_owned(),
                next_enabled,
            }
        });
    }
    if let Some(tid) = element_id.strip_prefix("sunrise-theme-toggle-") {
        let reported = snapshot_store()
            .read()
            .themes
            .iter()
            .find(|t| t.id == tid)
            .map(|t| t.enabled);
        return toggle(element_id, reported, |next_enabled| {
            NativeSettingsAction::ToggleTheme {
                theme_id: tid.to_owned(),
                next_enabled,
            }
        });
    }
    if let Some(compound) = element_id.strip_prefix("sunrise-plugin-setting-") {
        let found = snapshot_store()
            .read()
            .setting(compound)
            .map(|(plugin, item)| (plugin.id.clone(), item.key.clone(), item.bool_value));
        let Some((plugin_id, key, reported)) = found else {
            return false;
        };
        return toggle(element_id, reported, |next_value| {
            NativeSettingsAction::TogglePluginSetting {
                plugin_id,
                key,
                next_value,
            }
        });
    }
    if let Some(pid) = element_id.strip_prefix("sunrise-modal-reset-") {
        set_focused_input_key(None);
        forget_pending_values();
        emit_native_settings_action(NativeSettingsAction::ResetPluginSettings {
            plugin_id: pid.to_owned(),
        });
        redraw_page();
        return true;
    }
    if let Some(compound) = element_id.strip_prefix("sunrise-modal-select-trigger-") {
        set_focused_input_key(None);
        update_state(|st| {
            let was_open = st.modal_open_select_key.as_deref() == Some(compound);
            st.close_menus();
            st.modal_open_select_key = (!was_open).then(|| compound.to_owned());
        });
        redraw_page();
        return true;
    }
    if let Some(compound) = element_id.strip_prefix("sunrise-modal-action-") {
        let found = snapshot_store()
            .read()
            .setting(compound)
            .map(|(plugin, item)| (plugin.id.clone(), item.key.clone()));
        let Some((plugin_id, key)) = found else {
            return false;
        };
        emit_native_settings_action(NativeSettingsAction::RunPluginAction { plugin_id, key });
        redraw_page();
        return true;
    }
    if let Some(rest) = element_id.strip_prefix("sunrise-modal-select-opt-") {
        let found = snapshot_store().read().setting_option(rest);
        let Some((pid, key, value)) = found else {
            return false;
        };
        update_state(SettingsUiState::close_menus);
        let json = serde_json::Value::from(value.as_str()).to_string();
        set_pending_value(
            &format!("sunrise-modal-select-trigger-{pid}__{key}"),
            ControlValue::Text(value),
        );
        emit_setting_value(&pid, &key, json);
        return true;
    }
    false
}

/// Shows the new state at once and reports it. `reported` is what the host last said.
fn toggle(
    element_id: &str,
    reported: Option<bool>,
    action: impl FnOnce(bool) -> NativeSettingsAction,
) -> bool {
    let Some(reported) = reported else {
        return false;
    };
    let next = !shown_bool(element_id, reported);
    set_pending_value(element_id, ControlValue::Bool(next));
    emit_native_settings_action(action(next));
    redraw_page();
    true
}

fn dispatch_package_control(element_id: &str) -> bool {
    match element_id {
        "sunrise-market-back" => {
            close_marketplace_detail();
            return true;
        }
        "sunrise-market-submit-toggle" => {
            update_state(|st| {
                st.submit_guide_open = !st.submit_guide_open;
                st.clear_text_focus();
            });
            invalidate_phoenix_window();
            return true;
        }
        "sunrise-market-refresh" => {
            emit_native_settings_action(NativeSettingsAction::RefreshMarketplace);
            redraw_page();
            return true;
        }
        _ => {}
    }
    let Some(rest) = element_id
        .strip_prefix("sunrise-market-")
        .or_else(|| element_id.strip_prefix("sunrise-overflow-item-"))
    else {
        return false;
    };
    if let Some(pid) = rest.strip_prefix("open-") {
        return open_marketplace_detail(pid);
    }
    if let Some(pid) = rest.strip_prefix("more-") {
        update_state(|st| {
            let was_open = st.open_overflow_menu_id.as_deref() == Some(pid);
            st.close_menus();
            st.clear_text_focus();
            st.open_overflow_menu_id = (!was_open).then(|| pid.to_owned());
        });
        redraw_page();
        return true;
    }
    if let Some(pid) = rest.strip_prefix("install-") {
        update_state(|st| {
            st.close_menus();
            st.error_banner = None;
            st.suppressed_installs.remove(pid);
        });
        global_motion_engine().lock().start_install(pid);
        emit_native_settings_action(NativeSettingsAction::InstallMarketplacePlugin {
            plugin_id: pid.to_owned(),
        });
        redraw_page();
        return true;
    }
    if let Some(pid) = rest.strip_prefix("uninstall-") {
        update_state(|st| {
            st.close_menus();
            st.error_banner = None;
            st.suppressed_installs.insert(pid.to_owned());
        });
        emit_native_settings_action(NativeSettingsAction::UninstallMarketplacePlugin {
            plugin_id: pid.to_owned(),
        });
        redraw_page();
        return true;
    }
    if let Some(pid) = rest.strip_prefix("report-") {
        if snapshot_store().read().package(pid).is_none() {
            return false;
        }
        update_state(|st| {
            st.reset_overlays();
            st.report_modal_plugin_id = Some(pid.to_owned());
            st.report_reason = MarketplaceReportReason::default();
        });
        invalidate_phoenix_window();
        return true;
    }
    if let Some(pid) = rest.strip_prefix("edit-") {
        let owned = snapshot_store()
            .read()
            .package(pid)
            .filter(|m| m.owned_by_user)
            .cloned();
        let Some(item) = owned else {
            return false;
        };
        update_state(|st| {
            st.reset_overlays();
            st.edit_modal_plugin_id = Some(item.id);
            st.edit_description = item.description;
            st.edit_discord_invite = item.discord_server.unwrap_or_default();
            st.edit_readme = item.readme_markdown;
            st.edit_field_focus = Some(EditListingField::Description);
        });
        invalidate_phoenix_window();
        return true;
    }
    if let Some(pid) = element_id
        .strip_prefix("sunrise-market-copy-hash-")
        .or_else(|| element_id.strip_prefix("sunrise-overflow-item-copy-"))
    {
        let Some(item) = snapshot_store().read().package(pid).cloned() else {
            return false;
        };
        let summary = format!(
            "{}@{} sha256:{} permissions:[{}]",
            item.id,
            item.version,
            item.sha256,
            item.permissions.join(",")
        );
        if !is_background_mode() {
            let _ = copy_text_to_windows_clipboard(&summary);
        }
        update_state(|st| {
            st.close_menus();
            st.last_copied_manifest = Some(summary);
        });
        redraw_page();
        return true;
    }
    if let Some(pid) = rest.strip_prefix("link-discord-") {
        let invite = snapshot_store()
            .read()
            .package(pid)
            .and_then(|m| m.discord_server.clone());
        return invite.is_some_and(|url| open_validated_discord_invite(&url));
    }
    false
}
