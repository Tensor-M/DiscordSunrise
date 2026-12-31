use parking_lot::{Condvar, Mutex, RwLock};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::os::windows::process::CommandExt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::time::{Duration, Instant};
use sunrise_abi::{
    BootPhase, BootStage, CommandDef, CommandResult, EARLY_CRASH_WINDOW_MS, GatewayEvent, GatewayEventRef,
    GatewayInterceptOutcome,
    HandlerId, HostBridge, LayerOrder, LocatorTable, NoticeLevel, NoticeRequest, OwnedUiEvent,
    PluginManifest, PluginNotifier, PluginPermission, PluginSettingDef, RestRequest, RestResponse, SettingOptionType, SettingSelectChoice, SlotCommitSink, Snowflake,
    ShadowStoreReader, StylesheetRegistry, ThemeImportDiagnostic, UiEvent,
};
use sunrise_css::{
    CompileOptions, FolderWatcher, StylesheetWatcher, WatchSource, compile_stylesheet_with_options,
    extract_theme_metadata, import_legacy_theme,
};
use sunrise_data::{
    DEFAULT_PLUGIN_QUOTA_BYTES, DataError, EventPredicate, HttpRestTransport,
    InstalledPluginRecord, MarketplaceClient,
    MarketplaceConfig, MarketplaceEntry, MarketplaceIndex, MarketplacePackage, MarketplaceSource, RestHookOutcome,
    RestResponseHookOutcome, RestTransport, SunriseStorageBundle,
    validate_plugin_id, version_satisfies,
};
use sunrise_gpui::FrameStepOutput;
use sunrise_gpui::chatbar::register_chatbar_click_callback;
use sunrise_gpui::context_menu::register_fit_menu_items;
use sunrise_gpui::drawer::{
    DiagnosticsSnapshot, DrawerCommand, DrawerPluginEntry, DrawerThemeEntry,
};
use sunrise_gpui::interaction::{
    lookup_handler_owner, register_owned_ui_event_sink, register_setting_bind_mutator,
};
use sunrise_gpui::native_settings::{
    NativeAuthorBadge, NativeMarketplaceEntry, NativePluginRow, NativePluginSettingItem,
    NativeSettingsAction, NativeSettingsPageSnapshot, NativeThemeRow, finish_marketplace_install,
    invalidate_phoenix_window, register_native_settings_action_callback, set_settings_error_banner,
    update_native_settings_snapshot,
};
use sunrise_gpui::prepaint::register_plugin_click_callback;
use sunrise_gpui::share_activity::register_shows_activity_callback;
use sunrise_gpui::slash_commands::{
    AfterCommand, CommandHost, TypedCommand, finish_command, register_command_host,
};
use sunrise_gpui::slots::BoundsTreeSnapshot;
use sunrise_gpui::splicer::PhoenixHostOps;
use sunrise_gpui::wndproc::register_before_exit_callback;
use sunrise_hooks::{
    missing_features, report_dropped_request, set_dropped_request_callback, should_drop_endpoint,
};
use sunrise_hooks::telemetry_guard::{
    blocked_analytics_count, blocked_telemetry_count, is_telemetry_guard_enabled,
};
use sunrise_hooks::unblocked_analytics;
use sunrise_runtime::{
    ExternalFetchHandler, IpcRpcClient, JsHostConfig, PermissionBroker, RuntimeConfig,
    RuntimeError, SlotEvalResult, SunriseRuntime, WasmHostConfig, WasmPluginInfo,
    check_plugin_host,
};
use windows::Win32::System::Threading::CREATE_NO_WINDOW;

mod menus;
mod outgoing;
mod theme_files;
mod web_requests;

use crate::bootstrap::resolve_launcher_exe;
use crate::bridge::{SunriseBridgeConfig, SunriseHostBridge};
use crate::error::CoreError;
use crate::plugin_settings;
use crate::slow_plugins::SlowPlugins;
use crate::ui_worker::{UiJob, UiWorker, WasmOffload};
use menus::MenuFilters;
use outgoing::OutgoingMessages;
use web_requests::{
    TypedServers, WebRequests, hosts_in, is_host, read_installed_manifest,
};

#[derive(Debug, Clone, Deserialize)]
struct DistManifestEntry {
    id: String,
    name: String,
    version: String,
    description: String,
    #[serde(default)]
    category: Option<String>,
    #[serde(default)]
    authors: Vec<String>,
    #[serde(default)]
    permissions: Vec<String>,
    #[serde(default)]
    subscribed_events: Vec<String>,
    entry: String,
}

#[derive(Debug, Clone)]
pub struct LoadedThemeInfo {
    pub id: String,
    pub name: String,
    pub author: Option<String>,
    pub description: Option<String>,
    pub is_legacy: bool,
    pub rule_count: usize,
    pub has_wallpaper: bool,
    pub diagnostics: Vec<ThemeImportDiagnostic>,
}

/// Lets the message box run the commands of the session's plugins.
struct SessionCommands(Weak<SunriseCoreSession>);

impl CommandHost for SessionCommands {
    fn is_command(&self, text: &str) -> bool {
        self.0
            .upgrade()
            .is_some_and(|session| session.runtime.find_command(text).is_some())
    }

    fn is_complete(&self, text: &str) -> bool {
        self.0
            .upgrade()
            .is_none_or(|session| session.runtime.is_command_complete(text))
    }

    fn run(&self, command: TypedCommand) {
        if let Some(session) = self.0.upgrade() {
            session.queue_ui_job(UiJob::RunCommand(command));
        }
    }

    fn commands(&self) -> Vec<CommandDef> {
        self.0
            .upgrade()
            .map(|session| session.runtime.list_commands())
            .unwrap_or_default()
    }

    fn wants_messages(&self) -> bool {
        self.0
            .upgrade()
            .is_some_and(|session| session.runtime.js_host().wants_messages())
    }

    fn check_message(&self, message: TypedCommand) {
        if let Some(session) = self.0.upgrade() {
            session.queue_ui_job(UiJob::CheckMessage(message));
        }
    }
}

fn reading_time_ms(text: &str) -> u32 {
    3000 + 50 * text.chars().count().min(140) as u32
}

pub struct SunriseSessionConfig {
    pub data_dir: PathBuf,
    pub plugins_dist_dir: Option<PathBuf>,
    pub wasm_plugins_dir: Option<PathBuf>,
    pub themes_dir: Option<PathBuf>,
    pub marketplace_dir: Option<PathBuf>,
    /// Where new plugins are looked up. Only the catalog in `marketplace_dir` is used without it.
    pub registry_url: Option<String>,
    pub locators: LocatorTable,
    pub host_ops: Option<Arc<dyn PhoenixHostOps>>,
    pub rest_transport: Option<Arc<dyn RestTransport>>,
    pub external_fetch: Option<Arc<dyn ExternalFetchHandler>>,
    pub web_requests: bool,
    pub rpc: Option<Arc<IpcRpcClient>>,
    pub sandbox_mode: bool,
    pub telemetry_blocker_enabled: bool,
    pub boot_stage: BootStage,
    pub build_version: String,
    pub js: JsHostConfig,
}

impl SunriseSessionConfig {
    pub fn headless(data_dir: impl Into<PathBuf>) -> Self {
        let mut locators = LocatorTable::default();
        locators.set_caps(sunrise_abi::SunriseCaps::all());
        Self {
            data_dir: data_dir.into(),
            plugins_dist_dir: None,
            wasm_plugins_dir: None,
            themes_dir: None,
            marketplace_dir: None,
            registry_url: None,
            locators,
            host_ops: None,
            rest_transport: None,
            external_fetch: None,
            web_requests: false,
            rpc: Some(Arc::new(IpcRpcClient::mock().0)),
            sandbox_mode: true,
            telemetry_blocker_enabled: true,
            boot_stage: BootStage::NormalBoot,
            build_version: "2.0.101989".to_owned(),
            js: JsHostConfig { watchdog_timeout_ms: 1_000, ..JsHostConfig::default() },
        }
    }
}

const CONFIG_DISABLED_PLUGINS: &str = "_sunrise_disabled_plugins";
const CONFIG_ALLOWED_PERMISSIONS: &str = "_sunrise_allowed_permissions";
const CONFIG_ENABLED_THEMES: &str = "_sunrise_enabled_themes";
const CONFIG_UPDATE_PLUGINS: &str = "_sunrise_update_plugins";
const LOADING_CATALOG: &str = "Loading the list of plugins.";
/// Opening the Marketplace looks for new plugins if the last look is longer ago.
const CATALOG_MAX_AGE: Duration = Duration::from_secs(5 * 60);
/// Maximum number of concurrent plugin package downloads during startup auto-updates.
const PLUGIN_UPDATE_CONCURRENCY: usize = 4;
/// How long Discord may take longer to close so that the last changes get saved.
const LOADED_MESSAGES_PER_CALL: usize = 50;
const TELL_REMOVED_TIMEOUT: Duration = Duration::from_millis(100);
const EXIT_FLUSH_TIMEOUT: Duration = Duration::from_millis(1500);
const LAUNCHER_SAVES_WITHIN: Duration = Duration::from_millis(EARLY_CRASH_WINDOW_MS + 1000);

#[derive(Default)]
struct CatalogRefreshState {
    checked_at: Option<Instant>,
    in_flight: bool,
    last_error: Option<String>,
}

struct CatalogRefreshGuard<'a> {
    state: &'a Mutex<CatalogRefreshState>,
    done: &'a Condvar,
    finished: bool,
}

impl<'a> CatalogRefreshGuard<'a> {
    fn finish(mut self, last_error: Option<String>) {
        let mut state = self.state.lock();
        state.in_flight = false;
        state.checked_at = Some(Instant::now());
        state.last_error = last_error;
        self.finished = true;
        self.done.notify_all();
    }
}

impl Drop for CatalogRefreshGuard<'_> {
    fn drop(&mut self) {
        if !self.finished {
            let mut state = self.state.lock();
            state.in_flight = false;
            state.last_error = Some("catalog refresh aborted".to_owned());
            self.done.notify_all();
        }
    }
}

#[derive(Debug, Clone)]
struct LoadedPluginSource {
    path: PathBuf,
    manifest: PluginManifest,
    permission_names: Vec<String>,
    is_wasm: bool,
    wasm_scopes: Vec<String>,
    asks_for: Vec<String>,
}

pub struct SunriseCoreSession {
    data_dir: PathBuf,
    bridge: Arc<SunriseHostBridge>,
    runtime: Arc<SunriseRuntime>,
    marketplace: Arc<MarketplaceClient>,
    marketplace_status: RwLock<String>,
    /// Short-locked catalog refresh coordination state (never held across network I/O).
    catalog_refresh: Mutex<CatalogRefreshState>,
    catalog_refresh_done: Condvar,
    /// The last install that was asked for, for each plugin that is being fetched.
    wanted_installs: Mutex<BTreeMap<String, (u64, Vec<String>)>>,
    plugin_categories: RwLock<BTreeMap<String, String>>,
    tokio_rt: Arc<tokio::runtime::Runtime>,
    http_rt: Arc<tokio::runtime::Runtime>,
    stylesheet_watcher: Mutex<Option<StylesheetWatcher>>,
    themes_watcher: Mutex<Option<FolderWatcher>>,
    loaded_manifests: RwLock<Vec<PluginManifest>>,
    loaded_themes: RwLock<Vec<LoadedThemeInfo>>,
    plugin_sources: RwLock<BTreeMap<String, LoadedPluginSource>>,
    boot_stage: BootStage,
    features_off: usize,
    started_at: Instant,
    build_version: String,
    ui_worker: OnceLock<UiWorker>,
    typed_servers: TypedServers,
    menu_filters: MenuFilters,
    outgoing: OutgoingMessages,
    slow_plugins: SlowPlugins,
    snapshot_sync_count: AtomicU64,
}

impl SunriseCoreSession {
    pub fn new(config: SunriseSessionConfig) -> Result<Arc<Self>, CoreError> {
        std::fs::create_dir_all(&config.data_dir)?;
        let tokio_rt = Arc::new(
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .thread_name("sunrise-async")
                .enable_all()
                .build()?,
        );
        let http_rt = Arc::new(
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .thread_name("sunrise-http")
                .enable_all()
                .build()?,
        );

        let rest_transport = match config.rest_transport {
            Some(t) => Some(t),
            None if !config.sandbox_mode => HttpRestTransport::discord_https(http_rt.handle().clone())
                .ok()
                .map(|t| Arc::new(t) as Arc<dyn RestTransport>),
            None => None,
        };

        let rpc = config.rpc.unwrap_or_else(|| {
            if config.sandbox_mode {
                Arc::new(IpcRpcClient::mock().0)
            } else {
                Arc::new(IpcRpcClient::auto())
            }
        });

        let is_real = config.locators.fingerprint.is_some();
        let features_off = if is_real { missing_features(&config.locators).len() } else { 0 };
        let bridge_cfg = SunriseBridgeConfig {
            data_dir: config.data_dir.clone(),
            kv_quota_bytes: DEFAULT_PLUGIN_QUOTA_BYTES,
            locators: config.locators,
            host_ops: config.host_ops,
            rest_transport,
            rpc: Some(rpc.clone()),
            http_runtime: Some(http_rt.handle().clone()),
            telemetry_blocker_enabled: config.telemetry_blocker_enabled,
        };
        let bridge = Arc::new(SunriseHostBridge::new(bridge_cfg)?);

        let runtime_cfg = RuntimeConfig {
            js: config.js,
            wasm: WasmHostConfig {
                cache_dir: Some(config.data_dir.join("wasm-cache")),
                ..WasmHostConfig::default()
            },
        };
        let external_fetch: Option<Arc<dyn ExternalFetchHandler>> =
            Some(config.external_fetch.unwrap_or_else(|| {
                Arc::new(WebRequests::new(
                    config.web_requests,
                    http_rt.handle().clone(),
                    bridge.telemetry_blocker().clone(),
                ))
            }));
        let runtime = Arc::new(SunriseRuntime::new(
            runtime_cfg,
            bridge.clone() as Arc<dyn HostBridge>,
            rpc,
            external_fetch,
        )?);
        bridge.attach_runtime_meta(runtime.meta().clone());

        let rt_for_gw: Weak<SunriseRuntime> = Arc::downgrade(&runtime);
        bridge.gateway_pipeline().register_inbound_ref_fn(
            "sunrise-runtime",
            0,
            EventPredicate::allow_all_including_high_frequency(),
            move |event| {
                let Some(rt) = rt_for_gw.upgrade() else {
                    return GatewayInterceptOutcome::Pass;
                };
                match rt.dispatch_gateway_event_ref(event) {
                    Ok(outcome) => outcome,
                    Err(err) => {
                        tracing::warn!(error = %err, event = %event.name, "gateway plugin dispatch failed");
                        GatewayInterceptOutcome::Pass
                    }
                }
            },
        );

        let rt_for_rest_req: Weak<SunriseRuntime> = Arc::downgrade(&runtime);
        bridge
            .rest_pipeline()
            .register_request_hook("sunrise-runtime", move |_caller, req| {
                if should_drop_endpoint(req.method.as_str(), &req.path) {
                    report_dropped_request(req.method, &req.path);
                    return RestHookOutcome::Cancel(RestResponse {
                        status: 204,
                        headers: BTreeMap::from([(
                            "x-sunrise-cancelled".to_owned(),
                            "endpoint-rule".to_owned(),
                        )]),
                        body: String::new(),
                    });
                }
                let Some(rt) = rt_for_rest_req.upgrade() else {
                    return RestHookOutcome::Pass;
                };
                match rt.dispatch_rest_request(req) {
                    Ok(None) => RestHookOutcome::Cancel(RestResponse {
                        status: 204,
                        headers: BTreeMap::from([(
                            "x-sunrise-cancelled".to_owned(),
                            "plugin".to_owned(),
                        )]),
                        body: String::new(),
                    }),
                    Ok(Some(next)) if next != *req => RestHookOutcome::MutateRequest(next),
                    Ok(Some(_)) => RestHookOutcome::Pass,
                    Err(err) => {
                        tracing::warn!(error = %err, path = %req.path, "rest request hook failed");
                        RestHookOutcome::Pass
                    }
                }
            });

        let rt_for_rest_resp: Weak<SunriseRuntime> = Arc::downgrade(&runtime);
        bridge
            .rest_pipeline()
            .register_response_hook("sunrise-runtime", move |caller, req, resp| {
                let Some(rt) = rt_for_rest_resp.upgrade() else {
                    return RestResponseHookOutcome::Pass;
                };
                match rt.dispatch_rest_response_of(caller, req, resp) {
                    Ok(next) if next != *resp => RestResponseHookOutcome::MutateResponse(next),
                    Ok(_) => RestResponseHookOutcome::Pass,
                    Err(err) => {
                        tracing::warn!(error = %err, path = %req.path, "rest response hook failed");
                        RestResponseHookOutcome::Pass
                    }
                }
            });

        let mut mp_cfg = MarketplaceConfig::new(&config.data_dir);
        if let Some(mp_dir) = config.marketplace_dir.clone() {
            mp_cfg.local_catalog_dir = Some(mp_dir);
        }
        mp_cfg.registry_url = config.registry_url;
        mp_cfg.allow_loopback_http = config.sandbox_mode;
        let marketplace = Arc::new(MarketplaceClient::with_runtime(
            mp_cfg,
            tokio_rt.handle().clone(),
        )?);
        let _ = marketplace.load_saved_index();
        let marketplace_status = describe_catalog(&marketplace, false);

        let typed_servers = TypedServers::load(bridge.storage());
        let session = Arc::new(Self {
            data_dir: config.data_dir,
            bridge,
            runtime,
            marketplace,
            marketplace_status: RwLock::new(marketplace_status),
            catalog_refresh: Mutex::new(CatalogRefreshState::default()),
            catalog_refresh_done: Condvar::new(),
            wanted_installs: Mutex::new(BTreeMap::new()),
            plugin_categories: RwLock::new(BTreeMap::new()),
            tokio_rt,
            http_rt,
            stylesheet_watcher: Mutex::new(None),
            themes_watcher: Mutex::new(None),
            loaded_manifests: RwLock::new(Vec::new()),
            loaded_themes: RwLock::new(Vec::new()),
            plugin_sources: RwLock::new(BTreeMap::new()),
            boot_stage: config.boot_stage,
            features_off,
            started_at: Instant::now(),
            build_version: config.build_version,
            ui_worker: OnceLock::new(),
            typed_servers,
            menu_filters: MenuFilters::default(),
            outgoing: OutgoingMessages::default(),
            slow_plugins: SlowPlugins::default(),
            snapshot_sync_count: AtomicU64::new(0),
        });
        session.outgoing.set_session(Arc::downgrade(&session));

        if let Some(dist_dir) = config.plugins_dist_dir {
            if dist_dir.join("manifest.json").is_file() {
                let _ = session.load_plugins_from_dist(&dist_dir)?;
            }
        }
        if let Some(wasm_dir) = config.wasm_plugins_dir {
            let _ = session.load_wasm_plugins_from_dir(&wasm_dir);
        }
        if let Some(themes_dir) = config.themes_dir {
            let _ = session.load_themes_from_dir(&themes_dir, false);
        }

        session.refresh_drawer_diagnostics(BootPhase::RuntimeBoot, 0);
        session.sync_native_settings_snapshot();
        Ok(session)
    }

    pub fn marketplace(&self) -> &Arc<MarketplaceClient> {
        &self.marketplace
    }

    pub fn marketplace_status(&self) -> String {
        self.marketplace_status.read().clone()
    }

    /// Looks for new plugins. This can take as long as the registry takes to answer.
    pub fn refresh_marketplace(&self) -> Result<usize, CoreError> {
        {
            let mut state = self.catalog_refresh.lock();
            if state.in_flight {
                while state.in_flight {
                    self.catalog_refresh_done.wait(&mut state);
                }
                if let Some(err) = state.last_error.clone() {
                    return Err(CoreError::Data(DataError::Network(
                        err.trim_start_matches("network error: ").to_owned(),
                    )));
                }
                drop(state);
                let count = self
                    .marketplace
                    .cached_index_arc()
                    .map_or(0, |index| index.plugins.len());
                return Ok(count);
            }
            state.in_flight = true;
            state.checked_at = Some(Instant::now());
            state.last_error = None;
        }
        let guard = CatalogRefreshGuard {
            state: &self.catalog_refresh,
            done: &self.catalog_refresh_done,
            finished: false,
        };
        if self.marketplace.cached_index_arc().is_none() {
            LOADING_CATALOG.clone_into(&mut self.marketplace_status.write());
            self.sync_native_settings_snapshot();
        }
        let loaded = self.marketplace.load_index();
        let error_msg = loaded.as_ref().err().map(ToString::to_string);
        *self.marketplace_status.write() = match &loaded {
            Ok(_) => describe_catalog(&self.marketplace, true),
            Err(err) => format!("The list of plugins could not be loaded: {err}"),
        };
        self.sync_native_settings_snapshot();
        invalidate_phoenix_window();
        guard.finish(error_msg);
        Ok(loaded?.plugins.len())
    }

    /// Looks for new plugins, unless it has done so a short while ago.
    pub(crate) fn refresh_old_marketplace(&self) {
        let is_recent = {
            let state = self.catalog_refresh.lock();
            state.in_flight
                || state
                    .checked_at
                    .is_some_and(|at| at.elapsed() < CATALOG_MAX_AGE)
        };
        if is_recent {
            return;
        }
        if let Err(err) = self.refresh_marketplace() {
            tracing::warn!(error = %err, "could not look for new plugins");
        }
    }

    fn wait_for_catalog_refresh(&self) {
        let mut state = self.catalog_refresh.lock();
        while state.in_flight {
            self.catalog_refresh_done.wait(&mut state);
        }
    }

    fn is_outdated(&self, installed: &InstalledPluginRecord, entry: &MarketplaceEntry) -> bool {
        // Whoever writes a plugin does not raise its version each time.
        let is_changed = self.marketplace.registry_url().is_none()
            && !installed.sha256.eq_ignore_ascii_case(entry.sha256.trim());
        is_changed || !version_satisfies(&installed.version, &entry.version)
    }

    fn updates_plugins(&self) -> bool {
        let saved = self.bridge.storage().configs.get(CONFIG_UPDATE_PLUGINS);
        saved.ok().flatten().as_deref() != Some("false")
    }

    /// Runs on each start, so also after an update of Sunrise.
    pub fn update_plugins(&self) {
        if !self.updates_plugins() {
            return;
        }
        // The Marketplace can be asking for the catalog already.
        self.wait_for_catalog_refresh();
        let is_old = self.marketplace.registry_url().is_some()
            && self.marketplace.last_source() != Some(MarketplaceSource::Remote);
        if is_old {
            return;
        }
        let Some(index) = self.marketplace.cached_index_arc() else {
            return;
        };
        let catalog_by_id: HashMap<&str, &MarketplaceEntry> = index
            .plugins
            .iter()
            .map(|entry| (entry.id.as_str(), entry))
            .collect();

        let mut candidates = Vec::new();
        for installed in self.marketplace.list_installed().unwrap_or_default() {
            let Some(entry) = catalog_by_id
                .get(installed.id.as_str())
                .copied()
                .filter(|entry| self.is_outdated(&installed, entry))
            else {
                continue;
            };
            if self.wants_more_permissions(entry) {
                tracing::info!(plugin = %entry.id, "a new version wants more permissions, so the user has to update it");
                continue;
            }
            let request = self.begin_marketplace_install(&entry.id, &[]);
            candidates.push((entry.id.clone(), entry.version.clone(), request));
        }

        if candidates.is_empty() {
            return;
        }

        let worker_count = candidates.len().min(PLUGIN_UPDATE_CONCURRENCY);
        let next_idx = AtomicUsize::new(0);

        if worker_count == 1 {
            let (plugin_id, version, request) = &candidates[0];
            self.fetch_update_candidate(plugin_id, version, *request);
        } else {
            std::thread::scope(|scope| {
                for _ in 0..worker_count {
                    scope.spawn(|| loop {
                        let idx = next_idx.fetch_add(1, Ordering::Relaxed);
                        let Some((plugin_id, version, request)) = candidates.get(idx) else {
                            break;
                        };
                        self.fetch_update_candidate(plugin_id, version, *request);
                    });
                }
            });
        }
    }

    fn fetch_update_candidate(&self, plugin_id: &str, version: &str, request: u64) {
        let package = catch_unwind(AssertUnwindSafe(|| {
            self.fetch_marketplace_package(plugin_id)
        }))
        .unwrap_or_else(|_| Err("the download crashed".to_owned()));
        match package {
            Ok(package) => {
                tracing::info!(plugin = %plugin_id, version = %version, "updating a plugin");
                self.queue_ui_job(UiJob::InstallPackage {
                    plugin_id: plugin_id.to_owned(),
                    request,
                    package: Ok(package),
                });
            }
            Err(err) => {
                tracing::warn!(plugin = %plugin_id, error = %err, "could not update a plugin");
                self.cancel_marketplace_install(plugin_id, request);
            }
        }
    }

    fn wants_more_permissions(&self, entry: &MarketplaceEntry) -> bool {
        let known = self.known_permissions(&entry.id);
        let allowed = parse_permission_names(&known);
        !entry.permissions.iter().all(|permission| {
            known.contains(permission) || {
                let parsed = parse_permission_names(std::slice::from_ref(permission));
                !is_host(permission) && !parsed.is_empty() && allowed.contains(parsed)
            }
        })
    }

    fn known_permissions(&self, plugin_id: &str) -> Vec<String> {
        if let Some(source) = self.plugin_sources.read().get(plugin_id) {
            return source.permission_names.clone();
        }
        let manifest = self.marketplace.installed_root().join(plugin_id).join("manifest.json");
        read_installed_manifest(&manifest).map(|manifest| manifest.permissions).unwrap_or_default()
    }

    pub fn load_installed_marketplace_plugins(&self) -> Result<Vec<String>, CoreError> {
        let records = self.marketplace.list_installed()?;
        let disabled_plugins = self.load_string_set_config(CONFIG_DISABLED_PLUGINS);
        let mut loaded_ids = Vec::new();
        for rec in records {
            if let Err(err) = validate_plugin_id(&rec.id) {
                tracing::warn!(plugin = %rec.id, error = %err, "skipping installed marketplace plugin with invalid id");
                continue;
            }
            let dir = PathBuf::from(&rec.installed_dir);
            let manifest_path = dir.join("manifest.json");
            let entry_path = if dir.join(&rec.entry).is_file() {
                dir.join(&rec.entry)
            } else {
                dir.join(format!("{}.js", rec.id))
            };
            if !manifest_path.is_file() || !entry_path.is_file() {
                continue;
            }
            let Ok(entry) = read_installed_manifest(&manifest_path) else {
                continue;
            };
            if let Err(err) = validate_plugin_id(&entry.id) {
                tracing::warn!(plugin = %entry.id, error = %err, "skipping marketplace plugin manifest with invalid id");
                continue;
            }
            let Ok(source) = std::fs::read_to_string(&entry_path) else {
                continue;
            };
            let category = entry
                .category
                .clone()
                .or_else(|| self.lookup_catalog_category(&entry.id))
                .unwrap_or_else(|| infer_plugin_category(&entry.id).to_owned());
            self.plugin_categories
                .write()
                .insert(entry.id.clone(), category);
            let permissions = parse_permission_names(&entry.permissions);
            let manifest = PluginManifest {
                id: entry.id.clone(),
                name: entry.name.clone(),
                version: entry.version.clone(),
                description: entry.description.clone(),
                authors: entry.authors.clone(),
                entry: entry.entry.clone(),
                builtin: false,
                is_wasm: false,
                permissions,
                subscribed_events: entry.subscribed_events.clone(),
            };
            self.plugin_sources.write().insert(
                manifest.id.clone(),
                LoadedPluginSource {
                    path: entry_path.clone(),
                    manifest: manifest.clone(),
                    permission_names: entry.permissions.clone(),
                    is_wasm: false,
                    wasm_scopes: Vec::new(),
                    asks_for: Vec::new(),
                },
            );
            let is_disabled =
                self.keeps_plugins_off() || disabled_plugins.iter().any(|d| d == &manifest.id);
            let (enabled, settings_defs, settings_values) = if is_disabled {
                (false, Vec::new(), BTreeMap::new())
            } else {
                match self.start_js_plugin(&manifest, &entry.permissions, &source) {
                    Ok(_) => {
                        let (defs, vals) = self.sync_plugin_settings_from_js(&manifest.id);
                        (true, defs, vals)
                    }
                    Err(err) => {
                        tracing::warn!(plugin = %manifest.id, error = %err, "failed to start installed marketplace plugin");
                        (false, Vec::new(), BTreeMap::new())
                    }
                }
            };
            {
                let mut drawer = self.bridge.gpui().drawer.lock();
                drawer.plugins.retain(|p| p.manifest.id != manifest.id);
                drawer.plugins.push(DrawerPluginEntry {
                    manifest: manifest.clone(),
                    enabled,
                    settings_defs,
                    settings_values,
                });
            }
            {
                let mut list = self.loaded_manifests.write();
                list.retain(|m| m.id != manifest.id);
                list.push(manifest);
            }
            loaded_ids.push(entry.id);
        }
        if !loaded_ids.is_empty() {
            self.sync_native_settings_snapshot();
        }
        Ok(loaded_ids)
    }

    /// Installs a plugin or its new version.
    pub fn install_marketplace_plugin(&self, plugin_id: &str) -> Result<PluginManifest, CoreError> {
        self.install_marketplace_package(&self.marketplace.fetch_package(plugin_id)?)
    }

    fn install_marketplace_package(
        &self,
        package: &MarketplacePackage,
    ) -> Result<PluginManifest, CoreError> {
        let manifest = self.install_marketplace_package_inner(package)?;
        self.sync_native_settings_snapshot();
        invalidate_phoenix_window();
        Ok(manifest)
    }

    fn install_marketplace_package_inner(
        &self,
        package: &MarketplacePackage,
    ) -> Result<PluginManifest, CoreError> {
        for host in hosts_in(&package.entry().permissions) {
            check_plugin_host(host)?;
        }
        let installed_before = self.marketplace.list_installed()?;
        let pkg = self.marketplace.install_package(package)?;
        let entry = read_installed_manifest(&pkg.manifest_path)?;
        let source = std::fs::read_to_string(&pkg.entry_path)?;
        let category = entry
            .category
            .clone()
            .or_else(|| self.lookup_catalog_category(&entry.id))
            .unwrap_or_else(|| infer_plugin_category(&entry.id).to_owned());
        self.plugin_categories
            .write()
            .insert(entry.id.clone(), category);

        let permissions = parse_permission_names(&entry.permissions);
        let manifest = PluginManifest {
            id: entry.id.clone(),
            name: entry.name.clone(),
            version: entry.version.clone(),
            description: entry.description.clone(),
            authors: entry.authors.clone(),
            entry: entry.entry.clone(),
            builtin: false,
            is_wasm: false,
            permissions,
            subscribed_events: entry.subscribed_events.clone(),
        };
        let mut disabled = self.load_string_set_config(CONFIG_DISABLED_PLUGINS);
        // A new version does not turn a plugin on that was turned off.
        let stays_off = (self.keeps_plugins_off() || disabled.contains(&manifest.id))
            && installed_before.iter().any(|r| r.id == manifest.id);
        let started = if stays_off {
            Ok(())
        } else {
            self.start_js_plugin(&manifest, &entry.permissions, &source)
        };
        if started.is_err() {
            // The old version would keep running otherwise.
            let _ = self.runtime.unload_plugin(&manifest.id);
        }
        let is_running = started.is_ok() && !stays_off;
        let (settings_defs, settings_values) = if is_running {
            self.sync_plugin_settings_from_js(&manifest.id)
        } else {
            Default::default()
        };

        self.plugin_sources.write().insert(
            manifest.id.clone(),
            LoadedPluginSource {
                path: pkg.entry_path,
                manifest: manifest.clone(),
                permission_names: entry.permissions.clone(),
                is_wasm: false,
                wasm_scopes: Vec::new(),
                asks_for: Vec::new(),
            },
        );
        {
            let mut drawer = self.bridge.gpui().drawer.lock();
            drawer.plugins.retain(|p| p.manifest.id != manifest.id);
            drawer.plugins.push(DrawerPluginEntry {
                manifest: manifest.clone(),
                enabled: is_running,
                settings_defs,
                settings_values,
            });
        }
        {
            let mut list = self.loaded_manifests.write();
            list.retain(|m| m.id != manifest.id);
            list.push(manifest.clone());
        }
        if !self.slow_plugins.is_waiting(&manifest.id) {
            started?;
        }
        if !stays_off {
            disabled.retain(|d| d != &manifest.id);
            self.save_string_set_config(CONFIG_DISABLED_PLUGINS, &disabled);
        }
        Ok(manifest)
    }

    pub(crate) fn fetch_marketplace_package(
        &self,
        plugin_id: &str,
    ) -> Result<MarketplacePackage, String> {
        self.marketplace
            .fetch_package(plugin_id)
            .map_err(|err| err.to_string())
    }

    /// Returns a number for [`Self::finish_marketplace_install`].
    pub(crate) fn begin_marketplace_install(&self, plugin_id: &str, hosts: &[String]) -> u64 {
        static NEXT_REQUEST: AtomicU64 = AtomicU64::new(1);
        let request = NEXT_REQUEST.fetch_add(1, Ordering::Relaxed);
        self.wanted_installs
            .lock()
            .insert(plugin_id.to_owned(), (request, hosts.to_vec()));
        request
    }

    /// Removes `plugin_id` from `wanted_installs` only if `request` is still the latest request.
    pub(crate) fn cancel_marketplace_install(&self, plugin_id: &str, request: u64) -> bool {
        self.take_marketplace_install(plugin_id, request).is_some()
    }

    fn take_marketplace_install(&self, plugin_id: &str, request: u64) -> Option<Vec<String>> {
        let mut wanted = self.wanted_installs.lock();
        wanted.get(plugin_id).filter(|(latest, _)| *latest == request)?;
        wanted.remove(plugin_id).map(|(_, hosts)| hosts)
    }

    pub fn has_pending_marketplace_install(&self, plugin_id: &str) -> bool {
        self.wanted_installs.lock().contains_key(plugin_id)
    }

    /// Does nothing if the plugin was removed or asked for again while it was fetched.
    fn finish_marketplace_install(
        &self,
        plugin_id: &str,
        request: u64,
        package: &Result<MarketplacePackage, String>,
    ) {
        let Some(hosts) = self.take_marketplace_install(plugin_id, request) else {
            return;
        };
        let installed = package.as_ref().map_err(Clone::clone).and_then(|package| {
            let entry = package.entry();
            if let Some(host) = self.new_hosts(entry).into_iter().find(|host| !hosts.contains(host)) {
                return Err(format!("{} also wants to connect to {host} now", entry.name));
            }
            self.install_marketplace_package_inner(package)
                .map_err(|err| err.to_string())
        });
        if let Err(err) = &installed {
            tracing::warn!(plugin = %plugin_id, error = %err, "marketplace install failed");
        }
        // Some of it can have changed even if it failed.
        self.sync_native_settings_snapshot();
        invalidate_phoenix_window();
        let error = installed.err().map(|err| format!("Install failed: {err}"));
        finish_marketplace_install(plugin_id, error);
    }

    pub fn uninstall_marketplace_plugin(&self, plugin_id: &str) -> Result<bool, CoreError> {
        self.wanted_installs.lock().remove(plugin_id);
        self.slow_plugins.forget(plugin_id);
        let removed = self.marketplace.uninstall(plugin_id)?;
        let _ = self.runtime.unload_plugin(plugin_id);
        self.plugin_sources.write().remove(plugin_id);
        self.plugin_categories.write().remove(plugin_id);
        {
            let mut drawer = self.bridge.gpui().drawer.lock();
            drawer.plugins.retain(|p| p.manifest.id != plugin_id);
        }
        {
            let mut list = self.loaded_manifests.write();
            list.retain(|m| m.id != plugin_id);
        }
        let mut disabled = self.load_string_set_config(CONFIG_DISABLED_PLUGINS);
        disabled.retain(|d| d != plugin_id);
        self.save_string_set_config(CONFIG_DISABLED_PLUGINS, &disabled);
        self.sync_native_settings_snapshot();
        invalidate_phoenix_window();
        Ok(removed)
    }

    fn lookup_catalog_category(&self, plugin_id: &str) -> Option<String> {
        self.marketplace
            .cached_index_arc()
            .and_then(|idx| catalog_category(&idx, plugin_id))
    }

    pub fn snapshot_sync_count(&self) -> u64 {
        self.snapshot_sync_count.load(Ordering::Relaxed)
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn bridge(&self) -> &Arc<SunriseHostBridge> {
        &self.bridge
    }

    pub fn runtime(&self) -> &Arc<SunriseRuntime> {
        &self.runtime
    }

    pub fn tokio_handle(&self) -> tokio::runtime::Handle {
        self.tokio_rt.handle().clone()
    }

    pub fn http_tokio_handle(&self) -> tokio::runtime::Handle {
        self.http_rt.handle().clone()
    }

    pub fn loaded_manifests(&self) -> Vec<PluginManifest> {
        self.loaded_manifests.read().clone()
    }

    pub fn loaded_themes(&self) -> Vec<LoadedThemeInfo> {
        self.loaded_themes.read().clone()
    }

    pub fn load_plugins_from_dist(&self, dist_dir: &Path) -> Result<Vec<String>, CoreError> {
        let manifest_path = dist_dir.join("manifest.json");
        let raw = std::fs::read_to_string(&manifest_path)?;
        let entries: Vec<DistManifestEntry> = serde_json::from_str(&raw)?;
        let mut loaded_ids = Vec::with_capacity(entries.len());

        let disabled_plugins = self.load_string_set_config(CONFIG_DISABLED_PLUGINS);
        for entry in entries {
            if let Err(err) = validate_plugin_id(&entry.id) {
                tracing::warn!(plugin = %entry.id, error = %err, "skipping dist plugin with invalid id");
                continue;
            }
            let bundle_path = dist_dir.join(&entry.entry);
            let source = match std::fs::read_to_string(&bundle_path) {
                Ok(s) => s,
                Err(err) => {
                    tracing::warn!(plugin = %entry.id, error = %err, "failed to read js plugin bundle");
                    continue;
                }
            };
            let category = entry
                .category
                .clone()
                .or_else(|| self.lookup_catalog_category(&entry.id))
                .unwrap_or_else(|| infer_plugin_category(&entry.id).to_owned());
            self.plugin_categories
                .write()
                .insert(entry.id.clone(), category);
            let permissions = parse_permission_names(&entry.permissions);
            let manifest = PluginManifest {
                id: entry.id.clone(),
                name: entry.name.clone(),
                version: entry.version.clone(),
                description: entry.description.clone(),
                authors: entry.authors.clone(),
                entry: entry.entry.clone(),
                builtin: true,
                is_wasm: false,
                permissions,
                subscribed_events: entry.subscribed_events.clone(),
            };
            self.plugin_sources.write().insert(
                manifest.id.clone(),
                LoadedPluginSource {
                    path: bundle_path.clone(),
                    manifest: manifest.clone(),
                    permission_names: entry.permissions.clone(),
                    is_wasm: false,
                    wasm_scopes: Vec::new(),
                    asks_for: Vec::new(),
                },
            );

            let is_disabled =
                self.keeps_plugins_off() || disabled_plugins.iter().any(|d| d == &manifest.id);
            let (enabled, settings_defs, settings_values) = if is_disabled {
                (false, Vec::new(), BTreeMap::new())
            } else {
                match self.start_js_plugin(&manifest, &entry.permissions, &source) {
                    Ok(()) => {
                        let (defs, vals) = self.sync_plugin_settings_from_js(&manifest.id);
                        (true, defs, vals)
                    }
                    Err(err) => {
                        tracing::warn!(plugin = %entry.id, error = %err, "failed to start js plugin");
                        if !self.slow_plugins.is_waiting(&manifest.id) {
                            continue;
                        }
                        (false, Vec::new(), BTreeMap::new())
                    }
                }
            };

            {
                let mut drawer = self.bridge.gpui().drawer.lock();
                drawer.plugins.retain(|p| p.manifest.id != manifest.id);
                drawer.plugins.push(DrawerPluginEntry {
                    manifest: manifest.clone(),
                    enabled,
                    settings_defs,
                    settings_values,
                });
            }
            {
                let mut list = self.loaded_manifests.write();
                list.retain(|m| m.id != manifest.id);
                list.push(manifest);
            }
            loaded_ids.push(entry.id);
        }
        self.sync_native_settings_snapshot();
        Ok(loaded_ids)
    }

    /// Brings a plugin's settings and what was saved for them together. What was saved wins.
    pub fn sync_plugin_settings_from_js(
        &self,
        plugin_id: &str,
    ) -> (Vec<PluginSettingDef>, BTreeMap<String, serde_json::Value>) {
        let Some((defs, mut values)) = self.read_plugin_settings_from_js(plugin_id) else {
            let defs = self
                .bridge
                .plugin_settings_schemas(plugin_id)
                .unwrap_or_default();
            return (defs, self.bridge.get_plugin_settings(plugin_id));
        };

        let mut persisted_overrides = Vec::new();
        for (k, v) in plugin_settings::load(self.bridge.storage(), plugin_id, &defs) {
            if is_button_setting(&defs, &k) {
                continue;
            }
            let differs = values.get(&k) != Some(&v);
            values.insert(k.clone(), v.clone());
            if differs {
                persisted_overrides.push((k, v));
            }
        }

        for (k, v) in &values {
            self.bridge.sync_plugin_setting(plugin_id, k, v.clone());
        }
        for (k, v) in persisted_overrides {
            if let Ok(v_json) = serde_json::to_string(&v) {
                let _ = self
                    .runtime
                    .js_host()
                    .notify_setting_change(plugin_id, &k, &v_json);
            }
        }
        let defs = if defs.is_empty() {
            self.bridge
                .plugin_settings_schemas(plugin_id)
                .unwrap_or_default()
        } else {
            defs
        };
        (defs, values)
    }

    /// Sends an event to a plugin. It can change its own settings meanwhile, like the SilentTyping
    /// button does, and that is saved like a change on the settings page. Returns whether it did.
    fn send_event_to_plugin(&self, plugin_id: &str, handler_id: HandlerId, event: UiEvent) -> bool {
        let (result, has_changed) = self.saving_plugin_settings(plugin_id, || {
            self.runtime.dispatch_ui_event(plugin_id, handler_id, event)
        });
        if let Err(err) = result {
            tracing::warn!(plugin_id, handler_id, error = %err, "a plugin could not handle an event");
        }
        has_changed
    }

    /// Also returns whether the plugin changed its own settings while it ran.
    fn saving_plugin_settings<T>(&self, plugin_id: &str, run: impl FnOnce() -> T) -> (T, bool) {
        if self.runtime.is_wasm_plugin(plugin_id) {
            return (run(), false);
        }
        let read_values = || {
            self.read_plugin_settings_from_js(plugin_id)
                .map(|(_, values)| values)
                .unwrap_or_default()
        };
        let before = read_values();
        let result = run();
        let changed: Vec<_> = read_values()
            .into_iter()
            .filter(|(key, value)| before.get(key) != Some(value))
            .collect();
        if changed.is_empty() {
            return (result, false);
        }
        for (key, value) in changed {
            self.bridge.sync_plugin_setting(plugin_id, &key, value);
        }
        self.save_plugin_settings(plugin_id);
        (result, true)
    }

    fn save_plugin_settings(&self, plugin_id: &str) {
        let defs = self
            .read_plugin_settings_from_js(plugin_id)
            .map(|(defs, _)| defs)
            .or_else(|| self.bridge.plugin_settings_schemas(plugin_id))
            .unwrap_or_default();
        let values = self.bridge.get_plugin_settings(plugin_id);
        if let Err(err) = plugin_settings::save(self.bridge.storage(), plugin_id, &defs, &values) {
            tracing::warn!(error = %err, plugin_id, "plugin settings were not saved");
            self.bridge.show_notice(NoticeRequest {
                plugin_id: plugin_id.to_owned(),
                level: NoticeLevel::Error,
                message: "Sunrise could not save this plugin's settings".to_owned(),
                duration_ms: 0,
            });
        }
    }

    fn sync_plugin_settings_to_drawer(&self, plugin_id: &str) {
        let (defs, vals) = self.sync_plugin_settings_from_js(plugin_id);
        let mut drawer = self.bridge.gpui().drawer.lock();
        if let Some(entry) = drawer.plugins.iter_mut().find(|p| p.manifest.id == plugin_id) {
            if !defs.is_empty() {
                entry.settings_defs = defs;
            }
            if !vals.is_empty() {
                entry.settings_values = vals;
            }
        }
    }

    fn refresh_plugin_settings_shown(&self, plugin_id: &str) {
        self.sync_plugin_settings_to_drawer(plugin_id);
        self.sync_native_settings_snapshot();
    }

    /// The settings a plugin declares and their values in the plugin right now.
    fn read_plugin_settings_from_js(
        &self,
        plugin_id: &str,
    ) -> Option<(Vec<PluginSettingDef>, BTreeMap<String, serde_json::Value>)> {
        let probe = r#"
(function() {
    var p = globalThis.__sunrise_plugin;
    if (!p || !p.settings || !p.settings.def) return JSON.stringify({ defs: [], values: {} });
    var defs = [];
    var values = [];
    var defMap = p.settings.def;
    var store = p.settings.store || {};
    var keys = Object.keys(defMap);
    for (var i = 0; i < keys.length; i++) {
        var k = keys[i];
        var d = defMap[k];
        if (!d) continue;
        var defVal = d.default !== undefined ? d.default : null;
        if (defVal === null && Array.isArray(d.options) && d.options.length > 0) {
            var marked = null;
            for (var m = 0; m < d.options.length; m++) {
                if (d.options[m] && d.options[m].default) { marked = d.options[m]; break; }
            }
            defVal = (marked || d.options[0]).value;
        }
        var val = store[k] !== undefined ? store[k] : defVal;
        var json = __sunrise_json(val);
        if (json !== undefined) values.push(JSON.stringify(k) + ":" + json);
        var choices = [];
        if (Array.isArray(d.options)) {
            for (var j = 0; j < d.options.length; j++) {
                var o = d.options[j];
                choices.push({ label: String(o.label || o.value || ""), value: String(o.value || "") });
            }
        }
        var optType = (d.type === undefined || d.type === null) ? "String" : String(d.type);
        defs.push({
            key: k,
            label: String(d.title || d.label || k),
            description: String(d.description || ""),
            option_type: optType,
            default_json: __sunrise_json(defVal),
            choices: choices,
            min: typeof d.min === "number" ? d.min : null,
            max: typeof d.max === "number" ? d.max : null,
            step: typeof d.step === "number" ? d.step : null,
            restart_needed: Boolean(d.restartNeeded)
        });
    }
    return '{"defs":' + JSON.stringify(defs) + ',"values":{' + values.join() + "}}";
})()
"#;

        let raw = self
            .runtime
            .js_host()
            .eval_plugin_script(plugin_id, probe)
            .ok()?;
        let parsed: serde_json::Value = serde_json::from_str(&raw).ok()?;

        let mut defs = Vec::new();
        if let Some(arr) = parsed.get("defs").and_then(serde_json::Value::as_array) {
            for item in arr {
                let key = item
                    .get("key")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                if key.is_empty() {
                    continue;
                }
                let option_type = parse_option_type(
                    item.get("option_type")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("String"),
                );
                let choices = item
                    .get("choices")
                    .and_then(serde_json::Value::as_array)
                    .map(|list| {
                        list.iter()
                            .map(|c| SettingSelectChoice {
                                label: c
                                    .get("label")
                                    .and_then(serde_json::Value::as_str)
                                    .unwrap_or_default()
                                    .to_owned(),
                                value: c
                                    .get("value")
                                    .and_then(serde_json::Value::as_str)
                                    .unwrap_or_default()
                                    .to_owned(),
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let min = item.get("min").and_then(serde_json::Value::as_f64);
                let default_json = item
                    .get("default_json")
                    .and_then(serde_json::Value::as_str)
                    .filter(|json| *json != "null")
                    .map_or_else(|| empty_setting_json(option_type, min), str::to_owned);
                defs.push(PluginSettingDef {
                    key,
                    label: item
                        .get("label")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    description: item
                        .get("description")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    option_type,
                    default_json,
                    choices,
                    min,
                    max: item.get("max").and_then(serde_json::Value::as_f64),
                    step: item.get("step").and_then(serde_json::Value::as_f64),
                    restart_needed: item
                        .get("restart_needed")
                        .and_then(serde_json::Value::as_bool)
                        .unwrap_or(false),
                });
            }
        }

        let mut values = BTreeMap::new();
        if let Some(obj) = parsed.get("values").and_then(serde_json::Value::as_object) {
            for (k, v) in obj {
                values.insert(k.clone(), v.clone());
            }
        }

        values.retain(|key, _| !is_button_setting(&defs, key));
        Some((defs, values))
    }

    pub fn load_wasm_plugin(&self, scopes: &[&str], wasm_path: &Path) -> Result<String, CoreError> {
        let id = self.load_wasm_plugin_unless_disabled(scopes, wasm_path, &[])?;
        self.sync_native_settings_snapshot();
        Ok(id)
    }

    fn load_wasm_plugin_unless_disabled(
        &self,
        scopes: &[&str],
        wasm_path: &Path,
        disabled: &[String],
    ) -> Result<String, CoreError> {
        let bytes = std::fs::read(wasm_path)?;
        let host = self.runtime.wasm_host();
        let mut info = WasmPluginInfo::read(&bytes)?;
        validate_plugin_id(&info.id)?;
        let is_taken = self
            .plugin_sources
            .read()
            .get(&info.id)
            .is_some_and(|source| !source.is_wasm);
        if is_taken {
            return Err(CoreError::Runtime(RuntimeError::Wasm(format!(
                "there already is a plugin with the id {:?}",
                info.id
            ))));
        }
        if info.name.trim().is_empty() {
            info.name.clone_from(&info.id);
        }
        let wanted: Vec<&str> = info.permissions.iter().map(String::as_str).collect();
        let wanted = PermissionBroker::from_scopes(&info.id, &wanted)?.capabilities();
        let mut allowed = PermissionBroker::from_scopes(&info.id, scopes)?.capabilities();
        allowed.extend(self.load_allowed_permissions().remove(&info.id).unwrap_or_default());
        let asks_for: Vec<String> =
            wanted.iter().filter(|scope| !allowed.contains(scope)).cloned().collect();
        let all_scopes: Vec<&str> =
            scopes.iter().copied().chain(wanted.iter().map(String::as_str)).collect();
        let broker = PermissionBroker::from_scopes(&info.id, &all_scopes)?;
        let is_disabled = self.keeps_plugins_off() || disabled.contains(&info.id);
        let enabled = !is_disabled && asks_for.is_empty();
        if enabled {
            host.load_wasm_plugin_bytes(broker.clone(), &bytes)?;
        } else {
            let _ = host.unload_plugin(&info.id);
        }
        if !is_disabled && !asks_for.is_empty() {
            self.save_plugin_disabled(&info.id, true);
            let message = format!(
                "{} needs permissions. Allow them in Sunrise's settings.",
                info.name
            );
            self.bridge.show_notice(NoticeRequest {
                plugin_id: info.id.clone(),
                level: NoticeLevel::Info,
                duration_ms: reading_time_ms(&message),
                message,
            });
        }
        let manifest = PluginManifest {
            id: info.id.clone(),
            name: info.name.clone(),
            version: info.version.clone(),
            description: info.description.clone(),
            authors: vec!["Sunrise".to_owned()],
            entry: wasm_path
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| format!("{}.wasm", info.id)),
            builtin: true,
            is_wasm: true,
            permissions: broker.permissions(),
            subscribed_events: info.events.clone(),
        };
        self.plugin_sources.write().insert(
            manifest.id.clone(),
            LoadedPluginSource {
                path: wasm_path.to_path_buf(),
                manifest: manifest.clone(),
                permission_names: Vec::new(),
                is_wasm: true,
                wasm_scopes: scopes.iter().map(|s| (*s).to_owned()).collect(),
                asks_for,
            },
        );
        let settings_defs = Some(&info.id)
            .filter(|_| enabled)
            .and_then(|id| self.bridge.plugin_settings_schemas(id))
            .unwrap_or_default();
        let mut settings_values = BTreeMap::new();
        for def in &settings_defs {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&def.default_json) {
                settings_values.insert(def.key.clone(), v);
            }
        }
        let saved = match enabled {
            true => plugin_settings::load(self.bridge.storage(), &info.id, &settings_defs),
            false => Default::default(),
        };
        for (k, v) in saved {
            if let Ok(v_json) = serde_json::to_string(&v) {
                let _ = self.runtime.wasm_host().on_setting_change(&info.id, &k, &v_json);
            }
            self.bridge.sync_plugin_setting(&info.id, &k, v.clone());
            settings_values.insert(k, v);
        }
        {
            let mut drawer = self.bridge.gpui().drawer.lock();
            drawer.plugins.retain(|p| p.manifest.id != manifest.id);
            drawer.plugins.push(DrawerPluginEntry {
                manifest: manifest.clone(),
                enabled,
                settings_defs,
                settings_values,
            });
        }
        {
            let mut list = self.loaded_manifests.write();
            list.retain(|m| m.id != manifest.id);
            list.push(manifest);
        }
        Ok(info.id)
    }

    pub fn load_wasm_plugins_from_dir(&self, dir: &Path) -> Result<Vec<String>, CoreError> {
        let mut loaded = Vec::new();
        if !dir.is_dir() {
            return Ok(loaded);
        }
        let disabled = self.load_string_set_config(CONFIG_DISABLED_PLUGINS);
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("wasm") {
                continue;
            }
            match self.load_wasm_plugin_unless_disabled(&["ui:slots", "commands"], &path, &disabled) {
                Ok(id) => loaded.push(id),
                Err(err) => {
                    tracing::warn!(path = %path.display(), error = %err, "failed to load wasm plugin");
                }
            }
        }
        let mut allowed = self.load_allowed_permissions();
        if allowed.keys().any(|id| !loaded.contains(id)) {
            allowed.retain(|id, _| loaded.contains(id));
            self.save_allowed_permissions(&allowed);
        }
        if !loaded.is_empty() {
            self.sync_native_settings_snapshot();
        }
        Ok(loaded)
    }

    pub fn load_theme_file(&self, path: &Path, enabled: bool) -> Result<LoadedThemeInfo, CoreError> {
        let info = self.load_theme_file_inner(path, enabled)?;
        self.sync_native_settings_snapshot();
        Ok(info)
    }

    fn load_theme_file_inner(
        &self,
        path: &Path,
        enabled: bool,
    ) -> Result<LoadedThemeInfo, CoreError> {
        let source = theme_files::read_css(path)?;
        self.load_theme(path, &source, enabled)
    }

    fn load_theme(
        &self,
        path: &Path,
        source: &str,
        enabled: bool,
    ) -> Result<LoadedThemeInfo, CoreError> {
        let file_name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("theme.css");
        let is_legacy = file_name.ends_with(".theme.css") && !file_name.ends_with(".sunrise.css");
        let id = theme_files::theme_id(path);

        let (sheet, name, author, description) = if is_legacy {
            let compiled = import_legacy_theme(source, &id, None, path.parent());
            let name = compiled
                .metadata
                .name
                .clone()
                .unwrap_or_else(|| id.clone());
            let author = compiled.metadata.author.clone();
            let desc = compiled.metadata.description.clone();
            (compiled, name, author, desc)
        } else {
            let about = extract_theme_metadata(source);
            let name = about.name.clone().unwrap_or_else(|| id.clone());
            let author = about.author.clone().or_else(|| Some("Sunrise".to_owned()));
            let desc = about.description.clone();
            let opts = CompileOptions {
                id: &id,
                default_layer: LayerOrder::Theme,
                base_dir: path.parent(),
                metadata: Some(about),
                ..CompileOptions::default()
            };
            (compile_stylesheet_with_options(source, &opts), name, author, desc)
        };
        let info = LoadedThemeInfo {
            id: id.clone(),
            name: name.clone(),
            author: author.clone(),
            description: description.clone(),
            is_legacy,
            rule_count: sheet.rules.len(),
            has_wallpaper: sheet.wallpaper.is_some(),
            diagnostics: theme_files::notes_on(source, &sheet),
        };

        self.bridge.upsert_stylesheet_with_enabled(sheet, enabled)?;
        {
            let mut drawer = self.bridge.gpui().drawer.lock();
            drawer.themes.retain(|t| t.id != id);
            drawer.themes.push(DrawerThemeEntry {
                id: id.clone(),
                name,
                author,
                description,
                enabled,
                is_legacy,
                diagnostics: info.diagnostics.clone(),
            });
        }
        {
            let mut list = self.loaded_themes.write();
            list.retain(|t| t.id != id);
            list.push(info.clone());
        }
        Ok(info)
    }

    pub fn load_themes_from_dir(
        &self,
        dir: &Path,
        enable_first_sunrise: bool,
    ) -> Result<Vec<LoadedThemeInfo>, CoreError> {
        let mut results = Vec::new();
        if !dir.is_dir() {
            return Ok(results);
        }
        let files = theme_files::css_files(dir)?;
        let persisted_themes = self.load_string_set_config(CONFIG_ENABLED_THEMES);
        let mut enabled_any = false;
        for path in files {
            let file_name = path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or_default();
            let theme_id = theme_files::theme_id(&path);
            let is_sunrise = file_name.ends_with(".sunrise.css");
            let persisted_on = persisted_themes.contains(&theme_id);
            let enable = persisted_on || (enable_first_sunrise && is_sunrise && !enabled_any);
            if enable {
                enabled_any = true;
            }
            results.push(self.load_theme_file_inner(&path, enable)?);
        }
        if !results.is_empty() {
            self.sync_native_settings_snapshot();
        }
        Ok(results)
    }

    pub fn start_stylesheet_watcher(
        &self,
        sources: Vec<WatchSource>,
        debounce: Duration,
    ) -> Result<(), CoreError> {
        if sources.is_empty() {
            return Ok(());
        }
        let gpui = self.bridge.gpui().clone();
        let watcher = StylesheetWatcher::start(
            sources,
            debounce,
            Some(Arc::new(move |evt| {
                if evt.error.is_some() || evt.stylesheets.is_empty() {
                    return;
                }
                let _ = gpui.upsert_stylesheets(evt.stylesheets);
            })),
        )?;
        let initial = (*watcher.stylesheets_snapshot()).clone();
        self.bridge.gpui().upsert_stylesheets(initial)?;
        *self.stylesheet_watcher.lock() = Some(watcher);
        Ok(())
    }

    pub fn reload_watched_stylesheets_now(&self) -> Result<Option<u64>, CoreError> {
        let guard = self.stylesheet_watcher.lock();
        let Some(watcher) = guard.as_ref() else {
            return Ok(None);
        };
        let evt = watcher.reload_now()?;
        Ok(Some(evt.compile_us))
    }

    pub fn process_gateway_event_ref(
        &self,
        event: GatewayEventRef<'_>,
    ) -> GatewayInterceptOutcome {
        self.bridge.dispatch_inbound_gateway_ref(event)
    }

    pub fn process_gateway_event(
        &self,
        event: &GatewayEvent,
    ) -> (GatewayInterceptOutcome, Option<GatewayEvent>) {
        self.bridge.dispatch_inbound_gateway(event)
    }

    pub fn read_login_event(&self, name: &str, json: &str) {
        self.bridge.read_login_event(name, json);
    }

    pub fn process_rest_request(
        &self,
        caller: &str,
        host: Option<&str>,
        request: &RestRequest,
    ) -> RestHookOutcome {
        self.bridge
            .rest_pipeline()
            .run_request_hooks_for_host(caller, host, request)
    }

    pub fn execute_command(
        &self,
        input: &str,
        channel_id: Option<Snowflake>,
        guild_id: Option<Snowflake>,
    ) -> Result<Option<CommandResult>, CoreError> {
        Ok(self.runtime.execute_command(input, channel_id, guild_id)?)
    }

    pub fn evaluate_slot(
        &self,
        slot_id: &str,
        target_id: Snowflake,
    ) -> Vec<SlotEvalResult> {
        self.runtime.slots().evaluate_slot(
            slot_id,
            target_id,
            Some(self.bridge.shadow_store().as_ref()),
        )
    }

    pub fn refresh_drawer_diagnostics(&self, boot_phase: BootPhase, live_bytes: i64) {
        let (caps, quarantined_hooks) = {
            let locators = self.bridge.gpui().locators.read();
            (locators.caps(), locators.crashed_hooks())
        };
        let tel_stats = self.bridge.telemetry_blocker().stats();
        let crash_reports = tel_stats.crash_reports + tel_stats.sentry;
        let analytics_blocks = blocked_analytics_count();
        let guard_blocks = blocked_telemetry_count();
        let slots = self.bridge.gpui().slots.slot_diagnostics();
        let mut drawer = self.bridge.gpui().drawer.lock();
        drawer.diagnostics = DiagnosticsSnapshot {
            caps,
            boot_stage: self.boot_stage,
            boot_phase,
            quarantined_hooks,
            slots,
            allocator_live_bytes: live_bytes,
            build_version: self.build_version.clone(),
            telemetry_shield_enabled: tel_stats.enabled && is_telemetry_guard_enabled(),
            unblocked_analytics: unblocked_analytics(),
            blocked_telemetry_requests: (tel_stats.total + analytics_blocks)
                .saturating_sub(crash_reports),
            blocked_crash_reports: (crash_reports + guard_blocks)
                .saturating_sub(analytics_blocks),
        };
    }

    pub fn sync_native_settings_snapshot(&self) {
        self.snapshot_sync_count.fetch_add(1, Ordering::Relaxed);
        let tel_stats = self.bridge.telemetry_blocker().stats();
        let guard_blocks = blocked_telemetry_count();
        let categories = self.plugin_categories.read().clone();
        let catalog_index = self.marketplace.cached_index_arc();
        let (plugins, themes, installed_ids) = {
            let drawer = self.bridge.gpui().drawer.lock();
            let installed_ids: Vec<String> =
                drawer.plugins.iter().map(|p| p.manifest.id.clone()).collect();
            let plugins: Vec<NativePluginRow> = drawer
                .plugins
                .iter()
                .map(|p| {
                    let cat = categories
                        .get(&p.manifest.id)
                        .cloned()
                        .or_else(|| {
                            catalog_index
                                .as_deref()
                                .and_then(|idx| catalog_category(idx, &p.manifest.id))
                        })
                        .unwrap_or_else(|| infer_plugin_category(&p.manifest.id).to_owned());
                    let settings = p
                        .settings_defs
                        .iter()
                        // Only the plugin itself can draw these.
                        .filter(|def| {
                            !matches!(
                                def.option_type,
                                SettingOptionType::Component | SettingOptionType::Custom
                            )
                        })
                        .map(|def| {
                            let val = p.settings_values.get(&def.key);
                            let bool_value = match def.option_type {
                                SettingOptionType::Boolean => Some(
                                    val.and_then(serde_json::Value::as_bool)
                                        .or_else(|| {
                                            serde_json::from_str::<bool>(&def.default_json).ok()
                                        })
                                        .unwrap_or(false),
                                ),
                                _ => None,
                            };
                            let text_value = match val {
                                Some(serde_json::Value::Null) => String::new(),
                                Some(serde_json::Value::String(s)) => s.clone(),
                                Some(other) => other.to_string(),
                                None => serde_json::from_str::<String>(&def.default_json)
                                    .unwrap_or_else(|_| def.default_json.clone()),
                            };
                            let select_options: Vec<(String, String)> = def
                                .choices
                                .iter()
                                .map(|c| (c.value.clone(), c.label.clone()))
                                .collect();
                            let selected_value = if !select_options.is_empty() {
                                text_value.clone()
                            } else {
                                String::new()
                            };
                            let is_number = matches!(
                                def.option_type,
                                SettingOptionType::Number | SettingOptionType::Integer
                            );
                            let has_range = def.min.is_some() && def.max.is_some();
                            let slider = match def.option_type {
                                SettingOptionType::Slider
                                | SettingOptionType::Number
                                | SettingOptionType::Integer
                                    if has_range || !is_number =>
                                {
                                    let cur = val
                                        .and_then(serde_json::Value::as_f64)
                                        .or_else(|| serde_json::from_str::<f64>(&def.default_json).ok())
                                        .unwrap_or(def.min.unwrap_or(0.0));
                                    let min = def.min.unwrap_or(0.0);
                                    let max = def.max.unwrap_or(100.0).max(min);
                                    let step = def.step.unwrap_or(1.0).max(0.01);
                                    Some((cur as f32, min as f32, max as f32, step as f32))
                                }
                                _ => None,
                            };
                            NativePluginSettingItem {
                                key: def.key.clone(),
                                label: def.label.clone(),
                                description: def.description.clone(),
                                bool_value,
                                text_value,
                                select_options,
                                selected_value,
                                slider,
                                numeric: is_number && !has_range,
                                is_action: def.option_type == SettingOptionType::Button,
                                is_secret: def.option_type == SettingOptionType::Secret,
                            }
                        })
                        .collect();
                    NativePluginRow {
                        id: p.manifest.id.clone(),
                        name: p.manifest.name.clone(),
                        version: p.manifest.version.clone(),
                        description: p.manifest.description.clone(),
                        category: cat,
                        enabled: p.enabled,
                        asks_for: self.permissions_to_allow(&p.manifest.id),
                        settings,
                    }
                })
                .collect();
            let themes = drawer
                .themes
                .iter()
                .map(|t| NativeThemeRow {
                    id: t.id.clone(),
                    name: t.name.clone(),
                    description: t.description.clone().unwrap_or_default(),
                    enabled: t.enabled,
                    notes: t.diagnostics.iter().map(theme_files::note_text).collect(),
                })
                .collect();
            (plugins, themes, installed_ids)
        };
        let mut records: BTreeMap<String, InstalledPluginRecord> = self
            .marketplace
            .list_installed()
            .unwrap_or_default()
            .into_iter()
            .map(|r| (r.id.clone(), r))
            .collect();
        let mut marketplace_rows: Vec<NativeMarketplaceEntry> = catalog_index
            .as_deref()
            .map(|idx| {
                idx.plugins
                    .iter()
                    .map(|e| {
                        let record = records.remove(&e.id);
                        let installed =
                            record.is_some() || installed_ids.iter().any(|id| id == &e.id);
                        let new_version = record
                            .as_ref()
                            .filter(|r| self.is_outdated(r, e))
                            .map(|_| e.version.clone());
                        let authors = e
                            .display_authors()
                            .into_iter()
                            .map(|a| NativeAuthorBadge {
                                name: a.name,
                                role: a.role,
                            })
                            .collect();
                        let (version, sha256) = record.map_or_else(
                            || (e.version.clone(), e.sha256.clone()),
                            |r| (r.version, r.sha256),
                        );
                        NativeMarketplaceEntry {
                            id: e.id.clone(),
                            name: e.name.clone(),
                            version,
                            new_version,
                            description: e.description.clone(),
                            readme_markdown: e.readme_markdown.clone(),
                            category: e.category.as_str().to_owned(),
                            authors,
                            discord_server: e.discord_server.clone(),
                            permissions: e.permissions.clone(),
                            new_hosts: self.new_hosts(e),
                            sha256,
                            source_path: e.source_path.clone(),
                            released_at: e.released_at.clone(),
                            installed,
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();
        // These are no longer in the catalog, but whoever has them must be able to remove them.
        marketplace_rows.extend(records.into_values().map(|record| {
            let plugin = plugins.iter().find(|p| p.id == record.id);
            NativeMarketplaceEntry {
                description: plugin.map(|p| p.description.clone()).unwrap_or_default(),
                category: plugin.map_or_else(
                    || infer_plugin_category(&record.id).to_owned(),
                    |p| p.category.clone(),
                ),
                permissions: self.known_permissions(&record.id),
                id: record.id,
                name: record.name,
                version: record.version,
                sha256: record.sha256,
                installed: true,
                ..Default::default()
            }
        }));
        let marketplace_status = self.marketplace_status.read().clone();
        update_native_settings_snapshot(NativeSettingsPageSnapshot {
            build_version: self.build_version.clone(),
            updates_plugins: self.updates_plugins(),
            can_theme_colors: sunrise_gpui::theme_colors::can_change_colors(),
            telemetry_shield_enabled: tel_stats.enabled && is_telemetry_guard_enabled(),
            blocked_telemetry_count: tel_stats.total + guard_blocks,
            quarantined_count: self.features_off,
            plugins,
            marketplace: marketplace_rows,
            themes,
            marketplace_status,
        });
    }

    pub fn handle_native_settings_action(&self, action: &NativeSettingsAction) {
        self.handle_native_settings_action_inner(action, None);
    }

    fn handle_native_settings_action_inner(
        &self,
        action: &NativeSettingsAction,
        offload: Option<WasmDispatch<'_>>,
    ) {
        match action {
            NativeSettingsAction::TogglePlugin {
                plugin_id,
                next_enabled,
            } => {
                let asked = self.permissions_to_allow(plugin_id);
                if *next_enabled && !asked.is_empty() {
                    let mut allowed = self.load_allowed_permissions();
                    allowed.entry(plugin_id.clone()).or_default().extend(asked);
                    self.save_allowed_permissions(&allowed);
                }
                self.apply_drawer_command_inner(
                    &DrawerCommand::TogglePlugin {
                        plugin_id: plugin_id.clone(),
                        enabled: *next_enabled,
                    },
                    offload,
                );
            }
            NativeSettingsAction::TogglePluginSetting {
                plugin_id,
                key,
                next_value,
            } => {
                let val_json = if *next_value { "true" } else { "false" };
                self.apply_drawer_command_inner(
                    &DrawerCommand::UpdatePluginSetting {
                        plugin_id: plugin_id.clone(),
                        key: key.clone(),
                        value_json: val_json.to_owned(),
                    },
                    offload,
                );
                let (defs, vals) = self.sync_plugin_settings_from_js(plugin_id);
                let mut drawer = self.bridge.gpui().drawer.lock();
                if let Some(entry) = drawer.plugins.iter_mut().find(|p| p.manifest.id == *plugin_id)
                {
                    if !defs.is_empty() {
                        entry.settings_defs = defs;
                    }
                    entry.settings_values.insert(
                        key.clone(),
                        serde_json::Value::Bool(*next_value),
                    );
                    for (k, v) in vals {
                        entry.settings_values.entry(k).or_insert(v);
                    }
                }
            }
            NativeSettingsAction::UpdatePluginSetting {
                plugin_id,
                key,
                value_json,
            } => {
                self.apply_drawer_command_inner(
                    &DrawerCommand::UpdatePluginSetting {
                        plugin_id: plugin_id.clone(),
                        key: key.clone(),
                        value_json: value_json.clone(),
                    },
                    offload,
                );
                let (defs, vals) = self.sync_plugin_settings_from_js(plugin_id);
                let parsed_val = serde_json::from_str::<serde_json::Value>(value_json).ok();
                let mut drawer = self.bridge.gpui().drawer.lock();
                if let Some(entry) = drawer.plugins.iter_mut().find(|p| p.manifest.id == *plugin_id)
                {
                    if !defs.is_empty() {
                        entry.settings_defs = defs;
                    }
                    if let Some(v) = parsed_val {
                        entry.settings_values.insert(key.clone(), v);
                    }
                    for (k, v) in vals {
                        entry.settings_values.entry(k).or_insert(v);
                    }
                }
            }
            NativeSettingsAction::RunPluginAction { plugin_id, key } => {
                self.run_plugin_action_inner(plugin_id, key, offload);
            }
            NativeSettingsAction::ResetPluginSettings { plugin_id } => {
                let defaults: Vec<(String, String)> = {
                    let drawer = self.bridge.gpui().drawer.lock();
                    drawer
                        .plugins
                        .iter()
                        .find(|p| p.manifest.id == *plugin_id)
                        .map(|p| {
                            p.settings_defs
                                .iter()
                                .filter(|d| d.option_type != SettingOptionType::Button)
                                .map(|d| (d.key.clone(), d.default_json.clone()))
                                .collect()
                        })
                        .unwrap_or_default()
                };
                let offload_wasm = offload.is_some() && self.runtime.is_wasm_plugin(plugin_id);
                for (key, default_json) in &defaults {
                    if let Ok(val) = serde_json::from_str::<serde_json::Value>(default_json) {
                        self.bridge.sync_plugin_setting(plugin_id, key, val);
                    }
                    self.typed_servers.note(self.bridge.storage(), plugin_id, key, default_json);
                    if !offload_wasm {
                        let _ = self
                            .runtime
                            .js_host()
                            .notify_setting_change(plugin_id, key, default_json);
                        let _ = self
                            .runtime
                            .wasm_host()
                            .on_setting_change(plugin_id, key, default_json);
                    }
                }
                self.save_plugin_settings(plugin_id);
                if offload_wasm {
                    if let Some(dispatch) = offload {
                        let pid = plugin_id.clone();
                        let reset_pairs = defaults.clone();
                        dispatch.submit(plugin_id, "reset plugin settings", move |session, _| {
                            for (key, default_json) in reset_pairs {
                                let _ = session
                                    .runtime
                                    .wasm_host()
                                    .on_setting_change(&pid, &key, &default_json);
                            }
                        });
                    }
                }
                let (defs, vals) = self.sync_plugin_settings_from_js(plugin_id);
                let mut drawer = self.bridge.gpui().drawer.lock();
                if let Some(entry) = drawer.plugins.iter_mut().find(|p| p.manifest.id == *plugin_id)
                {
                    if !defs.is_empty() {
                        entry.settings_defs = defs;
                    }
                    for (key, default_json) in defaults {
                        if let Ok(val) = serde_json::from_str::<serde_json::Value>(&default_json) {
                            entry.settings_values.insert(key, val);
                        }
                    }
                    for (k, v) in vals {
                        entry.settings_values.entry(k).or_insert(v);
                    }
                }
            }
            NativeSettingsAction::ToggleTheme {
                theme_id,
                next_enabled,
            } => {
                self.apply_drawer_command(&DrawerCommand::ToggleTheme {
                    theme_id: theme_id.clone(),
                    enabled: *next_enabled,
                });
            }
            NativeSettingsAction::OpenThemesFolder => {
                crate::diagnostics::open_folder(&self.themes_folder());
                return;
            }
            NativeSettingsAction::SetPluginAutoUpdate { is_on } => {
                let value = if *is_on { "true" } else { "false" };
                if let Err(err) = self.bridge.storage().configs.set(CONFIG_UPDATE_PLUGINS, value) {
                    tracing::warn!(error = %err, "could not save whether plugins update");
                }
                self.sync_native_settings_snapshot();
            }
            NativeSettingsAction::InstallMarketplacePlugin { plugin_id, hosts } => {
                let request = self.begin_marketplace_install(plugin_id, hosts);
                let package = self.fetch_marketplace_package(plugin_id);
                self.finish_marketplace_install(plugin_id, request, &package);
            }
            NativeSettingsAction::UninstallMarketplacePlugin { plugin_id } => {
                match self.uninstall_marketplace_plugin(plugin_id) {
                    Ok(_) => set_settings_error_banner(None),
                    Err(err) => {
                        tracing::warn!(plugin = %plugin_id, error = %err, "marketplace uninstall failed");
                        set_settings_error_banner(Some(format!("Uninstall failed: {err}")));
                    }
                }
            }
            NativeSettingsAction::RefreshMarketplace => match self.refresh_marketplace() {
                Ok(_) => set_settings_error_banner(None),
                Err(err) => set_settings_error_banner(Some(format!("Refresh failed: {err}"))),
            },
            NativeSettingsAction::OpenMarketplace => {
                self.refresh_old_marketplace();
                return;
            }
            NativeSettingsAction::CloseCustomModal {
                plugin_id,
                on_close,
                ..
            } => {
                if let Some(handler_id) = on_close {
                    self.run_plugin_handler_inner(plugin_id, *handler_id, UiEvent::Dismiss, offload);
                }
            }
            NativeSettingsAction::OpenSafeModeDrawer => {
                self.bridge.gpui().open_drawer_live();
                return;
            }
            NativeSettingsAction::ProduceDiagnostics { with_log } => {
                self.produce_diagnostics(*with_log);
                return;
            }
            NativeSettingsAction::StartElementPicker => {
                self.apply_drawer_command(&DrawerCommand::StartElementPicker);
                return;
            }
        }
        self.sync_native_settings_snapshot();
    }

    fn produce_diagnostics(&self, with_log: bool) {
        let (level, message) = match crate::diagnostics::save(self, with_log) {
            Ok(path) => {
                if !sunrise_abi::is_sandbox_isolated() {
                    crate::diagnostics::show_in_explorer(&path);
                }
                let folder = path.parent().and_then(Path::file_name).unwrap_or_default();
                let folder = folder.to_string_lossy();
                let message = if with_log {
                    format!("Saved to {folder}. Read it before you share it")
                } else {
                    format!("Saved the diagnostics report to {folder}")
                };
                (NoticeLevel::Info, message)
            }
            Err(err) => {
                tracing::warn!(error = %err, "could not save the diagnostics report");
                (NoticeLevel::Error, "Could not save the diagnostics report".to_owned())
            }
        };
        self.bridge.show_notice(NoticeRequest {
            plugin_id: "sunrise".to_owned(),
            level,
            message,
            duration_ms: 0,
        });
    }

    fn reset_quarantine(&self) {
        let wait = LAUNCHER_SAVES_WITHIN.saturating_sub(self.started_at.elapsed());
        let data_dir = self.data_dir.clone();
        let bridge = self.bridge.clone();
        std::thread::spawn(move || {
            std::thread::sleep(wait);
            let is_reset = resolve_launcher_exe().is_some_and(|launcher| {
                Command::new(launcher)
                    .arg("reset-quarantine")
                    .arg("--data-dir")
                    .arg(data_dir)
                    .creation_flags(CREATE_NO_WINDOW.0)
                    .status()
                    .is_ok_and(|status| status.success())
            });
            let (level, message) = if is_reset {
                (NoticeLevel::Info, "The features that were turned off come back at the next start")
            } else {
                (NoticeLevel::Error, "Could not turn the features on again")
            };
            bridge.show_notice(NoticeRequest {
                plugin_id: "sunrise".to_owned(),
                level,
                message: message.to_owned(),
                duration_ms: 0,
            });
        });
    }

    pub(crate) fn boot_stage(&self) -> BootStage {
        self.boot_stage
    }

    pub(crate) fn keeps_plugins_off(&self) -> bool {
        self.boot_stage >= BootStage::PartialSafeMode
    }

    pub(crate) fn build_version(&self) -> &str {
        &self.build_version
    }

    pub(crate) fn run_ui_job(&self, job: &UiJob) {
        self.run_ui_job_inner(job, None);
    }

    pub(crate) fn run_ui_job_with_offload(self: &Arc<Self>, job: &UiJob, offload: &WasmOffload) {
        self.run_ui_job_inner(
            job,
            Some(WasmDispatch {
                session: self,
                offload,
            }),
        );
    }

    fn run_ui_job_inner(&self, job: &UiJob, offload: Option<WasmDispatch<'_>>) {
        match job {
            UiJob::SettingsAction(action) => {
                self.handle_native_settings_action_inner(action, offload);
            }
            UiJob::InstallPackage {
                plugin_id,
                request,
                package,
            } => self.finish_marketplace_install(plugin_id, *request, package),
            UiJob::DrawerCommand(command) => self.apply_drawer_command_inner(command, offload),
            UiJob::ChatbarClick {
                plugin_id,
                button_id,
                handler_id,
            } => self.handle_chatbar_button_click_for_plugin_inner(
                plugin_id,
                button_id,
                *handler_id,
                offload,
            ),
            UiJob::PluginClick(handler_id) => self.handle_plugin_click_inner(*handler_id, offload),
            UiJob::RunCommand(command) => self.run_typed_command_inner(command, offload),
            UiJob::PluginEvent(event) => self.dispatch_plugin_event_inner(event, offload),
            UiJob::OverlayEvents => self.drain_and_dispatch_ui_events_inner(offload),
            UiJob::DroppedRequest(request) => {
                // It is gone already, whatever the plugins answer.
                if let Err(err) = self.runtime.dispatch_rest_request(request) {
                    tracing::warn!(error = %err, path = %request.path, "rest request hook failed");
                }
            }
            UiJob::LoadedMessages => self.dispatch_loaded_messages(),
            UiJob::RemovedMessage { channel_id, id } => {
                self.bridge.tell_removed_message(*channel_id, *id);
            }
            UiJob::ShowsActivity(state) => self.runtime.js_host().notify_shows_activity(*state),
            UiJob::RefreshSnapshot => self.sync_native_settings_snapshot(),
            UiJob::PluginTimers => self.run_plugin_timers(),
            UiJob::CheckMessage(message) => self.check_message(message),
            UiJob::MessageVerdict { run, turn, verdict } => {
                self.take_verdict(*run, *turn, verdict);
            }
            UiJob::MessageTimeout(run) => self.end_message_time(*run),
        }
    }

    pub fn take_loaded_message(&self, json: &str) {
        if self.bridge.queue_loaded_message(json) {
            self.queue_ui_job(UiJob::LoadedMessages);
        }
    }

    pub fn tell_removed_message(&self, channel_id: Snowflake, id: Snowflake) {
        self.queue_ui_job(UiJob::RemovedMessage { channel_id, id });
        self.bridge.wait_for_told_delete(id, TELL_REMOVED_TIMEOUT);
    }

    fn dispatch_loaded_messages(&self) {
        for page in self.bridge.take_loaded_messages().chunks(LOADED_MESSAGES_PER_CALL) {
            self.runtime.js_host().dispatch_loaded_messages(page);
        }
    }

    fn run_plugin_timers(&self) {
        let host = self.runtime.js_host();
        for (plugin_id, timer_id) in host.due_timers(Instant::now()) {
            let (_, has_changed) = self.saving_plugin_settings(&plugin_id, || {
                host.run_timer(&plugin_id, timer_id);
            });
            if has_changed {
                self.refresh_plugin_settings_shown(&plugin_id);
            }
        }
        for plugin_id in host.plugins_with_answers() {
            let (_, has_changed) = self.saving_plugin_settings(&plugin_id, || {
                host.answer_promises(&plugin_id);
            });
            if has_changed {
                self.refresh_plugin_settings_shown(&plugin_id);
            }
        }
        host.ring_timer_alarm();
        self.retry_slow_plugins(Instant::now());
    }

    /// Does `job` in the background, or right away if there is no UI to keep responsive.
    pub fn queue_ui_job(&self, job: UiJob) {
        match self.ui_worker.get() {
            Some(worker) => worker.push(job),
            None => self.run_ui_job(&job),
        }
    }

    /// Opening something is left to the UI thread, everything else is queued.
    fn queue_settings_action(&self, action: NativeSettingsAction) {
        match action {
            NativeSettingsAction::OpenSafeModeDrawer
            | NativeSettingsAction::StartElementPicker => {
                self.handle_native_settings_action(&action);
            }
            _ => self.queue_ui_job(UiJob::SettingsAction(action)),
        }
    }

    pub fn queue_drawer_command(&self, command: DrawerCommand) {
        match command {
            DrawerCommand::StartElementPicker
            | DrawerCommand::CloseDrawer
            | DrawerCommand::UpdateWallpaper { .. } => self.apply_drawer_command(&command),
            _ => self.queue_ui_job(UiJob::DrawerCommand(command)),
        }
    }

    /// Returns false if the queued jobs took longer than `timeout`.
    pub fn wait_for_ui_jobs(&self, timeout: Duration) -> bool {
        self.ui_worker
            .get()
            .is_none_or(|worker| worker.wait_until_idle(timeout))
    }

    pub fn handle_chatbar_button_click(&self, button_id: &str, handler_id: Option<HandlerId>) {
        let Some(hid) = handler_id else {
            return;
        };
        if let Some((owner, local_hid)) = self.bridge.resolve_host_handler(hid) {
            if self
                .bridge
                .gpui()
                .chatbar
                .list_buttons()
                .iter()
                .any(|b| b.plugin_id == owner && b.id == button_id)
            {
                self.send_event_to_plugin(&owner, local_hid, UiEvent::Click);
                self.refresh_plugin_settings_shown(&owner);
                return;
            }
        }
        let mut matches = self
            .bridge
            .gpui()
            .chatbar
            .list_buttons()
            .into_iter()
            .filter(|b| b.id == button_id);
        let Some(btn) = matches.next() else {
            return;
        };
        if matches.next().is_some() {
            return;
        }
        self.handle_chatbar_button_click_for_plugin(&btn.plugin_id, button_id, Some(hid));
    }

    pub fn handle_chatbar_button_click_for_plugin(
        &self,
        plugin_id: &str,
        button_id: &str,
        handler_id: Option<HandlerId>,
    ) {
        self.handle_chatbar_button_click_for_plugin_inner(plugin_id, button_id, handler_id, None);
    }

    fn handle_chatbar_button_click_for_plugin_inner(
        &self,
        plugin_id: &str,
        button_id: &str,
        handler_id: Option<HandlerId>,
        offload: Option<WasmDispatch<'_>>,
    ) {
        let Some(hid) = handler_id else {
            return;
        };
        let Some((owner, local_hid)) = self.resolve_handler(Some(plugin_id), hid) else {
            return;
        };
        let owned = self
            .bridge
            .gpui()
            .chatbar
            .list_buttons()
            .into_iter()
            .any(|b| b.plugin_id == owner && b.id == button_id);
        if !owned {
            return;
        }
        if let Some(dispatch) = offload
            && self.runtime.is_wasm_plugin(&owner)
        {
            let owner_owned = owner.clone();
            dispatch.submit(&owner, "chat bar click", move |session, offload| {
                if let Err(err) =
                    session
                        .runtime
                        .dispatch_ui_event(&owner_owned, local_hid, UiEvent::Click)
                {
                    tracing::warn!(
                        plugin_id = %owner_owned,
                        handler_id = local_hid,
                        error = %err,
                        "a plugin could not handle an event"
                    );
                }
                offload.push_ui_job(UiJob::RefreshSnapshot);
            });
            return;
        }
        self.send_event_to_plugin(&owner, local_hid, UiEvent::Click);
        self.refresh_plugin_settings_shown(&owner);
    }

    fn run_typed_command_inner(&self, typed: &TypedCommand, offload: Option<WasmDispatch<'_>>) {
        let Some(command) = self.runtime.find_command(&typed.text) else {
            return finish_command(typed, AfterCommand::Keep, || {});
        };
        if let Some(dispatch) = offload
            && self.runtime.is_wasm_plugin(&command.plugin_id)
        {
            let command_owned = command.clone();
            let typed_owned = typed.clone();
            let submitted =
                dispatch.try_submit(&command.plugin_id, "slash command", move |session, _| {
                    let after = session.run_command(&command_owned, &typed_owned);
                    let bridge = session.bridge.clone();
                    finish_command(&typed_owned, after, move || {
                        bridge.show_notice(NoticeRequest {
                            plugin_id: command_owned.plugin_id,
                            level: NoticeLevel::Error,
                            message: format!(
                                "Discord did not send the message of /{}",
                                command_owned.name
                            ),
                            duration_ms: 0,
                        });
                    });
                });
            if submitted.is_err() {
                finish_command(typed, AfterCommand::Keep, || {});
            }
            return;
        }
        let after = self.run_command(&command, typed);
        let bridge = self.bridge.clone();
        finish_command(typed, after, move || {
            bridge.show_notice(NoticeRequest {
                plugin_id: command.plugin_id,
                level: NoticeLevel::Error,
                message: format!("Discord did not send the message of /{}", command.name),
                duration_ms: 0,
            });
        });
    }

    fn run_command(&self, command: &CommandDef, typed: &TypedCommand) -> AfterCommand {
        let guild_id = self
            .bridge
            .shadow_store()
            .get_channel(typed.channel_id)
            .and_then(|channel| channel.guild_id);
        let (result, has_changed) = self.saving_plugin_settings(&command.plugin_id, || {
            self.runtime
                .execute_command(&typed.text, Some(typed.channel_id), guild_id)
        });
        if has_changed {
            self.refresh_plugin_settings_shown(&command.plugin_id);
        }
        let failed = |message: String| CommandResult {
            ok: false,
            reply_text: Some(message),
            send_content: None,
        };
        let result = match result {
            Ok(Some(result)) => result,
            Ok(None) => return AfterCommand::Keep,
            Err(RuntimeError::Command(message)) => failed(message),
            Err(err) => {
                tracing::warn!(error = %err, command = %command.name, "slash command failed");
                failed(format!("/{} failed: {err}", command.name))
            }
        };
        if let Some(message) = result.reply_text.filter(|text| !text.trim().is_empty()) {
            self.bridge.show_notice(NoticeRequest {
                plugin_id: command.plugin_id.clone(),
                level: match result.ok {
                    true => NoticeLevel::Info,
                    false => NoticeLevel::Error,
                },
                duration_ms: reading_time_ms(&message),
                message,
            });
        }
        match result.send_content.filter(|text| !text.trim().is_empty()) {
            _ if !result.ok => AfterCommand::Keep,
            Some(content) => AfterCommand::Send(content),
            None => AfterCommand::Clear,
        }
    }

    pub fn resolve_handler_owner(&self, handler_id: HandlerId) -> Option<String> {
        if let Some((owner, _)) = self.bridge.resolve_host_handler(handler_id) {
            return Some(owner);
        }
        if let Some(owner) = self.bridge.resolve_unique_local_handler_owner(handler_id) {
            return Some(owner);
        }
        if let Some(owner) = lookup_handler_owner(handler_id) {
            return Some(owner);
        }
        let mut chatbar_matches = self
            .bridge
            .gpui()
            .chatbar
            .list_buttons()
            .into_iter()
            .filter(|b| b.handler_id == Some(handler_id))
            .map(|b| b.plugin_id);
        if let Some(first) = chatbar_matches.next() {
            if chatbar_matches.next().is_none() {
                return Some(first);
            }
            return None;
        }
        let mut section_matches = self
            .bridge
            .plugin_settings_sections()
            .into_iter()
            .filter(|section| {
                section
                    .nodes
                    .iter()
                    .any(|n| n.on_click == Some(handler_id) || n.on_change == Some(handler_id))
            })
            .map(|section| section.plugin_id);
        if let Some(first) = section_matches.next() {
            if section_matches.next().is_none() {
                return Some(first);
            }
            return None;
        }
        None
    }

    fn resolve_handler(
        &self,
        plugin_id: Option<&str>,
        handler_id: HandlerId,
    ) -> Option<(String, HandlerId)> {
        let explicit_plugin = plugin_id.filter(|p| !p.is_empty());
        if let Some((owner, local_hid)) = self.bridge.resolve_host_handler(handler_id) {
            if let Some(expected) = explicit_plugin {
                if expected != owner {
                    return None;
                }
            }
            return Some((owner, local_hid));
        }
        if let Some(owner) = explicit_plugin {
            return Some((owner.to_owned(), handler_id));
        }
        self.resolve_handler_owner(handler_id)
            .map(|owner| (owner, handler_id))
    }

    fn dispatch_plugin_event_inner(
        &self,
        event: &OwnedUiEvent,
        offload: Option<WasmDispatch<'_>>,
    ) {
        self.run_plugin_handler_inner(
            &event.plugin_id,
            event.handler_id,
            event.event.clone(),
            offload,
        );
    }

    fn run_plugin_handler_inner(
        &self,
        plugin_id: &str,
        handler_id: HandlerId,
        event: UiEvent,
        offload: Option<WasmDispatch<'_>>,
    ) {
        let Some((owner, local_hid)) = self.resolve_handler(Some(plugin_id), handler_id) else {
            return;
        };
        if let Some(dispatch) = offload
            && self.runtime.is_wasm_plugin(&owner)
        {
            let owner_owned = owner.clone();
            dispatch.submit(&owner, "plugin event", move |session, _| {
                if let Err(err) = session
                    .runtime
                    .dispatch_ui_event(&owner_owned, local_hid, event)
                {
                    tracing::warn!(
                        plugin_id = %owner_owned,
                        handler_id = local_hid,
                        error = %err,
                        "a plugin could not handle an event"
                    );
                }
            });
            return;
        }
        if self.send_event_to_plugin(&owner, local_hid, event) {
            self.refresh_plugin_settings_shown(&owner);
        }
    }

    pub fn drain_and_dispatch_ui_events(&self) {
        self.drain_and_dispatch_ui_events_inner(None);
    }

    fn drain_and_dispatch_ui_events_inner(&self, offload: Option<WasmDispatch<'_>>) {
        for (handler_id, event) in self.bridge.gpui().drain_ui_events() {
            if let Some((owner, local_hid)) = self.resolve_handler(None, handler_id) {
                if let Some(dispatch) = offload
                    && self.runtime.is_wasm_plugin(&owner)
                {
                    let owner_owned = owner.clone();
                    dispatch.submit(&owner, "overlay events", move |session, _| {
                        let _ = session
                            .runtime
                            .dispatch_ui_event(&owner_owned, local_hid, event);
                    });
                } else {
                    let _ = self.runtime.dispatch_ui_event(&owner, local_hid, event);
                }
            }
        }
    }

    pub fn handle_plugin_click(&self, handler_id: HandlerId) {
        self.handle_plugin_click_inner(handler_id, None);
    }

    fn handle_plugin_click_inner(&self, handler_id: HandlerId, offload: Option<WasmDispatch<'_>>) {
        let mut changed_owners = BTreeSet::new();
        if let Some((owner, local_hid)) = self.resolve_handler(None, handler_id) {
            if let Some(dispatch) = offload
                && self.runtime.is_wasm_plugin(&owner)
            {
                let owner_owned = owner.clone();
                dispatch.submit(&owner, "plugin click", move |session, _| {
                    let _ = session
                        .runtime
                        .dispatch_ui_event(&owner_owned, local_hid, UiEvent::Click);
                });
            } else {
                let (_, has_changed) = self.saving_plugin_settings(&owner, || {
                    let _ = self
                        .runtime
                        .dispatch_ui_event(&owner, local_hid, UiEvent::Click);
                });
                if has_changed {
                    changed_owners.insert(owner);
                }
            }
        }
        for (drained_handler_id, event) in self.bridge.gpui().drain_ui_events() {
            if let Some((owner, local_hid)) = self.resolve_handler(None, drained_handler_id) {
                if let Some(dispatch) = offload
                    && self.runtime.is_wasm_plugin(&owner)
                {
                    let owner_owned = owner.clone();
                    dispatch.submit(&owner, "plugin click", move |session, _| {
                        let _ = session
                            .runtime
                            .dispatch_ui_event(&owner_owned, local_hid, event);
                    });
                } else {
                    let (_, has_changed) = self.saving_plugin_settings(&owner, || {
                        let _ = self
                            .runtime
                            .dispatch_ui_event(&owner, local_hid, event);
                    });
                    if has_changed {
                        changed_owners.insert(owner);
                    }
                }
            }
        }
        if !changed_owners.is_empty() {
            for owner in changed_owners {
                self.sync_plugin_settings_to_drawer(&owner);
            }
            self.sync_native_settings_snapshot();
        }
    }

    pub fn install_global_ui_callbacks(self: &Arc<Self>) {
        if self.ui_worker.get().is_none() {
            match UiWorker::start(Arc::downgrade(self)) {
                Ok(worker) => {
                    let _ = self.ui_worker.set(worker);
                }
                Err(err) => {
                    tracing::warn!(error = %err, "UI work will run on the UI thread");
                }
            }
        }
        if let Some(worker) = self.ui_worker.get() {
            self.runtime.js_host().set_timer_alarm(worker.timer_alarm());
        }
        let weak = Arc::downgrade(self);
        register_native_settings_action_callback(move |action| {
            if let Some(session) = weak.upgrade() {
                session.queue_settings_action(action);
            }
        });
        let weak = Arc::downgrade(self);
        register_chatbar_click_callback(move |plugin_id, button_id, handler_id| {
            if let Some(session) = weak.upgrade() {
                session.queue_ui_job(UiJob::ChatbarClick {
                    plugin_id: plugin_id.to_owned(),
                    button_id: button_id.to_owned(),
                    handler_id,
                });
            }
        });
        register_command_host(Arc::new(SessionCommands(Arc::downgrade(self))));
        let weak = Arc::downgrade(self);
        register_fit_menu_items(move |target, items| match weak.upgrade() {
            Some(session) => session.fit_menu_items(target, items),
            None => (target, Vec::new()),
        });
        let weak = Arc::downgrade(self);
        register_plugin_click_callback(move |handler_id| {
            if let Some(session) = weak.upgrade() {
                session.queue_ui_job(UiJob::PluginClick(handler_id));
            }
        });
        let weak = Arc::downgrade(self);
        register_owned_ui_event_sink(move |event| {
            if let Some(session) = weak.upgrade() {
                session.queue_ui_job(UiJob::PluginEvent(event));
            }
        });
        let weak = Arc::downgrade(self);
        set_dropped_request_callback(move |method, path| {
            if let Some(session) = weak.upgrade() {
                session.queue_ui_job(UiJob::DroppedRequest(RestRequest {
                    method,
                    path: path.to_owned(),
                    headers: BTreeMap::new(),
                    body: None,
                }));
            }
        });
        let weak = Arc::downgrade(&self.bridge);
        sunrise_hooks::cached_servers::set_cached_row_callback(move |row| {
            if let Some(bridge) = weak.upgrade() {
                bridge.take_cached_row(row);
            }
        });
        let weak = Arc::downgrade(self);
        sunrise_hooks::set_loaded_message_callback(move |json| {
            if let Some(session) = weak.upgrade() {
                session.take_loaded_message(json);
            }
        });
        let weak = Arc::downgrade(self);
        sunrise_hooks::set_removed_message_callback(move |channel_id, id| {
            if let Some(session) = weak.upgrade() {
                session.tell_removed_message(channel_id, id);
            }
        });
        let weak = Arc::downgrade(self);
        register_shows_activity_callback(move |state| {
            if let Some(session) = weak.upgrade() {
                session.queue_ui_job(UiJob::ShowsActivity(state));
            }
        });
        let weak = Arc::downgrade(self);
        register_before_exit_callback(move || {
            if let Some(session) = weak.upgrade() {
                if !session.wait_for_ui_jobs(EXIT_FLUSH_TIMEOUT) {
                    tracing::warn!("Discord closed before every Sunrise change was saved");
                }
            }
        });
        let weak = Arc::downgrade(self);
        register_setting_bind_mutator(move |plugin_id, key, value_json| {
            if let Some(session) = weak.upgrade() {
                session.queue_settings_action(NativeSettingsAction::UpdatePluginSetting {
                    plugin_id: plugin_id.to_owned(),
                    key: key.to_owned(),
                    value_json: value_json.to_owned(),
                });
            }
        });
    }

    pub fn tick_ui_frame(
        &self,
        viewport_w: f32,
        viewport_h: f32,
        pixels_per_point: f32,
        now_ms: u64,
        delta_ms: u32,
        bounds_tree: &BoundsTreeSnapshot,
    ) -> FrameStepOutput {
        if self.bridge.gpui().drawer.lock().open {
            let live_bytes = sunrise_hooks::global_allocator()
                .map(|a| a.read_live_bytes() as i64)
                .unwrap_or(0);
            self.refresh_drawer_diagnostics(BootPhase::Healthy, live_bytes);
        }

        let bridge = self.bridge.clone();
        let output = self.bridge.gpui().tick_frame(
            viewport_w,
            viewport_h,
            pixels_per_point,
            now_ms,
            delta_ms,
            bounds_tree,
            &move |plugin_id, slot_id, sf, eval| {
                bridge.with_template_context(plugin_id, slot_id, sf, eval);
            },
        );

        for cmd in &output.drawer_commands {
            self.apply_drawer_command(cmd);
        }

        self.drain_and_dispatch_ui_events();
        output
    }

    fn load_string_set_config(&self, key: &str) -> Vec<String> {
        self.bridge
            .storage()
            .configs
            .get(key)
            .ok()
            .flatten()
            .and_then(|raw| serde_json::from_str::<Vec<String>>(&raw).ok())
            .unwrap_or_default()
    }

    fn save_string_set_config(&self, key: &str, values: &[String]) {
        if let Ok(raw) = serde_json::to_string(values) {
            let _ = self.bridge.storage().configs.set(key, &raw);
        }
    }

    fn save_plugin_disabled(&self, plugin_id: &str, is_disabled: bool) {
        let mut disabled = self.load_string_set_config(CONFIG_DISABLED_PLUGINS);
        disabled.retain(|id| id != plugin_id);
        if is_disabled {
            disabled.push(plugin_id.to_owned());
        }
        self.save_string_set_config(CONFIG_DISABLED_PLUGINS, &disabled);
    }

    fn load_allowed_permissions(&self) -> BTreeMap<String, Vec<String>> {
        let saved = self.bridge.storage().configs.get(CONFIG_ALLOWED_PERMISSIONS);
        saved
            .ok()
            .flatten()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default()
    }

    fn save_allowed_permissions(&self, allowed: &BTreeMap<String, Vec<String>>) {
        if let Ok(raw) = serde_json::to_string(allowed) {
            let _ = self.bridge.storage().configs.set(CONFIG_ALLOWED_PERMISSIONS, &raw);
        }
    }

    fn permissions_to_allow(&self, plugin_id: &str) -> Vec<String> {
        let sources = self.plugin_sources.read();
        sources.get(plugin_id).map(|source| source.asks_for.clone()).unwrap_or_default()
    }

    fn sync_input_router_flags(&self) {
        let _ = self.bridge.gpui().sync_post_command_state(false);
    }

    fn start_js_plugin(
        &self,
        manifest: &PluginManifest,
        permission_names: &[String],
        source: &str,
    ) -> Result<(), RuntimeError> {
        let plugin_id = manifest.id.clone();
        self.menu_filters.forget(&plugin_id);
        let mut broker = PermissionBroker::from_manifest(manifest);
        if manifest.permissions.contains(PluginPermission::REST_SEND) {
            broker = broker.with_rest_write(true);
        }
        if manifest.permissions.contains(PluginPermission::EXTERNAL_FETCH) {
            broker = self.allow_servers(broker, permission_names)?;
        }
        let started = self
            .runtime
            .load_js_plugin_with_broker(manifest.clone(), broker, source, &manifest.entry);
        if matches!(started, Err(RuntimeError::Timeout { .. })) {
            let due = self.slow_plugins.plan_retry(&plugin_id, Instant::now());
            tracing::warn!(plugin = %plugin_id, will_retry = due.is_some(), "the plugin was too slow to start");
            self.ring_for_slow_plugins();
        } else {
            self.slow_plugins.forget(&plugin_id);
        }
        started
    }

    fn ring_for_slow_plugins(&self) {
        if let (Some(worker), Some(due)) = (self.ui_worker.get(), self.slow_plugins.next_due()) {
            worker.timer_alarm()(due);
        }
    }

    pub fn retry_slow_plugins(&self, now: Instant) {
        for plugin_id in self.slow_plugins.due(now) {
            let was_due_at = self.slow_plugins.due_at(&plugin_id);
            if self.reload_plugin_from_source(&plugin_id) {
                tracing::info!(plugin = %plugin_id, "the plugin started after all");
            } else if self.slow_plugins.due_at(&plugin_id) == was_due_at {
                self.slow_plugins.forget(&plugin_id);
            }
            self.sync_native_settings_snapshot();
        }
        self.ring_for_slow_plugins();
    }

    fn reload_plugin_from_source(&self, plugin_id: &str) -> bool {
        let Some(src) = self.plugin_sources.read().get(plugin_id).cloned() else {
            return false;
        };
        if src.is_wasm {
            let scope_refs: Vec<&str> = src.wasm_scopes.iter().map(String::as_str).collect();
            return self.load_wasm_plugin(&scope_refs, &src.path).is_ok()
                && self.permissions_to_allow(plugin_id).is_empty();
        }
        let Ok(code) = std::fs::read_to_string(&src.path) else {
            return false;
        };
        if self.runtime.js_host().loaded_plugin_ids().iter().any(|id| id == plugin_id) {
            if self.runtime.js_host().reload_plugin(plugin_id, &code, &src.manifest.entry).is_ok() {
                let (defs, vals) = self.sync_plugin_settings_from_js(plugin_id);
                let mut drawer = self.bridge.gpui().drawer.lock();
                if let Some(entry) = drawer.plugins.iter_mut().find(|p| p.manifest.id == plugin_id) {
                    entry.enabled = true;
                    entry.settings_defs = defs;
                    entry.settings_values = vals;
                }
                return true;
            }
            return false;
        }
        if self.start_js_plugin(&src.manifest, &src.permission_names, &code).is_ok() {
            let (defs, vals) = self.sync_plugin_settings_from_js(plugin_id);
            let mut drawer = self.bridge.gpui().drawer.lock();
            if let Some(entry) = drawer.plugins.iter_mut().find(|p| p.manifest.id == plugin_id) {
                entry.enabled = true;
                entry.settings_defs = defs;
                entry.settings_values = vals;
            }
            return true;
        }
        false
    }

    fn is_plugin_action(&self, plugin_id: &str, key: &str) -> bool {
        let drawer = self.bridge.gpui().drawer.lock();
        drawer
            .plugins
            .iter()
            .find(|p| p.manifest.id == plugin_id)
            .and_then(|p| p.settings_defs.iter().find(|d| d.key == key))
            .is_some_and(|d| d.option_type == SettingOptionType::Button)
    }

    /// Presses a button among a plugin's settings. Plugins hear of it as a change of that
    /// setting, but nothing is stored, or the button would press itself on the next start.
    fn run_plugin_action_inner(
        &self,
        plugin_id: &str,
        key: &str,
        offload: Option<WasmDispatch<'_>>,
    ) {
        self.notify_setting_change_maybe_offload(plugin_id, key, "true", offload);
        let (defs, vals) = self.sync_plugin_settings_from_js(plugin_id);
        let mut drawer = self.bridge.gpui().drawer.lock();
        if let Some(entry) = drawer
            .plugins
            .iter_mut()
            .find(|p| p.manifest.id == plugin_id)
        {
            if !defs.is_empty() {
                entry.settings_defs = defs;
                entry.settings_values = vals;
            }
        }
    }

    fn notify_setting_change_maybe_offload(
        &self,
        plugin_id: &str,
        key: &str,
        value_json: &str,
        offload: Option<WasmDispatch<'_>>,
    ) {
        if let Some(dispatch) = offload
            && self.runtime.is_wasm_plugin(plugin_id)
        {
            let pid = plugin_id.to_owned();
            let k = key.to_owned();
            let v = value_json.to_owned();
            dispatch.submit(plugin_id, "setting change", move |session, _| {
                let _ = session.runtime.wasm_host().on_setting_change(&pid, &k, &v);
            });
            return;
        }
        let _ = self.runtime.notify_setting_change(plugin_id, key, value_json);
    }

    pub fn apply_drawer_command(&self, cmd: &DrawerCommand) {
        self.apply_drawer_command_inner(cmd, None);
    }

    fn apply_drawer_command_inner(&self, cmd: &DrawerCommand, offload: Option<WasmDispatch<'_>>) {
        match cmd {
            DrawerCommand::ApplyQuickCss { css } => {
                let sheet = compile_stylesheet_with_options(
                    css,
                    &CompileOptions {
                        id: theme_files::QUICK_CSS,
                        default_layer: LayerOrder::User,
                        base_dir: Some(self.data_dir()),
                        load_fonts: false,
                        ..CompileOptions::default()
                    },
                );
                let _ = self.bridge.upsert_stylesheet(sheet);
                if let Err(err) = std::fs::write(self.quick_css_file(), css) {
                    tracing::warn!(error = %err, "could not save the QuickCSS");
                }
            }
            DrawerCommand::ToggleTheme { theme_id, enabled } => {
                let _ = self.bridge.set_stylesheet_enabled(theme_id, *enabled);
                let mut enabled_ids = Vec::new();
                {
                    let mut drawer = self.bridge.gpui().drawer.lock();
                    for t in &mut drawer.themes {
                        if t.id == *theme_id {
                            t.enabled = *enabled;
                        }
                        if t.enabled {
                            enabled_ids.push(t.id.clone());
                        }
                    }
                }
                self.save_string_set_config(CONFIG_ENABLED_THEMES, &enabled_ids);
            }
            DrawerCommand::UpdatePluginSetting {
                plugin_id,
                key,
                ..
            } if self.is_plugin_action(plugin_id, key) => {
                self.run_plugin_action_inner(plugin_id, key, offload);
            }
            DrawerCommand::UpdatePluginSetting {
                plugin_id,
                key,
                value_json,
            } => {
                if let Ok(val) = serde_json::from_str::<serde_json::Value>(value_json) {
                    self.bridge.sync_plugin_setting(plugin_id, key, val);
                    self.typed_servers.note(self.bridge.storage(), plugin_id, key, value_json);
                    self.save_plugin_settings(plugin_id);
                }
                self.notify_setting_change_maybe_offload(plugin_id, key, value_json, offload);
            }
            DrawerCommand::UpdateWallpaper { opacity, blur_px } => {
                {
                    let mut wl = self.bridge.gpui().underlay.write();
                    wl.opacity = *opacity;
                    wl.blur_px = *blur_px;
                    wl.dirty = true;
                }
                let _ = self.bridge.gpui().dcomp.lock().set_underlay_blur_radius(*blur_px);
            }
            DrawerCommand::StartElementPicker => {
                self.bridge.gpui().drawer.lock().set_open(false);
                self.bridge.gpui().picker.lock().set_active(true);
            }
            DrawerCommand::CloseDrawer => {
                self.bridge.gpui().drawer.lock().set_open(false);
            }
            DrawerCommand::TogglePlugin { plugin_id, enabled } => {
                let is_running = *enabled && self.reload_plugin_from_source(plugin_id);
                if !is_running {
                    if !enabled {
                        self.slow_plugins.forget(plugin_id);
                        let _ = self.runtime.unload_plugin(plugin_id);
                    }
                    let mut drawer = self.bridge.gpui().drawer.lock();
                    if let Some(entry) = drawer
                        .plugins
                        .iter_mut()
                        .find(|p| p.manifest.id == *plugin_id)
                    {
                        entry.enabled = false;
                    }
                }
                let is_waiting = self.slow_plugins.is_waiting(plugin_id);
                self.save_plugin_disabled(plugin_id, !is_running && !is_waiting);
            }
            DrawerCommand::ReloadPlugin { plugin_id } => {
                let _ = self.reload_plugin_from_source(plugin_id);
            }
            DrawerCommand::ResetQuarantine => self.reset_quarantine(),
        }
        self.sync_input_router_flags();
        self.sync_native_settings_snapshot();
    }

    pub fn shutdown(&self) {
        *self.stylesheet_watcher.lock() = None;
        *self.themes_watcher.lock() = None;
    }
}

#[derive(Clone, Copy)]
struct WasmDispatch<'a> {
    session: &'a Arc<SunriseCoreSession>,
    offload: &'a WasmOffload,
}

impl WasmDispatch<'_> {
    fn submit<F>(&self, plugin_id: &str, job_name: &'static str, work: F)
    where
        F: FnOnce(Arc<SunriseCoreSession>, WasmOffload) + Send + 'static,
    {
        let _ = self.try_submit(plugin_id, job_name, work);
    }

    fn try_submit<F>(
        &self,
        plugin_id: &str,
        job_name: &'static str,
        work: F,
    ) -> Result<(), crate::wasm_executor::WasmEnqueueError>
    where
        F: FnOnce(Arc<SunriseCoreSession>, WasmOffload) + Send + 'static,
    {
        let session = Arc::clone(self.session);
        let offload = self.offload.clone();
        let res = self
            .offload
            .submit(plugin_id.to_owned(), job_name, move || {
                work(session, offload);
            });
        if let Err(err) = &res {
            tracing::warn!(
                plugin_id,
                job = job_name,
                error = %err,
                "could not offload WASM UI job"
            );
        }
        res
    }
}

pub fn parse_permission_names(names: &[String]) -> PluginPermission {
    let mut perms = PluginPermission::empty();
    for raw in names {
        match raw.trim().to_ascii_uppercase().as_str() {
            "STORE_READ" => perms |= PluginPermission::STORE_READ,
            "GATEWAY_LISTEN" => perms |= PluginPermission::GATEWAY_LISTEN,
            "GATEWAY_MUTATE" => perms |= PluginPermission::GATEWAY_MUTATE,
            "GATEWAY_REPLAY" => perms |= PluginPermission::GATEWAY_REPLAY,
            "REST_SEND" => perms |= PluginPermission::REST_SEND,
            "REST_INTERCEPT" => perms |= PluginPermission::REST_INTERCEPT,
            "UI_SLOTS" => perms |= PluginPermission::UI_SLOTS,
            "STYLESHEETS" => perms |= PluginPermission::STYLESHEETS,
            "STORAGE_KV" => perms |= PluginPermission::STORAGE_KV,
            "STORAGE_SECRETS" => perms |= PluginPermission::STORAGE_SECRETS,
            "COMMANDS" => perms |= PluginPermission::COMMANDS,
            "KEYBINDS" => perms |= PluginPermission::KEYBINDS,
            "EXTERNAL_FETCH" => perms |= PluginPermission::EXTERNAL_FETCH,
            "LOCAL_IPC" => perms |= PluginPermission::LOCAL_IPC,
            "MESSAGE_BOX" => perms |= PluginPermission::MESSAGE_BOX,
            "MESSAGE_SEND" => perms |= PluginPermission::MESSAGE_SEND,
            "MEDIA_CONTROL" => perms |= PluginPermission::MEDIA_CONTROL,
            "ACCOUNT_ACTIONS" => perms |= PluginPermission::ACCOUNT_ACTIONS,
            "VOICE_VOLUME" => perms |= PluginPermission::VOICE_VOLUME,
            "ADD_EXPRESSIONS" => perms |= PluginPermission::ADD_EXPRESSIONS,
            "MESSAGE_DELETE" => perms |= PluginPermission::MESSAGE_DELETE,
            _ if is_host(raw) => perms |= PluginPermission::EXTERNAL_FETCH,
            _ => {}
        }
    }
    perms
}

/// What a setting without a default starts as.
fn empty_setting_json(option_type: SettingOptionType, min: Option<f64>) -> String {
    match option_type {
        SettingOptionType::Boolean => "false".to_owned(),
        SettingOptionType::Number | SettingOptionType::Integer | SettingOptionType::Slider => {
            serde_json::Value::from(min.unwrap_or(0.0)).to_string()
        }
        SettingOptionType::String
        | SettingOptionType::Color
        | SettingOptionType::Secret
        | SettingOptionType::Keybind => "\"\"".to_owned(),
        _ => "null".to_owned(),
    }
}

/// Pressing a button is not a value to keep or to bring back.
fn is_button_setting(defs: &[PluginSettingDef], key: &str) -> bool {
    defs.iter()
        .any(|d| d.key == key && d.option_type == SettingOptionType::Button)
}

fn parse_option_type(raw: &str) -> SettingOptionType {
    match raw.trim().to_ascii_lowercase().as_str() {
        "0" | "boolean" => SettingOptionType::Boolean,
        "1" | "string" => SettingOptionType::String,
        "2" | "number" => SettingOptionType::Number,
        "3" | "integer" | "bigint" => SettingOptionType::Integer,
        "4" | "select" => SettingOptionType::Select,
        "5" | "slider" => SettingOptionType::Slider,
        "6" | "component" => SettingOptionType::Component,
        "7" | "custom" => SettingOptionType::Custom,
        "8" | "color" => SettingOptionType::Color,
        "9" | "keybind" => SettingOptionType::Keybind,
        "10" | "secret" => SettingOptionType::Secret,
        "11" | "button" => SettingOptionType::Button,
        _ => SettingOptionType::String,
    }
}

fn infer_plugin_category(plugin_id: &str) -> &'static str {
    match plugin_id {
        "silent-typing" => "Privacy",
        "message-logger" | "translate" => "Chat",
        "platform-indicators" => "Appearance",
        _ => "Utility",
    }
}

fn catalog_category(index: &MarketplaceIndex, plugin_id: &str) -> Option<String> {
    index
        .plugins
        .iter()
        .find(|e| e.id == plugin_id)
        .map(|e| e.category.as_str().to_owned())
}

/// `was_asked` says whether GitHub had the chance to answer.
fn describe_catalog(marketplace: &MarketplaceClient, was_asked: bool) -> String {
    let Some(index) = marketplace.cached_index_arc() else {
        return LOADING_CATALOG.to_owned();
    };
    let source = match (marketplace.last_source(), marketplace.registry_url()) {
        (Some(MarketplaceSource::Remote), _) => "Up to date with GitHub".to_owned(),
        (_, None) => format!("Read from {}", marketplace.local_catalog_dir().display()),
        (Some(MarketplaceSource::Saved), _) if was_asked => {
            "GitHub did not answer, so this is the last known list".to_owned()
        }
        (Some(MarketplaceSource::Saved), _) => "This is the last known list".to_owned(),
        _ if was_asked => {
            "GitHub did not answer, so this is the list that comes with Sunrise".to_owned()
        }
        _ => "This is the list that comes with Sunrise".to_owned(),
    };
    let count = match index.plugins.len() {
        1 => "1 plugin".to_owned(),
        count => format!("{count} plugins"),
    };
    format!("{count}. {source}.")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::SocketAddr;

    #[test]
    fn a_plugin_that_was_removed_while_it_was_fetched_stays_removed() {
        let tmp = tempfile::tempdir().unwrap();
        let mut config = SunriseSessionConfig::headless(tmp.path());
        config.marketplace_dir =
            Some(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../marketplace-all"));
        let session = SunriseCoreSession::new(config).unwrap();
        let is_installed = || session.marketplace.is_installed("quick-reply").unwrap();
        let package = session.fetch_marketplace_package("quick-reply");

        let request = session.begin_marketplace_install("quick-reply", &[]);
        session.uninstall_marketplace_plugin("quick-reply").unwrap();
        session.finish_marketplace_install("quick-reply", request, &package);
        assert!(!is_installed());

        let older = session.begin_marketplace_install("quick-reply", &[]);
        let newer = session.begin_marketplace_install("quick-reply", &[]);
        session.finish_marketplace_install("quick-reply", older, &package);
        assert!(!is_installed());
        session.finish_marketplace_install("quick-reply", newer, &package);
        assert!(is_installed());
    }

    #[test]
    fn cancel_marketplace_install_only_clears_matching_request() {
        let tmp = tempfile::tempdir().unwrap();
        let config = SunriseSessionConfig::headless(tmp.path());
        let session = SunriseCoreSession::new(config).unwrap();

        let first = session.begin_marketplace_install("quick-reply", &[]);
        assert!(session.has_pending_marketplace_install("quick-reply"));
        assert!(session.cancel_marketplace_install("quick-reply", first));
        assert!(!session.has_pending_marketplace_install("quick-reply"));

        let older = session.begin_marketplace_install("quick-reply", &[]);
        let newer = session.begin_marketplace_install("quick-reply", &[]);
        assert!(!session.cancel_marketplace_install("quick-reply", older));
        assert!(session.has_pending_marketplace_install("quick-reply"));
        assert!(session.cancel_marketplace_install("quick-reply", newer));
        assert!(!session.has_pending_marketplace_install("quick-reply"));
    }

    #[test]
    fn refresh_drawer_diagnostics_reads_caps_and_quarantined_hooks_from_190_rva_table() {
        let tmp = tempfile::tempdir().unwrap();
        let config = SunriseSessionConfig::headless(tmp.path());
        let session = SunriseCoreSession::new(config).unwrap();

        let expected_caps = sunrise_abi::SunriseCaps::OVERLAY_DCOMP
            | sunrise_abi::SunriseCaps::NATIVE_DIV_SPLICE
            | sunrise_abi::SunriseCaps::MESSAGE_SLOTS;
        let expected_quarantined = vec![
            "message_slots".to_owned(),
            "settings_sidebar".to_owned(),
        ];

        {
            let mut locators = session.bridge().gpui().locators.write();
            locators.set_caps(expected_caps);
            locators.quarantined_hooks = expected_quarantined.clone();
            for i in 0..190usize {
                locators
                    .rvas
                    .insert(format!("rva_entry_{i:03}"), 0x1000 + (i as u64) * 0x10);
            }
            assert_eq!(locators.rvas.len(), 190);
        }

        session.refresh_drawer_diagnostics(BootPhase::Healthy, 42_000);

        let diag = session.bridge().gpui().drawer.lock().diagnostics.clone();
        assert_eq!(diag.caps, expected_caps);
        assert_eq!(diag.quarantined_hooks, expected_quarantined);
        assert_eq!(diag.boot_phase, BootPhase::Healthy);
        assert_eq!(diag.allocator_live_bytes, 42_000);
    }

    fn make_test_entry(
        id: &str,
        version: &str,
        bundle: &[u8],
        permissions: Vec<String>,
        bundle_loc: &str,
    ) -> MarketplaceEntry {
        MarketplaceEntry {
            id: id.to_owned(),
            name: id.to_owned(),
            version: version.to_owned(),
            author: "Sunrise".to_owned(),
            authors: Vec::new(),
            description: format!("Test plugin {id}"),
            readme_markdown: String::new(),
            category: sunrise_data::MarketplaceCategory::Utility,
            permissions,
            subscribed_events: Vec::new(),
            sha256: sunrise_data::compute_sha256_hex(bundle),
            discord_server: None,
            bundle_path_or_url: bundle_loc.to_owned(),
            assets: Vec::new(),
            min_sunrise_version: "0.1.0".to_owned(),
            source_path: format!("plugins/{id}"),
            released_at: String::new(),
        }
    }

    struct MockRegistryServer {
        addr: SocketAddr,
        index_json: Arc<RwLock<Vec<u8>>>,
        files: Arc<RwLock<HashMap<String, Vec<u8>>>>,
        delays: Arc<RwLock<HashMap<String, Duration>>>,
        index_requests: Arc<AtomicUsize>,
        in_flight: Arc<AtomicUsize>,
        max_in_flight: Arc<AtomicUsize>,
        completions: Arc<Mutex<Vec<String>>>,
        index_arrived: Arc<tokio::sync::Notify>,
        index_gate: Arc<Mutex<Option<Arc<tokio::sync::Notify>>>>,
        shutdown_tx: Option<tokio::sync::oneshot::Sender<()>>,
        rt: tokio::runtime::Runtime,
    }

    impl MockRegistryServer {
        fn start() -> Self {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap();
            let index_json = Arc::new(RwLock::new(Vec::new()));
            let files = Arc::new(RwLock::new(HashMap::new()));
            let delays = Arc::new(RwLock::new(HashMap::new()));
            let index_requests = Arc::new(AtomicUsize::new(0));
            let in_flight = Arc::new(AtomicUsize::new(0));
            let max_in_flight = Arc::new(AtomicUsize::new(0));
            let completions = Arc::new(Mutex::new(Vec::new()));
            let index_arrived = Arc::new(tokio::sync::Notify::new());
            let index_gate: Arc<Mutex<Option<Arc<tokio::sync::Notify>>>> = Arc::new(Mutex::new(None));
            let (shutdown_tx, mut shutdown_rx) = tokio::sync::oneshot::channel::<()>();

            let listener = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
            let addr = listener.local_addr().unwrap();

            let s_index_json = index_json.clone();
            let s_files = files.clone();
            let s_delays = delays.clone();
            let s_index_requests = index_requests.clone();
            let s_in_flight = in_flight.clone();
            let s_max_in_flight = max_in_flight.clone();
            let s_completions = completions.clone();
            let s_index_arrived = index_arrived.clone();
            let s_index_gate = index_gate.clone();

            rt.spawn(async move {
                loop {
                    tokio::select! {
                        _ = &mut shutdown_rx => break,
                        accepted = listener.accept() => {
                            let Ok((stream, _)) = accepted else { break; };
                            let io = hyper_util::rt::TokioIo::new(stream);
                            let index_json = s_index_json.clone();
                            let files = s_files.clone();
                            let delays = s_delays.clone();
                            let index_requests = s_index_requests.clone();
                            let in_flight = s_in_flight.clone();
                            let max_in_flight = s_max_in_flight.clone();
                            let completions = s_completions.clone();
                            let index_arrived = s_index_arrived.clone();
                            let index_gate = s_index_gate.clone();

                            tokio::spawn(async move {
                                let svc = hyper::service::service_fn(move |req: http::Request<hyper::body::Incoming>| {
                                    let index_json = index_json.clone();
                                    let files = files.clone();
                                    let delays = delays.clone();
                                    let index_requests = index_requests.clone();
                                    let in_flight = in_flight.clone();
                                    let max_in_flight = max_in_flight.clone();
                                    let completions = completions.clone();
                                    let index_arrived = index_arrived.clone();
                                    let index_gate = index_gate.clone();

                                    async move {
                                        let path = req.uri().path().to_owned();
                                        if path == "/index.json" {
                                            index_requests.fetch_add(1, Ordering::SeqCst);
                                            index_arrived.notify_one();
                                            let gate = index_gate.lock().clone();
                                            if let Some(gate) = gate {
                                                gate.notified().await;
                                            }
                                            let body = index_json.read().clone();
                                            return Ok::<_, std::convert::Infallible>(
                                                http::Response::builder()
                                                    .status(http::StatusCode::OK)
                                                    .body(http_body_util::Full::new(bytes::Bytes::from(body)))
                                                    .unwrap(),
                                            );
                                        }

                                        let current = in_flight.fetch_add(1, Ordering::SeqCst) + 1;
                                        max_in_flight.fetch_max(current, Ordering::SeqCst);
                                        let delay = delays.read().get(&path).copied().unwrap_or(Duration::ZERO);
                                        if !delay.is_zero() {
                                            tokio::time::sleep(delay).await;
                                        }
                                        let body = files.read().get(&path).cloned();
                                        in_flight.fetch_sub(1, Ordering::SeqCst);
                                        completions.lock().push(path);

                                        let resp = match body {
                                            Some(bytes) => http::Response::builder()
                                                .status(http::StatusCode::OK)
                                                .body(http_body_util::Full::new(bytes::Bytes::from(bytes)))
                                                .unwrap(),
                                            None => http::Response::builder()
                                                .status(http::StatusCode::NOT_FOUND)
                                                .body(http_body_util::Full::new(bytes::Bytes::new()))
                                                .unwrap(),
                                        };
                                        Ok::<_, std::convert::Infallible>(resp)
                                    }
                                });
                                let _ = hyper::server::conn::http1::Builder::new()
                                    .serve_connection(io, svc)
                                    .await;
                            });
                        }
                    }
                }
            });

            Self {
                addr,
                index_json,
                files,
                delays,
                index_requests,
                in_flight,
                max_in_flight,
                completions,
                index_arrived,
                index_gate,
                shutdown_tx: Some(shutdown_tx),
                rt,
            }
        }

        fn registry_url(&self) -> String {
            format!("http://{}/index.json", self.addr)
        }

        fn set_catalog(&self, plugins: Vec<MarketplaceEntry>, files: &[(&str, &[u8])]) {
            let index = MarketplaceIndex {
                schema_version: sunrise_data::MARKETPLACE_SCHEMA_VERSION,
                registry_name: "Test Registry".to_owned(),
                plugins,
            };
            *self.index_json.write() = serde_json::to_vec(&index).unwrap();
            let mut file_map = self.files.write();
            file_map.clear();
            for (path, bytes) in files {
                file_map.insert((*path).to_owned(), (*bytes).to_vec());
            }
        }

        fn reset_metrics(&self) {
            self.in_flight.store(0, Ordering::SeqCst);
            self.max_in_flight.store(0, Ordering::SeqCst);
            self.completions.lock().clear();
        }
    }

    impl Drop for MockRegistryServer {
        fn drop(&mut self) {
            if let Some(tx) = self.shutdown_tx.take() {
                let _ = tx.send(());
            }
        }
    }

    #[test]
    fn refresh_marketplace_releases_catalog_lock_during_network_io() {
        let server = MockRegistryServer::start();
        let bundle = b"export default { name: 'Alpha' };";
        server.set_catalog(
            vec![make_test_entry(
                "alpha",
                "1.0.0",
                bundle,
                vec!["UI_SLOTS".to_owned()],
                "packages/alpha.js",
            )],
            &[("/packages/alpha.js", bundle)],
        );

        let gate = Arc::new(tokio::sync::Notify::new());
        *server.index_gate.lock() = Some(gate.clone());

        let tmp = tempfile::tempdir().unwrap();
        let mut config = SunriseSessionConfig::headless(tmp.path());
        config.registry_url = Some(server.registry_url());
        let session = SunriseCoreSession::new(config).unwrap();

        let arrived = server.index_arrived.clone();
        let leader_session = session.clone();
        let leader = std::thread::spawn(move || leader_session.refresh_marketplace());

        // Wait until the leader is actively blocked inside load_index() network I/O.
        server.rt.block_on(async {
            tokio::time::timeout(Duration::from_secs(5), arrived.notified())
                .await
                .expect("refresh_marketplace did not hit mock server");
        });

        // Requirement 1: catalog_refresh mutex MUST NOT be held during network I/O.
        {
            let guard = session
                .catalog_refresh
                .try_lock()
                .expect("catalog_refresh mutex must not be held during load_index()");
            assert!(guard.in_flight, "in_flight should be true while load_index() runs");
        }

        // refresh_old_marketplace should return immediately without blocking.
        let t0 = Instant::now();
        session.refresh_old_marketplace();
        assert!(
            t0.elapsed() < Duration::from_secs(2),
            "refresh_old_marketplace blocked while refresh was in flight"
        );

        // Concurrent refresh_marketplace joins the active refresh without issuing a second request.
        let follower_session = session.clone();
        let follower = std::thread::spawn(move || follower_session.refresh_marketplace());

        // update_plugins waits on Condvar without holding the mutex.
        let updater_session = session.clone();
        let updater_done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let updater_done_flag = updater_done.clone();
        let updater = std::thread::spawn(move || {
            updater_session.update_plugins();
            updater_done_flag.store(true, Ordering::SeqCst);
        });

        // Give follower and updater time to enter Condvar::wait, then verify lock is still free.
        std::thread::sleep(Duration::from_millis(50));
        assert!(
            session.catalog_refresh.try_lock().is_some(),
            "Condvar waiters must not hold catalog_refresh mutex"
        );
        assert!(
            !updater_done.load(Ordering::SeqCst),
            "update_plugins should wait for active catalog refresh"
        );

        // Unblock the mock server response.
        *server.index_gate.lock() = None;
        gate.notify_waiters();

        assert_eq!(leader.join().unwrap().unwrap(), 1);
        assert_eq!(follower.join().unwrap().unwrap(), 1);
        updater.join().unwrap();
        assert!(updater_done.load(Ordering::SeqCst));
        assert_eq!(
            server.index_requests.load(Ordering::SeqCst),
            1,
            "concurrent refresh_marketplace should join active refresh instead of duplicating request"
        );
        assert!(!session.catalog_refresh.lock().in_flight);
    }

    #[test]
    fn update_plugins_downloads_concurrently_without_head_of_line_blocking() {
        let server = MockRegistryServer::start();
        let ids = ["plugin-slow", "plugin-a", "plugin-b", "plugin-c", "plugin-d"];
        let v1_bundle = b"export default { v: 1 };";
        let v2_bundle = b"export default { v: 2 };";

        let v1_entries: Vec<MarketplaceEntry> = ids
            .iter()
            .map(|id| {
                make_test_entry(
                    id,
                    "1.0.0",
                    v1_bundle,
                    vec!["UI_SLOTS".to_owned()],
                    &format!("packages/{id}.js"),
                )
            })
            .collect();
        let v1_files: Vec<(String, &[u8])> = ids
            .iter()
            .map(|id| (format!("/packages/{id}.js"), v1_bundle.as_slice()))
            .collect();
        let v1_file_refs: Vec<(&str, &[u8])> =
            v1_files.iter().map(|(p, b)| (p.as_str(), *b)).collect();
        server.set_catalog(v1_entries, &v1_file_refs);

        let tmp = tempfile::tempdir().unwrap();
        let mut config = SunriseSessionConfig::headless(tmp.path());
        config.registry_url = Some(server.registry_url());
        let session = SunriseCoreSession::new(config).unwrap();
        session.refresh_marketplace().unwrap();
        for id in ids {
            session.install_marketplace_plugin(id).unwrap();
        }

        // Publish v2.0.0 with one stalled plugin (4s) and 4 healthy plugins (120ms).
        let v2_entries: Vec<MarketplaceEntry> = ids
            .iter()
            .map(|id| {
                make_test_entry(
                    id,
                    "2.0.0",
                    v2_bundle,
                    vec!["UI_SLOTS".to_owned()],
                    &format!("packages/{id}.js"),
                )
            })
            .collect();
        let v2_files: Vec<(String, &[u8])> = ids
            .iter()
            .map(|id| (format!("/packages/{id}.js"), v2_bundle.as_slice()))
            .collect();
        let v2_file_refs: Vec<(&str, &[u8])> =
            v2_files.iter().map(|(p, b)| (p.as_str(), *b)).collect();
        server.set_catalog(v2_entries, &v2_file_refs);
        session.refresh_marketplace().unwrap();

        {
            let mut delays = server.delays.write();
            delays.insert("/packages/plugin-slow.js".to_owned(), Duration::from_secs(4));
            for id in &ids[1..] {
                delays.insert(format!("/packages/{id}.js"), Duration::from_millis(120));
            }
        }
        server.reset_metrics();

        let worker = UiWorker::start(Arc::downgrade(&session)).unwrap();
        let _ = session.ui_worker.set(worker);

        let updater_session = session.clone();
        let updater = std::thread::spawn(move || updater_session.update_plugins());

        let healthy_updated = || {
            let installed = session.marketplace.list_installed().unwrap();
            ids[1..]
                .iter()
                .all(|id| installed.iter().any(|r| r.id == *id && r.version == "2.0.0"))
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        while !healthy_updated() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(healthy_updated(), "healthy plugins were not updated");
        assert!(
            !server
                .completions
                .lock()
                .iter()
                .any(|path| path == "/packages/plugin-slow.js"),
            "healthy plugins were installed only after plugin-slow was downloaded"
        );

        updater.join().unwrap();
        assert!(session.wait_for_ui_jobs(Duration::from_secs(10)));

        let max_in_flight = server.max_in_flight.load(Ordering::SeqCst);
        assert!(
            max_in_flight >= 2,
            "expected concurrent plugin downloads, got max_in_flight={max_in_flight}"
        );
        assert!(
            max_in_flight <= PLUGIN_UPDATE_CONCURRENCY,
            "concurrency exceeded cap: max_in_flight={max_in_flight} > {PLUGIN_UPDATE_CONCURRENCY}"
        );

        let installed = session.marketplace.list_installed().unwrap();
        for id in ids {
            let rec = installed.iter().find(|r| r.id == id).unwrap();
            assert_eq!(rec.version, "2.0.0", "plugin {id} was not updated");
        }
    }

    #[test]
    fn wants_more_permissions_uses_in_memory_sources_and_blocks_new_permissions() {
        let server = MockRegistryServer::start();
        let bundle = b"export default { name: 'PermCheck' };";
        server.set_catalog(
            vec![make_test_entry(
                "perm-check",
                "1.0.0",
                bundle,
                vec!["UI_SLOTS".to_owned()],
                "packages/perm-check.js",
            )],
            &[("/packages/perm-check.js", bundle)],
        );

        let tmp = tempfile::tempdir().unwrap();
        let mut config = SunriseSessionConfig::headless(tmp.path());
        config.registry_url = Some(server.registry_url());
        let session = SunriseCoreSession::new(config).unwrap();
        session.refresh_marketplace().unwrap();
        session.install_marketplace_plugin("perm-check").unwrap();

        // Remove manifest.json from disk to prove wants_more_permissions uses self.plugin_sources.
        let disk_manifest = session
            .marketplace
            .installed_root()
            .join("perm-check")
            .join("manifest.json");
        let saved_manifest = std::fs::read(&disk_manifest).unwrap();
        std::fs::remove_file(&disk_manifest).unwrap();
        assert!(!disk_manifest.exists());

        let same_perms = make_test_entry(
            "perm-check",
            "2.0.0",
            bundle,
            vec!["UI_SLOTS".to_owned()],
            "packages/perm-check.js",
        );
        let added_known = make_test_entry(
            "perm-check",
            "2.0.0",
            bundle,
            vec!["UI_SLOTS".to_owned(), "EXTERNAL_FETCH".to_owned()],
            "packages/perm-check.js",
        );
        let added_unknown = make_test_entry(
            "perm-check",
            "2.0.0",
            bundle,
            vec!["UI_SLOTS".to_owned(), "FUTURE_UNRECOGNIZED_PERM".to_owned()],
            "packages/perm-check.js",
        );

        assert!(
            !session.wants_more_permissions(&same_perms),
            "should allow update with identical permissions from in-memory plugin_sources"
        );
        assert!(
            session.wants_more_permissions(&added_known),
            "should block update requesting a new known permission"
        );
        assert!(
            session.wants_more_permissions(&added_unknown),
            "should block update requesting a new unknown permission"
        );

        // Verify disk fallback when plugin_sources has no entry for the plugin.
        session.plugin_sources.write().remove("perm-check");
        std::fs::write(&disk_manifest, saved_manifest).unwrap();
        assert!(!session.wants_more_permissions(&same_perms));
        assert!(session.wants_more_permissions(&added_known));
    }

    fn update_to(
        session: &Arc<SunriseCoreSession>,
        server: &MockRegistryServer,
        id: &str,
        version: &str,
        permissions: &[&str],
    ) -> String {
        let bundle = format!("export default {{ v: '{version}' }};").into_bytes();
        let file = format!("packages/{id}-{version}.js");
        let permissions = permissions.iter().map(|&name| name.to_owned()).collect();
        let entry = make_test_entry(id, version, &bundle, permissions, &file);
        server.set_catalog(vec![entry], &[(&format!("/{file}"), &bundle)]);
        session.refresh_marketplace().unwrap();
        session.update_plugins();
        assert!(session.wait_for_ui_jobs(Duration::from_secs(10)));
        installed_version(session, id)
    }

    fn installed_version(session: &SunriseCoreSession, id: &str) -> String {
        let installed = session.marketplace.list_installed().unwrap();
        installed.into_iter().find(|r| r.id == id).map(|r| r.version).unwrap_or_default()
    }

    fn install(session: &Arc<SunriseCoreSession>, id: &str, hosts: &[&str]) -> String {
        let hosts = hosts.iter().map(|&host| host.to_owned()).collect();
        let action =
            NativeSettingsAction::InstallMarketplacePlugin { plugin_id: id.to_owned(), hosts };
        session.queue_ui_job(UiJob::SettingsAction(action));
        assert!(session.wait_for_ui_jobs(Duration::from_secs(10)));
        installed_version(session, id)
    }

    #[test]
    fn a_plugin_only_connects_to_servers_that_someone_agreed_to() {
        let server = MockRegistryServer::start();
        let tmp = tempfile::tempdir().unwrap();
        let mut config = SunriseSessionConfig::headless(tmp.path());
        config.registry_url = Some(server.registry_url());
        let session = SunriseCoreSession::new(config).unwrap();
        let _ = session.ui_worker.set(UiWorker::start(Arc::downgrade(&session)).unwrap());
        let update = |version, permissions: &[&str]| {
            update_to(&session, &server, "weather", version, permissions)
        };
        let new_hosts = || {
            let index = session.marketplace.cached_index_arc().unwrap();
            session.new_hosts(&index.plugins[0])
        };

        assert_eq!(update("1.0.0", &["network:one.example.com"]), "");
        assert_eq!(new_hosts(), ["one.example.com"]);
        assert_eq!(install(&session, "weather", &[]), "");
        assert_eq!(install(&session, "weather", &["other.example.com"]), "");
        assert_eq!(install(&session, "weather", &["one.example.com"]), "1.0.0");
        assert!(new_hosts().is_empty());
        assert_eq!(update("1.1.0", &["network:one.example.com"]), "1.1.0");

        let two = ["network:one.example.com", "network:two.example.com"];
        assert_eq!(update("2.0.0", &two), "1.1.0", "nobody was asked");
        assert_eq!(new_hosts(), ["two.example.com"]);
        assert_eq!(install(&session, "weather", &["one.example.com"]), "1.1.0");
        assert_eq!(install(&session, "weather", &["two.example.com"]), "2.0.0");

        for host in ["*.example.com", "10.0.0.1", "cdn.discordapp.com"] {
            let name = format!("network:{host}");
            assert_eq!(update("3.0.0", &[&name]), "2.0.0");
            assert_eq!(install(&session, "weather", &[host]), "2.0.0", "{host} was accepted");
        }
    }

    #[test]
    fn translate_keeps_the_servers_that_it_always_had() {
        let server = MockRegistryServer::start();
        let tmp = tempfile::tempdir().unwrap();
        let mut config = SunriseSessionConfig::headless(tmp.path());
        config.registry_url = Some(server.registry_url());
        let session = SunriseCoreSession::new(config).unwrap();
        let _ = session.ui_worker.set(UiWorker::start(Arc::downgrade(&session)).unwrap());
        let update = |version, permissions: &[&str]| {
            update_to(&session, &server, "translate", version, permissions)
        };
        update("1.0.0", &["EXTERNAL_FETCH"]);
        assert_eq!(install(&session, "translate", &[]), "1.0.0");
        let known = session.known_permissions("translate");
        assert_eq!(hosts_in(&known).count(), 4);

        let declared: Vec<&str> = known.iter().map(String::as_str).collect();
        assert_eq!(update("2.0.0", &declared), "2.0.0");
        let more = [&declared[..], &["network:one.example.com"]].concat();
        assert_eq!(update("3.0.0", &more), "2.0.0");
    }

    #[test]
    fn startup_updates_sync_snapshot_once_per_plugin() {
        let server = MockRegistryServer::start();
        let ids = ["batch-1", "batch-2", "batch-3", "batch-4"];
        let v1_bundle = b"export default { v: 1 };";
        let v2_bundle = b"export default { v: 2 };";

        let v1_entries: Vec<MarketplaceEntry> = ids
            .iter()
            .map(|id| {
                make_test_entry(
                    id,
                    "1.0.0",
                    v1_bundle,
                    vec!["UI_SLOTS".to_owned()],
                    &format!("packages/{id}.js"),
                )
            })
            .collect();
        let v1_files: Vec<(String, &[u8])> = ids
            .iter()
            .map(|id| (format!("/packages/{id}.js"), v1_bundle.as_slice()))
            .collect();
        let v1_file_refs: Vec<(&str, &[u8])> =
            v1_files.iter().map(|(p, b)| (p.as_str(), *b)).collect();
        server.set_catalog(v1_entries, &v1_file_refs);

        let tmp = tempfile::tempdir().unwrap();
        let mut config = SunriseSessionConfig::headless(tmp.path());
        config.registry_url = Some(server.registry_url());
        let session = SunriseCoreSession::new(config).unwrap();
        session.refresh_marketplace().unwrap();
        for id in ids {
            session.install_marketplace_plugin(id).unwrap();
        }

        // Single finish_marketplace_install should sync snapshot once (not twice).
        let single_pkg = session.fetch_marketplace_package("batch-1");
        let single_req = session.begin_marketplace_install("batch-1", &[]);
        let single_before = session.snapshot_sync_count();
        session.finish_marketplace_install("batch-1", single_req, &single_pkg);
        assert_eq!(
            session.snapshot_sync_count() - single_before,
            1,
            "single finish_marketplace_install must sync snapshot once, not twice"
        );

        // Publish v2.0.0 for all 4 plugins.
        let v2_entries: Vec<MarketplaceEntry> = ids
            .iter()
            .map(|id| {
                make_test_entry(
                    id,
                    "2.0.0",
                    v2_bundle,
                    vec!["UI_SLOTS".to_owned()],
                    &format!("packages/{id}.js"),
                )
            })
            .collect();
        let v2_files: Vec<(String, &[u8])> = ids
            .iter()
            .map(|id| (format!("/packages/{id}.js"), v2_bundle.as_slice()))
            .collect();
        let v2_file_refs: Vec<(&str, &[u8])> =
            v2_files.iter().map(|(p, b)| (p.as_str(), *b)).collect();
        server.set_catalog(v2_entries, &v2_file_refs);
        session.refresh_marketplace().unwrap();

        let worker = UiWorker::start(Arc::downgrade(&session)).unwrap();
        let _ = session.ui_worker.set(worker);

        let before = session.snapshot_sync_count();
        session.update_plugins();
        assert!(session.wait_for_ui_jobs(Duration::from_secs(10)));
        let after = session.snapshot_sync_count();

        assert_eq!(
            after - before,
            ids.len() as u64,
            "each startup update must sync the snapshot once"
        );

        let installed = session.marketplace.list_installed().unwrap();
        for id in ids {
            let rec = installed.iter().find(|r| r.id == id).unwrap();
            assert_eq!(rec.version, "2.0.0");
        }
    }

    #[test]
    fn update_plugins_respects_wanted_installs_cancellation_during_parallel_fetch() {
        let server = MockRegistryServer::start();
        let ids = ["cancel-me", "keep-me"];
        let v1_bundle = b"export default { v: 1 };";
        let v2_bundle = b"export default { v: 2 };";

        let make_catalog = |version: &str, bundle: &[u8]| {
            let entries: Vec<MarketplaceEntry> = ids
                .iter()
                .map(|id| {
                    make_test_entry(
                        id,
                        version,
                        bundle,
                        vec!["UI_SLOTS".to_owned()],
                        &format!("packages/{id}.js"),
                    )
                })
                .collect();
            let files: Vec<(String, &[u8])> = ids
                .iter()
                .map(|id| (format!("/packages/{id}.js"), bundle))
                .collect();
            let file_refs: Vec<(&str, &[u8])> =
                files.iter().map(|(p, b)| (p.as_str(), *b)).collect();
            server.set_catalog(entries, &file_refs);
        };

        make_catalog("1.0.0", v1_bundle);
        let tmp = tempfile::tempdir().unwrap();
        let mut config = SunriseSessionConfig::headless(tmp.path());
        config.registry_url = Some(server.registry_url());
        let session = SunriseCoreSession::new(config).unwrap();
        session.refresh_marketplace().unwrap();
        for id in ids {
            session.install_marketplace_plugin(id).unwrap();
        }

        make_catalog("2.0.0", v2_bundle);
        session.refresh_marketplace().unwrap();
        {
            let mut delays = server.delays.write();
            delays.insert("/packages/cancel-me.js".to_owned(), Duration::from_millis(300));
            delays.insert("/packages/keep-me.js".to_owned(), Duration::from_millis(50));
        }

        let worker = UiWorker::start(Arc::downgrade(&session)).unwrap();
        let _ = session.ui_worker.set(worker);

        let updater_session = session.clone();
        let updater = std::thread::spawn(move || updater_session.update_plugins());

        // Wait until both downloads are in flight, then uninstall `cancel-me`.
        let deadline = Instant::now() + Duration::from_secs(5);
        while server.in_flight.load(Ordering::SeqCst) == 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        session.uninstall_marketplace_plugin("cancel-me").unwrap();

        updater.join().unwrap();
        assert!(session.wait_for_ui_jobs(Duration::from_secs(10)));

        assert!(
            !session.marketplace.is_installed("cancel-me").unwrap(),
            "uninstalled plugin must not be reinstalled by an in-flight auto-update"
        );
        let installed = session.marketplace.list_installed().unwrap();
        let kept = installed.iter().find(|r| r.id == "keep-me").unwrap();
        assert_eq!(kept.version, "2.0.0");
    }
}
