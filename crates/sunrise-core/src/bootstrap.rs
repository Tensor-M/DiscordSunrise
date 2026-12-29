use directories::BaseDirs;
use parking_lot::Mutex;
use std::ffi::c_void;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use sunrise_abi::{
    BootPhase, BootStage, LayerOrder, LocatorTable, NoticeLevel, NoticeRequest, OFF_MANA_CHECKBOX_DESC_SIZE,
    OFF_MANA_RADIO_DESC_SIZE, OFF_MANA_SWITCH_DESC_SIZE, OFF_STYLE_SIZE, RVA_ANY_ELEMENT_DROP,
    RVA_DIV_SET_ID_STR, RVA_DIV_SET_TEXT, RVA_GPUI_SVG_INTO_ANY, RVA_GPUI_IMAGE_INTO_ANY, RVA_MANA_SCALE_FADE,
    RVA_GPUI_IMAGE_NEW, RVA_GPUI_SVG_NEW, RVA_LEY_PROGRESS_BAR, RVA_LEY_SPINNER, RVA_LEY_TOOLTIP,
    RVA_MANA_CHECKBOX, RVA_MANA_ICON, RVA_MANA_ICON_INTO_ANY, RVA_MANA_RADIO, RVA_MANA_SWITCH,
    RVA_MANA_TEXT, RVA_SHARED_STRING_INTO_ANY, SunriseCaps, is_sandbox_isolated,
    OFF_INTERACTIVITY_HITBOX, PluginNotifier, RVA_DIV_SET_LABEL, RVA_DIV_SET_TOOLTIP,
};
use sunrise_css::WatchSource;
use sunrise_data::CATALOG_URL;
use sunrise_gpui::chat_edits::is_chat_edits_hook_installed;
use sunrise_gpui::slash_commands::is_slash_commands_hook_installed;
use sunrise_gpui::splicer::{
    LivePhoenixHostOps, NativeComponentFns, PhoenixHostOps, TierAComponentFns,
};
use sunrise_hooks::{
    EntryPointDetour, ProcessLaunchHook, SandboxShield, TelemetryChokePoints, TelemetryGuard,
    VehGuard, current_exe_module_base, is_telemetry_guard_enabled, make_cfg_call_thunk,
    missing_features, prewarm_cfg_call_thunks, resolve_binary_with_report, resolve_telemetry_choke_points,
    restore_entrypoint_prologue, should_enable_telemetry_guard_from_env, unblocked_analytics,
};
use sunrise_runtime::JsHostConfig;
use windows::Win32::Foundation::{BOOL, HMODULE, TRUE};
use windows::Win32::System::LibraryLoader::DisableThreadLibraryCalls;

use crate::hooks_bridge::{
    ActiveHooksBundle, BootStateHandle, load_cached_telemetry_chokes, resolve_host_fn,
    save_cached_telemetry_chokes,
};
use crate::qa_pipe::{QA_CONTROL_PIPE_NAME, QaPipeServer, should_enable_qa_pipe};
use crate::session::{SunriseCoreSession, SunriseSessionConfig};
use crate::updates::watch_for_updates;

const DLL_PROCESS_DETACH: u32 = 0;
const DLL_PROCESS_ATTACH: u32 = 1;

static CORE_MODULE_BASE: AtomicUsize = AtomicUsize::new(0);
static CORE_MODULE_SIZE: AtomicUsize = AtomicUsize::new(0);
static HOST_MODULE_BASE: AtomicUsize = AtomicUsize::new(0);
static ENTRY_EXECUTED: AtomicBool = AtomicBool::new(false);
static ENTRY_DETOUR: OnceLock<Mutex<Option<EntryPointDetour>>> = OnceLock::new();
static ACTIVE_STATE: OnceLock<Mutex<Option<LiveCoreRuntime>>> = OnceLock::new();

pub struct LiveCoreRuntime {
    pub boot_state: Option<Arc<BootStateHandle>>,
    pub hooks: ActiveHooksBundle,
    pub session: Option<Arc<SunriseCoreSession>>,
    pub qa_pipe: Option<QaPipeServer>,
}

pub fn active_session() -> Option<Arc<SunriseCoreSession>> {
    ACTIVE_STATE
        .get()
        .and_then(|cell| cell.lock().as_ref().and_then(|st| st.session.clone()))
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn DllMain(
    hinst: HMODULE,
    reason: u32,
    reserved: *mut c_void,
) -> BOOL {
    sunrise_abi::ffi_guard!(
        "DllMain",
        {
            match reason {
                DLL_PROCESS_ATTACH => {
                    unsafe {
                        let _ = DisableThreadLibraryCalls(hinst);
                    }
                    let dll_base = hinst.0 as usize;
                    CORE_MODULE_BASE.store(dll_base, Ordering::Release);
                    CORE_MODULE_SIZE
                        .store(unsafe { read_pe_image_size(dll_base) }, Ordering::Release);

                    if std::env::var("SUNRISE_SKIP_ENTRYPOINT_HOOK")
                        .map(|v| v == "1")
                        .unwrap_or(false)
                    {
                        return TRUE;
                    }

                    if let Ok(host_base) = current_exe_module_base() {
                        HOST_MODULE_BASE.store(host_base, Ordering::Release);
                        if let Ok(detour) = unsafe {
                            EntryPointDetour::install_for_module(host_base, sunrise_entrypoint_hook)
                        } {
                            let cell = ENTRY_DETOUR.get_or_init(|| Mutex::new(None));
                            *cell.lock() = Some(detour);
                        }
                    }
                    TRUE
                }
                DLL_PROCESS_DETACH => {
                    if reserved.is_null() {
                        if let Some(cell) = ACTIVE_STATE.get() {
                            if let Some(mut live) = cell.lock().take() {
                                if let Some(mut pipe) = live.qa_pipe.take() {
                                    pipe.stop();
                                }
                                if let Some(ref session) = live.session {
                                    session.shutdown();
                                }
                                if let Some(ref bs) = live.boot_state {
                                    bs.set_phase(BootPhase::CleanExit);
                                }
                                live.session = None;
                            }
                        }
                    } else if let Some(cell) = ACTIVE_STATE.get() {
                        if let Some(guard) = cell.try_lock() {
                            if let Some(ref live) = *guard {
                                if let Some(ref bs) = live.boot_state {
                                    bs.set_phase(BootPhase::CleanExit);
                                }
                            }
                        }
                    }
                    TRUE
                }
                _ => TRUE,
            }
        },
        fallback => TRUE
    )
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn sunrise_entrypoint_hook() {
    sunrise_abi::ffi_guard!(
        "sunrise_entrypoint_hook",
        {
            if ENTRY_EXECUTED.swap(true, Ordering::AcqRel) {
                return;
            }
            let _ = restore_entrypoint_prologue();
            run_entrypoint_bootstrap();
        },
        fallback => ()
    )
}

fn run_entrypoint_bootstrap() {
    let data_dir = resolve_sunrise_data_dir();
    init_local_tracing(&data_dir);

    let host_base = {
        let cached = HOST_MODULE_BASE.load(Ordering::Acquire);
        if cached != 0 {
            cached
        } else {
            current_exe_module_base().unwrap_or(0)
        }
    };
    let core_base = CORE_MODULE_BASE.load(Ordering::Acquire);
    let core_size = CORE_MODULE_SIZE.load(Ordering::Acquire);

    let mut boot_handle_opt = BootStateHandle::open_from_env();
    let boot_ptr = boot_handle_opt
        .as_mut()
        .map(BootStateHandle::raw_ptr)
        .unwrap_or(std::ptr::null_mut());
    let boot_state = boot_handle_opt.map(Arc::new);
    if let Some(ref bs) = boot_state {
        bs.set_phase(BootPhase::EntryHook);
    }

    let telemetry_enabled = should_enable_telemetry_guard_from_env();
    let mut hooks = ActiveHooksBundle::default();
    if let Ok(veh) = VehGuard::install(boot_ptr, core_base, core_size, host_base, telemetry_enabled)
    {
        hooks.veh = Some(veh);
    }

    let isolated = is_sandbox_isolated();
    if isolated {
        match unsafe { SandboxShield::install_if_isolated(host_base, None) } {
            Ok(Some(shield)) => {
                hooks.sandbox_shield = Some(shield);
            }
            _ => {
                if let Some(ref bs) = boot_state {
                    bs.set_phase(BootPhase::Crashed);
                }
                std::process::exit(0x534E_5201u32 as i32);
            }
        }
    }

    if telemetry_enabled {
        if let Ok(guard) = unsafe { TelemetryGuard::install(host_base) } {
            hooks.telemetry_guard = Some(guard);
        }
    }

    let launcher_exe = if isolated {
        None
    } else {
        resolve_launcher_exe()
    };
    if let Ok(proc_hook) =
        unsafe { ProcessLaunchHook::install(host_base, launcher_exe, is_telemetry_guard_enabled()) }
    {
        hooks.process_launch = Some(proc_hook);
    }

    let stage = boot_state
        .as_ref()
        .map(|bs| bs.stage())
        .unwrap_or(BootStage::NormalBoot);
    let mut quarantined = boot_state
        .as_ref()
        .map(|bs| bs.quarantined_hooks())
        .unwrap_or_default();

    tracing::info!(
        pid = std::process::id(),
        data_dir = %data_dir.display(),
        isolated,
        telemetry_enabled,
        ?stage,
        quarantined_count = quarantined.len(),
        version = crate::diagnostics::VERSION,
        "{}",
        crate::diagnostics::SESSION_START
    );

    if stage == BootStage::VanillaFallback {
        if let Some(ref bs) = boot_state {
            bs.set_phase(BootPhase::Healthy);
        }
        store_live_runtime(LiveCoreRuntime {
            boot_state,
            hooks,
            session: None,
            qa_pipe: None,
        });
        return;
    }

    let cache_path = data_dir.join("locators.cache.json");
    let choke_cache_path = data_dir.join("telemetry_chokes.cache.json");
    let (mut locators, telemetry_chokes, build_version) = match std::env::current_exe()
        .ok()
        .and_then(|exe| {
            let report = resolve_binary_with_report(&exe, Some(&cache_path)).ok()?;
            Some((exe, report))
        })
    {
        Some((exe, report)) => {
            let blake3 = report
                .locators
                .fingerprint
                .as_ref()
                .map(|fp| fp.sampled_blake3.clone())
                .unwrap_or_default();
            let version = report
                .locators
                .fingerprint
                .as_ref()
                .map(|fp| fp.file_version.clone())
                .unwrap_or_default();
            let cached = report
                .cache_hit
                .then(|| load_cached_telemetry_chokes(&choke_cache_path, &blake3))
                .flatten();
            let chokes = cached.unwrap_or_else(|| {
                let chokes = if report.cache_hit {
                    resolve_telemetry_choke_points(&exe).unwrap_or_default()
                } else {
                    report.telemetry_choke_points
                };
                save_cached_telemetry_chokes(&choke_cache_path, &blake3, &chokes);
                chokes
            });
            (report.locators, chokes, version)
        }
        None => {
            let mut fallback = LocatorTable::default();
            fallback.set_caps(SunriseCaps::tier0());
            (fallback, TelemetryChokePoints::default(), String::new())
        }
    };

    if let Some(ref bs) = boot_state {
        bs.set_phase(BootPhase::LocatorsLoaded);
    }

    for (hook, problem) in &locators.hook_problems {
        tracing::warn!(hook, %problem, "Discord changed what this hook needs, so it stays off");
    }
    quarantined.extend(locators.hook_problems.keys().cloned());
    locators.quarantined_hooks = quarantined.clone();
    let missing = missing_features(&locators);
    if !missing.is_empty() {
        tracing::warn!(features = missing.join(", "), "turned off in this Discord");
    }
    if stage == BootStage::MinimalMode {
        let tier0 = locators.caps() & SunriseCaps::tier0();
        locators.set_caps(tier0);
    }

    hooks.upgrade_telemetry_choke_points(
        host_base,
        &telemetry_chokes,
        boot_state.as_ref(),
        &quarantined,
    );

    if stage != BootStage::MinimalMode && host_base != 0 {
        let all_rva_targets: Vec<usize> = locators
            .rvas
            .values()
            .filter(|&&r| r != 0)
            .map(|&r| host_base.wrapping_add(r as usize))
            .collect();
        if let Err(error) = prewarm_cfg_call_thunks(&all_rva_targets) {
            tracing::warn!(
                %error,
                count = all_rva_targets.len(),
                "failed to prewarm CFG call thunks"
            );
        }
        let _ = ActiveHooksBundle::install_tracking_allocator(host_base, &locators, &quarantined);
    }

    let host_ops = if stage != BootStage::MinimalMode {
        let native_fns = resolve_native_component_fns(host_base, &locators);
        let tier_a_fns = resolve_tier_a_component_fns(host_base, &locators);
        LivePhoenixHostOps::resolve(host_base, &locators)
            .inspect_err(|error| tracing::warn!(%error, "cannot draw in this version of Discord"))
            .ok()
            .and_then(|ops| {
                ops.with_fn_wrapper(make_cfg_call_thunk)
                    .inspect_err(|error| {
                        tracing::warn!(
                            %error,
                            "failed to wrap Phoenix host ops with CFG call thunks; disabling native draw"
                        );
                    })
                    .ok()
            })
            .map(|ops| {
                Arc::new(
                    ops.with_native_components(native_fns)
                        .with_tier_a_components(tier_a_fns),
                ) as Arc<dyn PhoenixHostOps>
            })
    } else {
        None
    };
    if host_ops.is_none() {
        locators.disable_cap(
            SunriseCaps::NATIVE_DIV_SPLICE
                | SunriseCaps::SETTINGS_PAGE
                | SunriseCaps::NODE_RENDER
                | SunriseCaps::TITLE_BAR_UPDATE,
        );
    }

    let enable_proxy = std::env::var("SUNRISE_ENABLE_LOOPBACK_PROXY")
        .map(|v| v == "1")
        .unwrap_or(false);

    // For trying out plugins that are not on GitHub yet.
    let local_catalog = std::env::var_os("SUNRISE_MARKETPLACE_DIR")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from);
    let marketplace_dir = local_catalog
        .clone()
        .or_else(|| discover_marketplace_dir(&data_dir));
    let session_cfg = SunriseSessionConfig {
        data_dir: data_dir.clone(),
        plugins_dist_dir: None,
        wasm_plugins_dir: None,
        themes_dir: None,
        marketplace_dir,
        registry_url: local_catalog.is_none().then(|| CATALOG_URL.to_owned()),
        locators: locators.clone(),
        host_ops,
        rest_transport: None,
        external_fetch: None,
        web_requests: true,
        rpc: None,
        enable_loopback_proxy: enable_proxy,
        upstream_override: None,
        sandbox_mode: isolated,
        telemetry_blocker_enabled: telemetry_enabled,
        live_gateway_replay: true,
        boot_stage: stage,
        build_version,
        js: JsHostConfig::default(),
    };

    let Ok(session) = SunriseCoreSession::new(session_cfg) else {
        if let Some(ref bs) = boot_state {
            bs.set_phase(BootPhase::Crashed);
        }
        store_live_runtime(LiveCoreRuntime {
            boot_state,
            hooks,
            session: None,
            qa_pipe: None,
        });
        return;
    };

    session.bridge().gpui().install_global_singletons();
    if stage != BootStage::MinimalMode && host_base != 0 {
        session
            .bridge()
            .gpui()
            .install_host_motion_and_theme_hooks(host_base, |va| {
                make_cfg_call_thunk(va)
                    .inspect_err(|error| {
                        tracing::warn!(
                            %error,
                            target = format_args!("{va:#x}"),
                            "failed to allocate CFG call thunk for host binding"
                        );
                    })
                    .ok()
            });
    }
    session.install_global_ui_callbacks();

    if let Some(ref bs) = boot_state {
        bs.set_phase(BootPhase::HooksInstalling);
    }

    hooks.install_tier0_hooks(host_base, boot_state.as_ref(), &quarantined, &session);
    if stage != BootStage::MinimalMode {
        hooks.install_tier1_and_tier2_hooks(
            host_base,
            &locators,
            boot_state.as_ref(),
            &quarantined,
            &session,
        );
    }
    let reaches_messages = is_slash_commands_hook_installed() && is_chat_edits_hook_installed();
    session.runtime().js_host().set_messages_in_reach(reaches_messages);

    tracing::info!(
        rva_count = locators.rvas.len(),
        global_count = locators.globals.len(),
        caps = locators.resolved_caps,
        dcomp_iat = hooks.dcomp_iat.len(),
        dwrite_iat = hooks.dwrite_iat.len(),
        peek_message_iat = hooks.peek_message_iat.len(),
        seam1 = hooks.seam1_detours.len(),
        seam3 = hooks.seam3_detours.len(),
        leyline = hooks.leyline_menu_detour.is_some(),
        asset_load = hooks.asset_source_detour.is_some(),
        settings_sidebar_sunrise = hooks.settings_sidebar_detour.is_some(),
        native_settings = hooks.native_settings_detours.len(),
        div_request_layout = hooks.div_request_layout_detour.is_some(),
        div_layout_core = hooks.div_layout_core_detour.is_some(),
        div_prepaint = hooks.div_prepaint_detour.is_some(),
        stateful_div_paint = hooks.stateful_div_paint_detour.is_some(),
        background_focus_iat = hooks.background_focus_iat.len(),
        composer_gift = hooks.composer_gift_detour.is_some(),
        composer_apps = hooks.composer_apps_detour.is_some(),
        chat_commands = hooks.chat_command_detours.len(),
        command_list = hooks.command_list_detour.is_some(),
        command_options = hooks.command_option_detours.len(),
        title_bar = hooks.title_bar_detours.len(),
        volume = hooks.volume_detours.len(),
        menu_translate = hooks.menu_translate_detours.len(),
        expression_menus = hooks.expression_menu_detours.len(),
        drawing_on_nodes = hooks.node_render_detour.is_some(),
        profile_names = hooks.profile_name_detours.iter().flatten().count(),
        avatars = hooks.avatar_detours.len(),
        reaches_messages,
        gateway_single = hooks.gateway_single.is_some(),
        gateway_fallback = hooks.gateway_fallback.is_some(),
        gateway_login = hooks.gateway_login_detours.len(),
        cached_servers = hooks.cached_server_detours.len(),
        http_polls = hooks.http_polls.is_some(),
        http_typing_poll = hooks.http_typing_poll.is_some(),
        action_registrar = hooks.action_registrar.is_some(),
        telemetry_hooks = hooks
            .telemetry_guard
            .as_ref()
            .map(|g| g.installed_hook_count())
            .unwrap_or(0),
        unblocked_analytics = ?unblocked_analytics(),
        process_launch = hooks.process_launch.is_some(),
        "sunrise hooks installed"
    );

    if let Some(ref bs) = boot_state {
        bs.set_phase(BootPhase::RuntimeBoot);
    }

    watch_for_updates(session.bridge().clone(), data_dir.clone());

    let bg_session = session.clone();
    let bg_boot = boot_state.clone();
    let bg_data = data_dir;
    let _ = std::thread::Builder::new()
        .name("sunrise-runtime-boot".to_owned())
        .spawn(move || {
            boot_plugins_and_themes_background(&bg_session, &bg_data, bg_boot.as_ref());
        });

    let qa_pipe = if should_enable_qa_pipe() {
        // A sandboxed Discord runs next to the real one, so it gets a pipe of its own.
        let pipe_name = if isolated {
            format!("{QA_CONTROL_PIPE_NAME}-{}", std::process::id())
        } else {
            QA_CONTROL_PIPE_NAME.to_owned()
        };
        match QaPipeServer::start_named(pipe_name.clone(), session.clone(), boot_state.clone()) {
            Ok(server) => Some(server),
            Err(err) => {
                tracing::error!(
                    pipe = %pipe_name,
                    error = %err,
                    "failed to start QA control pipe"
                );
                None
            }
        }
    } else {
        None
    };

    store_live_runtime(LiveCoreRuntime {
        boot_state,
        hooks,
        session: Some(session),
        qa_pipe,
    });
}

fn boot_plugins_and_themes_background(
    session: &Arc<SunriseCoreSession>,
    data_dir: &Path,
    boot_state: Option<&Arc<BootStateHandle>>,
) {
    let mut js_loaded = 0usize;
    if let Some(dist_dir) = discover_plugins_dist_dir(data_dir) {
        match session.load_plugins_from_dist(&dist_dir) {
            Ok(ids) => {
                js_loaded = ids.len();
                tracing::info!(count = js_loaded, dir = %dist_dir.display(), "loaded js plugins");
            }
            Err(err) => {
                tracing::warn!(error = %err, dir = %dist_dir.display(), "failed to load js plugins");
            }
        }
    } else {
        tracing::warn!(data_dir = %data_dir.display(), "js plugins dist dir not found");
    }

    let installed_loaded = match session.load_installed_marketplace_plugins() {
        Ok(ids) => {
            if !ids.is_empty() {
                tracing::info!(count = ids.len(), "loaded installed marketplace plugins");
            }
            ids.len()
        }
        Err(err) => {
            tracing::warn!(error = %err, "failed to load installed marketplace plugins");
            0
        }
    };

    let mut wasm_loaded = 0usize;
    let in_data_wasm = data_dir.join("plugins").join("wasm");
    if in_data_wasm.is_dir() {
        match session.load_wasm_plugins_from_dir(&in_data_wasm) {
            Ok(ids) => {
                wasm_loaded = ids.len();
                if wasm_loaded > 0 {
                    tracing::info!(count = wasm_loaded, dir = %in_data_wasm.display(), "loaded wasm plugins");
                }
            }
            Err(err) => {
                tracing::warn!(error = %err, dir = %in_data_wasm.display(), "failed to load wasm plugins");
            }
        }
    }

    let mut themes_loaded = 0usize;
    let mut watcher_active = false;
    if session.keeps_plugins_off() {
        tracing::warn!("plugins and themes stay off after a crash that no hook caused");
    } else if let Some(themes_dir) = discover_themes_dir(data_dir) {
        match session.load_themes_from_dir(&themes_dir, false) {
            Ok(themes) => {
                themes_loaded = themes.len();
                tracing::info!(count = themes_loaded, dir = %themes_dir.display(), "loaded themes");
            }
            Err(err) => {
                tracing::warn!(error = %err, dir = %themes_dir.display(), "failed to load themes");
            }
        }
        let mut watch_sources = Vec::new();
        let quick_css_path = data_dir.join("quick.sunrise.css");
        if quick_css_path.is_file() {
            watch_sources.push(WatchSource {
                id: "quick-css.file".to_owned(),
                path: quick_css_path,
                layer: LayerOrder::User,
                is_legacy_theme: false,
                alias_map: None,
            });
        }
        if !watch_sources.is_empty() {
            watcher_active = session
                .start_stylesheet_watcher(watch_sources, Duration::from_millis(25))
                .is_ok();
        }
    } else {
        tracing::warn!(data_dir = %data_dir.display(), "themes dir not found");
    }

    session.sync_native_settings_snapshot();
    let marketplace_entries = session
        .marketplace()
        .cached_index_arc()
        .map_or(0, |index| index.plugins.len());

    tracing::info!(
        js_loaded,
        installed_loaded,
        wasm_loaded,
        themes_loaded,
        marketplace_entries,
        watcher_active,
        gui_mutation_rules = session.bridge().gpui().mutations.rule_count(),
        chatbar_buttons = session.bridge().gpui().chatbar.len(),
        endpoint_rules = sunrise_hooks::list_endpoint_rules().len(),
        seam3_active = sunrise_gpui::scope_tree::is_seam3_active(),
        telemetry_blocker = session.bridge().telemetry_blocker().is_enabled(),
        telemetry_guard = is_telemetry_guard_enabled(),
        "sunrise runtime background boot complete"
    );

    if let Some(bs) = boot_state {
        bs.heartbeat();
    }
    let is_old = std::env::var("SUNRISE_OLD_DISCORD").is_ok_and(|value| value == "1");
    let notice = if session.keeps_plugins_off() {
        Some("Discord crashed, so plugins and themes are off until a restart.")
    } else {
        is_old.then_some("This is an old Discord. Open Sunrise to use the new one.")
    };
    if let Some(message) = notice {
        session.bridge().show_notice(NoticeRequest {
            plugin_id: "sunrise".to_owned(),
            level: NoticeLevel::Info,
            message: message.to_owned(),
            duration_ms: 0,
        });
    }
    // Last, because GitHub can take a while to answer.
    session.refresh_old_marketplace();
    session.update_plugins();
}

fn store_live_runtime(live: LiveCoreRuntime) {
    let cell = ACTIVE_STATE.get_or_init(|| Mutex::new(None));
    *cell.lock() = Some(live);
}

#[derive(Clone)]
struct SharedLogFile(Arc<Mutex<File>>);

struct LockedLogWriter(Arc<Mutex<File>>);

impl Write for LockedLogWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let mut guard = self.0.lock();
        guard.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        let mut guard = self.0.lock();
        guard.flush()
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for SharedLogFile {
    type Writer = LockedLogWriter;

    fn make_writer(&'a self) -> Self::Writer {
        LockedLogWriter(self.0.clone())
    }
}

fn init_local_tracing(data_dir: &Path) {
    let logs_dir = data_dir.join("logs");
    let _ = std::fs::create_dir_all(&logs_dir);
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    let log_path = logs_dir.join("sunrise.log");
    if let Ok(file) = OpenOptions::new().create(true).append(true).open(&log_path) {
        let writer = SharedLogFile(Arc::new(Mutex::new(file)));
        let _ = tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_ansi(false)
            .with_target(false)
            .with_writer(writer)
            .try_init();
        return;
    }
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_ansi(false)
        .with_target(false)
        .try_init();
}

pub fn resolve_sunrise_data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("SUNRISE_DATA_DIR").filter(|s| !s.is_empty()) {
        return PathBuf::from(dir);
    }
    if is_sandbox_isolated() {
        if let Some(local) = std::env::var_os("LOCALAPPDATA").filter(|s| !s.is_empty()) {
            return PathBuf::from(local).join("DiscordSunrise");
        }
    }
    if let Some(base) = BaseDirs::new() {
        return base.data_local_dir().join("DiscordSunrise");
    }
    std::env::temp_dir().join("DiscordSunrise")
}

fn resolve_launcher_exe() -> Option<PathBuf> {
    if let Some(env_path) = std::env::var_os("SUNRISE_LAUNCHER_EXE").filter(|s| !s.is_empty()) {
        let p = PathBuf::from(env_path);
        if p.is_file() {
            return Some(p);
        }
    }
    let dll_dir = current_dll_directory()?;
    let candidate = dll_dir.join("sunrise-launcher.exe");
    if candidate.is_file() {
        return Some(candidate);
    }
    None
}

fn discover_plugins_dist_dir(data_dir: &Path) -> Option<PathBuf> {
    if let Some(env_dir) = std::env::var_os("SUNRISE_PLUGINS_DIR").filter(|s| !s.is_empty()) {
        let p = PathBuf::from(env_dir);
        if p.join("manifest.json").is_file() {
            return Some(p);
        }
        let dist = p.join("dist");
        if dist.join("manifest.json").is_file() {
            return Some(dist);
        }
    }
    let in_data = data_dir.join("plugins").join("dist");
    if in_data.join("manifest.json").is_file() {
        return Some(in_data);
    }
    if let Some(dll_dir) = current_dll_directory() {
        for ancestor in dll_dir.ancestors().take(4) {
            let candidate = ancestor.join("plugins").join("dist");
            if candidate.join("manifest.json").is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn discover_marketplace_dir(data_dir: &Path) -> Option<PathBuf> {
    let in_data = data_dir.join("marketplace");
    if in_data.join("index.json").is_file() {
        return Some(in_data);
    }
    if let Some(dll_dir) = current_dll_directory() {
        let sibling = dll_dir.join("marketplace");
        if sibling.join("index.json").is_file() {
            return Some(sibling);
        }
        for ancestor in dll_dir.ancestors().take(4) {
            let candidate = ancestor.join("marketplace");
            if candidate.join("index.json").is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn discover_themes_dir(data_dir: &Path) -> Option<PathBuf> {
    let in_data = data_dir.join("themes");
    if in_data.is_dir() {
        return Some(in_data);
    }
    if let Some(dll_dir) = current_dll_directory() {
        let sibling = dll_dir.join("themes");
        if sibling.is_dir() {
            return Some(sibling);
        }
        for ancestor in dll_dir.ancestors().take(4) {
            let candidate = ancestor.join("plugins").join("themes");
            if candidate.is_dir() {
                return Some(candidate);
            }
        }
    }
    None
}

fn current_dll_directory() -> Option<PathBuf> {
    let base = CORE_MODULE_BASE.load(Ordering::Acquire);
    if base == 0 {
        return None;
    }
    let mut buf = [0u16; 1024];
    let len = unsafe {
        windows::Win32::System::LibraryLoader::GetModuleFileNameW(
            HMODULE(base as *mut c_void),
            &mut buf,
        )
    } as usize;
    if len == 0 || len >= buf.len() {
        return None;
    }
    let full = PathBuf::from(String::from_utf16_lossy(&buf[..len]));
    full.parent().map(Path::to_path_buf)
}

fn resolve_native_component_fns(
    module_base: usize,
    locators: &LocatorTable,
) -> NativeComponentFns {
    NativeComponentFns {
        div_set_id_str: resolve_host_fn(module_base, locators, RVA_DIV_SET_ID_STR),
        div_set_text: resolve_host_fn(module_base, locators, RVA_DIV_SET_TEXT),
        shared_string_into_any: resolve_host_fn(module_base, locators, RVA_SHARED_STRING_INTO_ANY),
        mana_text: resolve_host_fn(module_base, locators, RVA_MANA_TEXT),
        mana_switch: resolve_host_fn(module_base, locators, RVA_MANA_SWITCH),
        mana_icon_into_any: resolve_host_fn(module_base, locators, RVA_MANA_ICON_INTO_ANY),
        gpui_svg_new: resolve_host_fn(module_base, locators, RVA_GPUI_SVG_NEW),
        gpui_svg_into_any: resolve_host_fn(module_base, locators, RVA_GPUI_SVG_INTO_ANY),
        gpui_image_new: resolve_host_fn(module_base, locators, RVA_GPUI_IMAGE_NEW),
        gpui_image_into_any: resolve_host_fn(module_base, locators, RVA_GPUI_IMAGE_INTO_ANY),
        mana_scale_fade: resolve_host_fn(module_base, locators, RVA_MANA_SCALE_FADE),
    }
}

fn resolve_tier_a_component_fns(
    module_base: usize,
    locators: &LocatorTable,
) -> TierAComponentFns {
    let caps = locators.caps();
    let component_caps = caps & SunriseCaps::tier_components();
    TierAComponentFns {
        div_set_label: if caps.contains(SunriseCaps::NATIVE_DIV_SPLICE) {
            resolve_host_fn(module_base, locators, RVA_DIV_SET_LABEL)
        } else {
            None
        },
        div_set_tooltip: if component_caps.contains(SunriseCaps::LEY_TOOLTIP) {
            resolve_host_fn(module_base, locators, RVA_DIV_SET_TOOLTIP)
        } else {
            None
        },
        div_hitbox_off: locators.offset(OFF_INTERACTIVITY_HITBOX),
        any_element_drop: if caps.contains(SunriseCaps::ANY_ELEMENT_DROP) {
            resolve_host_fn(module_base, locators, RVA_ANY_ELEMENT_DROP)
        } else {
            None
        },
        mana_switch: if component_caps.contains(SunriseCaps::MANA_SWITCH) {
            resolve_host_fn(module_base, locators, RVA_MANA_SWITCH)
        } else {
            None
        },
        mana_checkbox: if component_caps.contains(SunriseCaps::MANA_CHECKBOX) {
            resolve_host_fn(module_base, locators, RVA_MANA_CHECKBOX)
        } else {
            None
        },
        mana_radio: if component_caps.contains(SunriseCaps::MANA_RADIO) {
            resolve_host_fn(module_base, locators, RVA_MANA_RADIO)
        } else {
            None
        },
        caps,
        style_size: locators.offset(OFF_STYLE_SIZE).unwrap_or(640),
        switch_desc_size: locators.offset(OFF_MANA_SWITCH_DESC_SIZE).unwrap_or(0x30),
        checkbox_desc_size: locators.offset(OFF_MANA_CHECKBOX_DESC_SIZE).unwrap_or(0x30),
        radio_desc_size: locators.offset(OFF_MANA_RADIO_DESC_SIZE).unwrap_or(0x58),
        progress_bar_present: component_caps.contains(SunriseCaps::LEY_PROGRESS_BAR)
            && locators.rva(RVA_LEY_PROGRESS_BAR).is_some(),
        spinner_present: component_caps.contains(SunriseCaps::LEY_SPINNER)
            && locators.rva(RVA_LEY_SPINNER).is_some(),
        tooltip_present: component_caps.contains(SunriseCaps::LEY_TOOLTIP)
            && locators.rva(RVA_LEY_TOOLTIP).is_some(),
        mana_icon_present: component_caps.contains(SunriseCaps::MANA_ICON)
            && locators.rva(RVA_MANA_ICON).is_some(),
    }
}

unsafe fn read_pe_image_size(module_base: usize) -> usize {
    if module_base == 0 {
        return 0;
    }
    let dos = unsafe { std::slice::from_raw_parts(module_base as *const u8, 0x40) };
    if u16::from_le_bytes([dos[0], dos[1]]) != 0x5A4D {
        return 0;
    }
    let e_lfanew = u32::from_le_bytes([dos[0x3C], dos[0x3D], dos[0x3E], dos[0x3F]]) as usize;
    let nt = unsafe { std::slice::from_raw_parts((module_base + e_lfanew) as *const u8, 0x80) };
    if u32::from_le_bytes([nt[0], nt[1], nt[2], nt[3]]) != 0x0000_4550 {
        return 0;
    }
    u32::from_le_bytes([nt[24 + 56], nt[24 + 57], nt[24 + 58], nt[24 + 59]]) as usize
}
