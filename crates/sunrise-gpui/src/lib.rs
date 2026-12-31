pub mod account_actions;
pub mod animations;
pub mod assets;
pub mod avatar_dots;
pub mod chat_delete;
pub mod chat_edits;
pub mod chat_reply;
pub mod chatbar;
pub mod d3d11_renderer;
pub mod dcomp;
pub mod decorate;
pub mod dom_mutations;
pub mod drawer;
pub mod error;
pub(crate) mod ffi_guard;
pub mod fonts;
pub mod interaction;
pub mod keybinds;
pub mod live_overlay;
pub mod markdown;
pub mod native_settings;
pub mod narrow;
pub mod node_tree;
pub mod picker;
pub mod pictures;
pub mod prepaint;
pub mod context_menu;
pub mod expression_menu;
pub mod expression_upload;
pub mod menu_translate;
pub mod read_all;
pub mod redraw;
pub mod scope_tree;
pub mod seams;
pub mod settings_nav;
pub mod share_activity;
pub mod settings_shell;
pub mod slash_commands;
pub mod slots;
pub mod sidebar;
mod smooth_scroll;
pub mod splicer;
pub mod theme_colors;
pub mod theme_paint;
mod theme_rules;
pub mod theme_tokens;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
pub mod title_bar;
pub mod title_bar_buttons;
pub mod toast;
pub mod ui_kit;
pub mod underlay;
pub mod voice_volume;
pub mod wndproc;
pub mod zoom;

use crossbeam_channel::{Receiver, Sender, unbounded};
use egui::{Context, FullOutput, RawInput, Rect, Vec2};
use parking_lot::{Mutex, RwLock};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use sunrise_abi::{
    BridgeError, CompiledStylesheet, HandlerId, LocatorTable, ModalSpec,
    SlotCommitBatch, SlotCommitSink, SlotDiagnostics, SlotStatus, Snowflake, StylesheetRegistry,
    TemplateDef, UiEvent,
};
use windows::Win32::Foundation::HWND;

use crate::animations::{AnimationClock, AnimationTickOutput};
use crate::chatbar::{ChatbarButtonRegistry, register_global_chatbar_registry};
use crate::d3d11_renderer::{ScissorUiBatch, render_scissor_ui_batches_in_egui};
use crate::dcomp::{
    ClipRectF, DCompSandwich, register_global_sandwich, set_global_overlay_visible,
    set_global_underlay_active,
};
use crate::dom_mutations::{GuiMutationEngine, register_global_mutation_engine};
use crate::drawer::{DrawerCommand, SafeModeDrawer};
use crate::error::GpuiError;
use crate::fonts::{ThemeFonts, set_theme_fonts};
use crate::live_overlay::{LiveOverlayHost, set_live_overlay_active_fast};
use crate::picker::{ElementPicker, copy_text_to_windows_clipboard};
use crate::scope_tree::{ScopeTree, TopDownEvalReport};
use crate::seams::SeamCoordinator;
use crate::slots::{BoundsTreeSnapshot, SlotRegistry, TemplateContextProvider};
use crate::splicer::{PhoenixHostOps, SimulatedPhoenixHostOps, VNodeMaterializer};
use crate::theme_colors::{ThemeColors, set_theme_colors, show_theme_soon};
use crate::theme_rules::{THEME_RULES, theme_rules};
use crate::underlay::{UnderlayWallpaper, WallpaperSourceFingerprint};
use crate::wndproc::{
    HotkeyAction, InputRouter, register_global_input_router, request_overlay_redraw,
    subclassed_hwnd,
};

pub fn crate_name() -> &'static str {
    "sunrise-gpui"
}

pub struct FrameStepOutput {
    pub egui_output: FullOutput,
    pub drawer_commands: Vec<DrawerCommand>,
    pub animations: AnimationTickOutput,
    pub underlay_dirty: bool,
    pub overlay_active: bool,
    pub fallback_batch_count: usize,
}

pub struct GpuiSubsystem {
    pub locators: RwLock<LocatorTable>,
    pub dcomp: Arc<Mutex<DCompSandwich>>,
    pub underlay: Arc<RwLock<UnderlayWallpaper>>,
    pub scope_tree: Arc<RwLock<ScopeTree>>,
    pub seams: Arc<SeamCoordinator>,
    pub animations: Arc<Mutex<AnimationClock>>,
    pub splicer: Arc<VNodeMaterializer>,
    pub mutations: Arc<GuiMutationEngine>,
    pub chatbar: Arc<ChatbarButtonRegistry>,
    pub slots: Arc<SlotRegistry>,
    pub drawer: Arc<Mutex<SafeModeDrawer>>,
    pub picker: Arc<Mutex<ElementPicker>>,
    pub input_router: Arc<Mutex<InputRouter>>,
    pub live_overlay: Arc<Mutex<LiveOverlayHost>>,
    pub egui_ctx: Mutex<Context>,
    ui_event_tx: Sender<(HandlerId, UiEvent)>,
    ui_event_rx: Receiver<(HandlerId, UiEvent)>,
    stylesheet_side_effects_count: AtomicU64,
    wallpaper_source: Mutex<Option<WallpaperSourceFingerprint>>,
    wallpaper_load_count: AtomicU64,
}

impl GpuiSubsystem {
    pub fn new(locators: LocatorTable, host_ops: Option<Arc<dyn PhoenixHostOps>>) -> Self {
        let caps = locators.caps();
        let quarantined = locators.quarantined_hooks.clone();
        let seams = Arc::new(SeamCoordinator::from_locators(&locators));
        let style_patcher = seams.style_patcher.read().clone();
        let host = host_ops.unwrap_or_else(|| Arc::new(SimulatedPhoenixHostOps::default()));
        let splicer = Arc::new(VNodeMaterializer::new(host, style_patcher));
        let slots = Arc::new(SlotRegistry::new(caps, quarantined));
        let dcomp = Arc::new(Mutex::new(DCompSandwich::new()));
        let input_router = Arc::new(Mutex::new(InputRouter::new()));
        let (ui_event_tx, ui_event_rx) = unbounded();

        Self {
            locators: RwLock::new(locators),
            dcomp,
            underlay: Arc::new(RwLock::new(UnderlayWallpaper::empty())),
            scope_tree: Arc::new(RwLock::new(ScopeTree::new())),
            seams,
            animations: Arc::new(Mutex::new(AnimationClock::new())),
            splicer,
            mutations: Arc::new(GuiMutationEngine::new()),
            chatbar: Arc::new(ChatbarButtonRegistry::new()),
            slots,
            drawer: Arc::new(Mutex::new(SafeModeDrawer::new())),
            picker: Arc::new(Mutex::new(ElementPicker::new())),
            input_router,
            live_overlay: Arc::new(Mutex::new(LiveOverlayHost::new())),
            egui_ctx: Mutex::new(Context::default()),
            ui_event_tx,
            ui_event_rx,
            stylesheet_side_effects_count: AtomicU64::new(0),
            wallpaper_source: Mutex::new(None),
            wallpaper_load_count: AtomicU64::new(0),
        }
    }

    pub fn install_global_singletons(&self) {
        register_global_sandwich(self.dcomp.clone());
        register_global_input_router(self.input_router.clone());
        crate::seams::register_global_seam_coordinator(self.seams.clone());
        crate::splicer::register_global_materializer(self.splicer.clone());
        register_global_mutation_engine(self.mutations.clone());
        register_global_chatbar_registry(self.chatbar.clone());
        let tx_click = self.ui_event_tx.clone();
        crate::prepaint::register_plugin_click_callback(move |handler_id| {
            let _ = tx_click.send((handler_id, UiEvent::Click));
        });
        let drawer_weak = Arc::downgrade(&self.drawer);
        let router_weak = Arc::downgrade(&self.input_router);
        let dcomp_weak = Arc::downgrade(&self.dcomp);
        crate::settings_nav::register_settings_click_callback(move || {
            if crate::native_settings::activate_sunrise_settings_page() {
                return;
            }
            if let Some(d) = drawer_weak.upgrade() {
                d.lock().set_open(true);
            }
            if let Some(r) = router_weak.upgrade() {
                r.lock().drawer_open = true;
            }
            set_live_overlay_active_fast(true);
            let hwnd = subclassed_hwnd().or_else(|| dcomp_weak.upgrade().and_then(|dc| dc.lock().hwnd()));
            if let Some(h) = hwnd {
                request_overlay_redraw(h);
            }
        });
    }

    pub fn drain_ui_events(&self) -> Vec<(HandlerId, UiEvent)> {
        self.ui_event_rx.try_iter().collect()
    }

    pub fn install_host_motion_and_theme_hooks(
        &self,
        module_base: usize,
        wrap: impl Fn(usize) -> Option<usize> + Copy,
    ) {
        let locators = self.locators.read().clone();
        crate::theme_tokens::install_mana_palette_resolver_from_locators(
            module_base,
            &locators,
            wrap,
        );
        crate::theme_colors::install_theme_colors_from_locators(module_base, &locators, wrap);
        crate::fonts::install_fonts_from_locators(module_base, &locators, wrap);
        crate::redraw::install_window_redraw_from_locators(module_base, &locators, wrap);
        crate::smooth_scroll::install_from_locators(&locators);
        crate::zoom::install_from_locators(module_base, &locators, wrap);
        crate::toast::install_toasts_from_locators(module_base, &locators, wrap);
        crate::title_bar::install_title_bar_from_locators(module_base, &locators, wrap);
        crate::title_bar_buttons::install_icon_table_from_locators(module_base, &locators);
        crate::slash_commands::install_slash_commands_from_locators(module_base, &locators, wrap);
        crate::chat_reply::install_chat_reply_from_locators(module_base, &locators, wrap);
        crate::chat_delete::install_chat_delete_from_locators(module_base, &locators, wrap);
        crate::chat_edits::install_chat_edits_from_locators(module_base, &locators, wrap);
        crate::account_actions::install_account_actions_from_locators(module_base, &locators, wrap);
        crate::read_all::install_read_all_from_locators(module_base, &locators, wrap);
        crate::menu_translate::install_menu_translate_from_locators(&locators);
        crate::expression_menu::install_expression_menu_from_locators(module_base, &locators, wrap);
        crate::context_menu::install_context_menu_from_locators(&locators);
        crate::expression_upload::install_expression_upload_from_locators(
            module_base,
            &locators,
            wrap,
        );
        crate::node_tree::install_nodes_from_locators(module_base, &locators, wrap);
        crate::voice_volume::install_voice_volume_from_locators(module_base, &locators, wrap);
    }

    pub fn sync_fast_path_flags(&self) {
        crate::prepaint::set_picker_active_fast(self.picker.lock().active);
    }

    pub fn sync_post_command_state(&self, has_fallback_batches: bool) -> bool {
        let (drawer_open, drawer_rect) = {
            let d = self.drawer.lock();
            (d.open, d.last_panel_rect)
        };
        let picker_active = self.picker.lock().active;
        {
            let mut router = self.input_router.lock();
            router.drawer_open = drawer_open;
            router.drawer_rect = drawer_rect;
            router.picker_active = picker_active;
            if !drawer_open {
                router.egui_wants_keyboard = false;
            }
        }
        let overlay_active = drawer_open || picker_active || has_fallback_batches;
        set_global_overlay_visible(overlay_active);
        set_live_overlay_active_fast(overlay_active);
        self.sync_fast_path_flags();
        overlay_active
    }

    pub fn on_dcomp_commit_frame_end(&self) {
        crate::theme_colors::on_frame_end();
        self.mutations.on_frame_end();
        crate::decorate::global_decorations().on_frame_end();
        crate::prepaint::on_prepaint_frame_committed();
    }

    pub fn open_drawer_live(&self) {
        self.picker.lock().set_active(false);
        self.drawer.lock().set_open(true);
        {
            let mut router = self.input_router.lock();
            router.picker_active = false;
            router.drawer_open = true;
        }
        set_live_overlay_active_fast(true);
        self.sync_fast_path_flags();
        if let Some(hwnd) = subclassed_hwnd().or_else(|| self.dcomp.lock().hwnd()) {
            request_overlay_redraw(hwnd);
        }
    }

    pub fn toggle_drawer_live(&self) -> bool {
        let now_open = {
            let mut d = self.drawer.lock();
            d.toggle();
            d.open
        };
        if now_open {
            self.picker.lock().set_active(false);
        }
        {
            let mut router = self.input_router.lock();
            router.drawer_open = now_open;
            if now_open {
                router.picker_active = false;
            } else {
                router.egui_wants_keyboard = false;
            }
        }
        set_live_overlay_active_fast(now_open || self.picker.lock().active);
        self.sync_fast_path_flags();
        if let Some(hwnd) = subclassed_hwnd().or_else(|| self.dcomp.lock().hwnd()) {
            request_overlay_redraw(hwnd);
        }
        now_open
    }

    pub fn render_live_overlay_on_ui_thread(
        &self,
        hwnd: HWND,
        bounds_tree: &BoundsTreeSnapshot,
        template_ctx_provider: &TemplateContextProvider<'_>,
        on_drawer_cmd: &mut dyn FnMut(DrawerCommand),
    ) -> Result<bool, GpuiError> {
        let mut host = self.live_overlay.lock();
        host.render_on_ui_thread(self, hwnd, bounds_tree, template_ctx_provider, on_drawer_cmd)
    }

    pub fn run_pre_compute_selector_pass(&self) -> TopDownEvalReport {
        let mut tree = self.scope_tree.write();
        let report = tree.evaluate_top_down_before_compute();
        if !report.dirty_nodes.is_empty() {
            let hwnd = self.dcomp.lock().hwnd();
            self.seams.invalidation.invalidate_all_three_layers(
                &report.dirty_nodes,
                &[],
                hwnd,
                None,
            );
        }
        report
    }

    pub fn tick_frame(
        &self,
        viewport_w: f32,
        viewport_h: f32,
        pixels_per_point: f32,
        now_ms: u64,
        delta_ms: u32,
        bounds_tree: &BoundsTreeSnapshot,
        template_ctx_provider: &TemplateContextProvider<'_>,
    ) -> FrameStepOutput {
        let hotkeys = {
            let mut router = self.input_router.lock();
            router.set_pixels_per_point(pixels_per_point);
            router.drain_hotkeys()
        };

        for hk in hotkeys {
            match hk {
                HotkeyAction::ToggleDrawer => {
                    let mut d = self.drawer.lock();
                    d.toggle();
                    if d.open {
                        self.picker.lock().set_active(false);
                    }
                }
                HotkeyAction::TogglePicker => {
                    let activated = {
                        let mut p = self.picker.lock();
                        p.toggle();
                        p.active
                    };
                    if activated {
                        self.drawer.lock().set_open(false);
                        crate::prepaint::set_picker_active_fast(true);
                        crate::native_settings::invalidate_phoenix_window();
                    }
                }
                HotkeyAction::EscapeClose => {
                    self.drawer.lock().set_open(false);
                    self.picker.lock().set_active(false);
                }
            }
        }

        let anim_out = self.animations.lock().tick(now_ms);
        if !anim_out.dirty_rects.is_empty() {
            let hwnd = self.dcomp.lock().hwnd();
            self.seams
                .invalidation
                .emit_damage_rects(&anim_out.dirty_rects, hwnd);
        }

        let underlay_dirty = {
            let mut wl = self.underlay.write();
            let ticked = wl.tick(delta_ms);
            let active = wl.is_active();
            set_global_underlay_active(active);
            self.dcomp.lock().set_underlay_active(active);
            ticked || wl.dirty
        };

        let (fallback_batches, hit_rects): (Vec<ScissorUiBatch>, _) = {
            let mut tree = self.scope_tree.write();
            self.slots
                .build_overlay_fallback_batches(&mut tree, bounds_tree, template_ctx_provider)
        };

        let events = {
            let mut router = self.input_router.lock();
            router.set_hit_rects(hit_rects);
            let pointer = router.pointer_pos;
            let raw_events = router.drain_egui_events();
            let picker_clicked_primary = raw_events.iter().any(|ev| {
                matches!(
                    ev,
                    egui::Event::PointerButton {
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        ..
                    }
                )
            });
            let picker_clicked_secondary = raw_events.iter().any(|ev| {
                matches!(
                    ev,
                    egui::Event::PointerButton {
                        button: egui::PointerButton::Secondary,
                        pressed: true,
                        ..
                    }
                )
            });
            {
                let tree = self.scope_tree.read();
                let mut picker = self.picker.lock();
                if picker.active {
                    let _ = picker.update_hover_scaled(&tree, pointer.x, pointer.y, pixels_per_point);
                    if picker_clicked_secondary {
                        picker.set_active(false);
                    } else if picker_clicked_primary {
                        let _ = picker.pick_current(true);
                    }
                }
            }
            raw_events
        };

        crate::theme_tokens::sync_live_tokens_if_changed();
        let tokens = self.seams.theme_tokens.read().clone();
        let mut drawer_commands = Vec::new();
        let raw_input = RawInput {
            screen_rect: Some(Rect::from_min_size(
                egui::Pos2::ZERO,
                Vec2::new(
                    viewport_w / pixels_per_point.max(0.5),
                    viewport_h / pixels_per_point.max(0.5),
                ),
            )),
            events,
            ..Default::default()
        };

        let fallback_batch_count = fallback_batches.len();
        let tx = self.ui_event_tx.clone();
        let (egui_output, wants_keyboard) = {
            let ctx = self.egui_ctx.lock();
            ctx.set_pixels_per_point(pixels_per_point.max(0.5));
            let out = ctx.run(raw_input, |ctx| {
                let mut emit = |handler: HandlerId, ev: UiEvent| {
                    let _ = tx.send((handler, ev));
                };
                render_scissor_ui_batches_in_egui(ctx, &fallback_batches, &tokens, &mut emit);
                let mut drawer = self.drawer.lock();
                drawer_commands = drawer.show(ctx, &tokens);
                let picker = self.picker.lock();
                picker.paint_overlay_scaled(ctx, pixels_per_point);
            });
            (out, ctx.wants_keyboard_input())
        };
        self.input_router.lock().egui_wants_keyboard = wants_keyboard;

        if !egui_output.platform_output.copied_text.is_empty() {
            let _ = copy_text_to_windows_clipboard(&egui_output.platform_output.copied_text);
        }

        for cmd in &drawer_commands {
            match cmd {
                DrawerCommand::StartElementPicker => {
                    self.drawer.lock().set_open(false);
                    self.picker.lock().set_active(true);
                    crate::prepaint::set_picker_active_fast(true);
                    crate::native_settings::invalidate_phoenix_window();
                }
                DrawerCommand::CloseDrawer => {
                    self.drawer.lock().set_open(false);
                }
                _ => {}
            }
        }

        let overlay_active = self.sync_post_command_state(fallback_batch_count > 0);

        FrameStepOutput {
            egui_output,
            drawer_commands,
            animations: anim_out,
            underlay_dirty,
            overlay_active,
            fallback_batch_count,
        }
    }

    pub fn stylesheet_side_effects_count(&self) -> u64 {
        self.stylesheet_side_effects_count.load(Ordering::Relaxed)
    }

    pub fn wallpaper_load_count(&self) -> u64 {
        self.wallpaper_load_count.load(Ordering::Relaxed)
    }

    pub fn loaded_wallpaper_source(&self) -> Option<WallpaperSourceFingerprint> {
        self.wallpaper_source.lock().clone()
    }

    pub fn apply_merged_stylesheet_side_effects(&self) {
        self.stylesheet_side_effects_count
            .fetch_add(1, Ordering::Relaxed);
        let merged = self.scope_tree.read().merged_stylesheet().clone();
        let colors = ThemeColors::of(&merged);
        self.seams.set_own_colors(colors.own_colors());
        let has_new_rules =
            self.mutations.replace_plugin_rules(THEME_RULES, theme_rules(&merged));
        if has_new_rules | set_theme_fonts(ThemeFonts::of(&merged)) | set_theme_colors(colors) {
            show_theme_soon();
        }
        self.animations
            .lock()
            .set_keyframes(merged.keyframes.clone());

        if let Some(wp_spec) = &merged.wallpaper {
            let raw = wp_spec.url_or_path.trim();
            if crate::underlay::is_safe_local_wallpaper_path(raw) {
                let path = std::path::Path::new(raw);
                if let Ok(meta) = std::fs::metadata(path) {
                    if meta.is_file() {
                        let incoming_fp = WallpaperSourceFingerprint::from_metadata(raw, &meta);
                        let mut cache_hit = false;
                        if let Some(ref fp) = incoming_fp {
                            let cached = self.wallpaper_source.lock();
                            if cached.as_ref() == Some(fp) {
                                let mut wl = self.underlay.write();
                                if !wl.frames.is_empty() {
                                    wl.apply_spec_params(wp_spec);
                                    cache_hit = true;
                                }
                            }
                        }

                        if cache_hit {
                            self.dcomp.lock().set_underlay_active(true);
                        } else {
                            self.wallpaper_load_count.fetch_add(1, Ordering::Relaxed);
                            if let Ok((loaded, loaded_fp)) =
                                UnderlayWallpaper::load_from_path_with_fingerprint(path, wp_spec)
                            {
                                let mut cached = self.wallpaper_source.lock();
                                *self.underlay.write() = loaded;
                                *cached = loaded_fp;
                                drop(cached);
                                self.dcomp.lock().set_underlay_active(true);
                            }
                        }
                    }
                }
            }
        }
        self.sync_fast_path_flags();
    }

    pub fn upsert_stylesheets(&self, sheets: Vec<CompiledStylesheet>) -> Result<(), BridgeError> {
        if sheets.is_empty() {
            return Ok(());
        }
        self.scope_tree.write().upsert_stylesheets(sheets);
        self.apply_merged_stylesheet_side_effects();
        Ok(())
    }
}

impl StylesheetRegistry for GpuiSubsystem {
    fn upsert_stylesheet(&self, sheet: CompiledStylesheet) -> Result<(), BridgeError> {
        self.upsert_stylesheet_with_enabled(sheet, true)
    }

    fn upsert_stylesheet_with_enabled(
        &self,
        sheet: CompiledStylesheet,
        enabled: bool,
    ) -> Result<(), BridgeError> {
        let prev_enabled = self
            .scope_tree
            .write()
            .upsert_stylesheet_with_enabled(sheet, enabled);
        if enabled || prev_enabled {
            self.apply_merged_stylesheet_side_effects();
        }
        Ok(())
    }

    fn remove_stylesheet(&self, stylesheet_id: &str) -> Result<(), BridgeError> {
        self.scope_tree.write().remove_stylesheet(stylesheet_id);
        self.apply_merged_stylesheet_side_effects();
        Ok(())
    }

    fn set_stylesheet_enabled(&self, stylesheet_id: &str, enabled: bool) -> Result<(), BridgeError> {
        self.scope_tree
            .write()
            .set_stylesheet_enabled(stylesheet_id, enabled);
        self.apply_merged_stylesheet_side_effects();
        Ok(())
    }

    fn list_stylesheet_ids(&self) -> Vec<String> {
        self.scope_tree.read().list_stylesheet_ids()
    }
}

impl SlotCommitSink for GpuiSubsystem {
    fn commit_slot_batch(&self, batch: SlotCommitBatch) -> Result<(), BridgeError> {
        self.slots.commit_slot_batch(batch)
    }

    fn mount_template(&self, template: TemplateDef) -> Result<(), BridgeError> {
        self.slots.mount_template(template)
    }

    fn unmount_plugin_slots(&self, plugin_id: &str) -> Result<(), BridgeError> {
        crate::interaction::unregister_handler_owners_for_plugin(plugin_id);
        self.slots.unmount_plugin_slots(plugin_id)
    }

    fn unmount_slot_target(
        &self,
        plugin_id: &str,
        slot_id: &str,
        target_id: Option<Snowflake>,
    ) -> Result<(), BridgeError> {
        self.slots.unmount_slot_target(plugin_id, slot_id, target_id)
    }

    fn slot_status(&self, slot_id: &str) -> SlotStatus {
        self.slots.slot_status(slot_id)
    }

    fn slot_diagnostics(&self) -> Vec<SlotDiagnostics> {
        self.slots.slot_diagnostics()
    }

    fn open_modal(&self, modal: ModalSpec) -> Result<(), BridgeError> {
        crate::native_settings::open_custom_modal(modal)
    }

    fn can_open_modal_without_gesture(&self, plugin_id: &str, modal_id: &str) -> bool {
        crate::native_settings::can_open_custom_modal_without_gesture(plugin_id, modal_id)
    }

    fn close_modal(&self, plugin_id: &str, modal_id: Option<&str>) -> Result<(), BridgeError> {
        let pid = if plugin_id.is_empty() {
            None
        } else {
            Some(plugin_id)
        };
        let _ = crate::native_settings::close_custom_modal(pid, modal_id);
        Ok(())
    }

    fn clear_plugin_modals(&self, plugin_id: &str) -> Result<(), BridgeError> {
        let _ = crate::native_settings::clear_plugin_modals(plugin_id);
        Ok(())
    }
}

pub fn rect_from_xywh(x: f32, y: f32, w: f32, h: f32) -> ClipRectF {
    ClipRectF::new(x, y, x + w, y + h)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use std::path::PathBuf;
    use std::time::{Duration, SystemTime};
    use sunrise_abi::{LayerOrder, WallpaperSpec};

    struct TempWallpaperFile {
        path: PathBuf,
    }

    impl TempWallpaperFile {
        fn new(name: &str, bytes: &[u8]) -> Self {
            let unique = format!(
                "sunrise_wp_memo_{}_{}_{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(SystemTime::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos(),
                name
            );
            let path = std::env::temp_dir().join(unique);
            std::fs::write(&path, bytes).expect("write temp wallpaper");
            Self { path }
        }

        fn path_str(&self) -> String {
            self.path
                .to_str()
                .expect("utf-8 temp wallpaper path")
                .to_owned()
        }
    }

    impl Drop for TempWallpaperFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.path);
        }
    }

    fn encode_png(width: u32, height: u32, rgba: [u8; 4]) -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(width, height, image::Rgba(rgba));
        let mut bytes = Vec::new();
        img.write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
            .expect("encode png");
        bytes
    }

    fn encode_animated_gif() -> Vec<u8> {
        let mut bytes = Vec::new();
        {
            let mut encoder = image::codecs::gif::GifEncoder::new(&mut bytes);
            let f1 = image::Frame::from_parts(
                image::RgbaImage::from_pixel(2, 2, image::Rgba([255, 0, 0, 255])),
                0,
                0,
                image::Delay::from_numer_denom_ms(50, 1),
            );
            let f2 = image::Frame::from_parts(
                image::RgbaImage::from_pixel(2, 2, image::Rgba([0, 255, 0, 255])),
                0,
                0,
                image::Delay::from_numer_denom_ms(50, 1),
            );
            encoder.encode_frames([f1, f2]).expect("encode gif");
        }
        bytes
    }

    fn wallpaper_sheet(id: &str, path: &str, opacity: f32, blur_px: f32, animated: bool) -> CompiledStylesheet {
        let mut sheet = CompiledStylesheet::default();
        sheet.id = id.to_owned();
        sheet.layer_order = LayerOrder::Theme;
        sheet.wallpaper = Some(WallpaperSpec {
            url_or_path: path.to_owned(),
            opacity,
            blur_px,
            animated,
        });
        sheet
    }

    fn token_sheet(id: &str, layer: LayerOrder, value: &str) -> CompiledStylesheet {
        let mut sheet = CompiledStylesheet::default();
        sheet.id = id.to_owned();
        sheet.layer_order = layer;
        sheet.tokens.insert("--bg-primary".to_owned(), value.to_owned());
        sheet
    }

    #[test]
    fn repeated_stylesheet_mutations_with_unchanged_wallpaper_decode_once() {
        let file = TempWallpaperFile::new("static.png", &encode_png(4, 4, [20, 40, 60, 255]));
        let sub = GpuiSubsystem::new(LocatorTable::default(), None);

        sub.upsert_stylesheet(wallpaper_sheet(
            "wp-theme",
            &file.path_str(),
            0.5,
            4.0,
            false,
        ))
        .expect("upsert wallpaper theme");
        assert_eq!(sub.wallpaper_load_count(), 1);
        assert!(sub.loaded_wallpaper_source().is_some());

        // Clear dirty to verify unrelated mutations do not re-dirty the underlay.
        sub.underlay.write().dirty = false;

        // Repeated QuickCSS upserts and unrelated theme toggles must not re-decode.
        for i in 0..5 {
            sub.upsert_stylesheet(token_sheet(
                "quick-css",
                LayerOrder::User,
                &format!("#{i:02}1122"),
            ))
            .expect("upsert quickcss");
        }
        sub.upsert_stylesheet(token_sheet("extra-theme", LayerOrder::Theme, "#223344"))
            .expect("upsert extra theme");
        sub.set_stylesheet_enabled("extra-theme", false)
            .expect("disable extra theme");
        sub.set_stylesheet_enabled("extra-theme", true)
            .expect("enable extra theme");

        assert_eq!(
            sub.wallpaper_load_count(),
            1,
            "unchanged wallpaper must only be decoded once across stylesheet mutations"
        );
        assert!(!sub.underlay.read().dirty);
    }

    #[test]
    fn updating_wallpaper_opacity_or_blur_updates_in_place_without_resetting_frame() {
        let file = TempWallpaperFile::new("anim.gif", &encode_animated_gif());
        let sub = GpuiSubsystem::new(LocatorTable::default(), None);

        sub.upsert_stylesheet(wallpaper_sheet(
            "wp-theme",
            &file.path_str(),
            0.5,
            2.0,
            true,
        ))
        .expect("upsert animated wallpaper");
        assert_eq!(sub.wallpaper_load_count(), 1);

        {
            let mut wl = sub.underlay.write();
            assert!(wl.tick(60), "animated gif should advance to frame 1");
            assert_eq!(wl.current_frame, 1);
            wl.dirty = false;
        }

        // Update scalar opacity and blur on the same path (including whitespace around path).
        sub.upsert_stylesheet(wallpaper_sheet(
            "wp-theme",
            &format!("  {}  ", file.path_str()),
            0.85,
            10.0,
            true,
        ))
        .expect("update wallpaper opacity and blur");

        assert_eq!(
            sub.wallpaper_load_count(),
            1,
            "scalar opacity/blur change must not re-decode wallpaper"
        );
        let wl = sub.underlay.read();
        assert_eq!(wl.current_frame, 1, "GIF playback frame must be preserved");
        assert_eq!(wl.opacity, 0.85);
        assert_eq!(wl.blur_px, 10.0);
        assert!(wl.dirty, "scalar parameter change must mark underlay dirty");
    }

    #[test]
    fn modifying_wallpaper_file_or_switching_path_reloads_and_updates_fingerprint() {
        let file_a = TempWallpaperFile::new("a.png", &encode_png(2, 2, [200, 10, 10, 255]));
        let file_b = TempWallpaperFile::new("b.png", &encode_png(6, 4, [10, 200, 10, 255]));
        let sub = GpuiSubsystem::new(LocatorTable::default(), None);

        sub.upsert_stylesheet(wallpaper_sheet(
            "wp-theme",
            &file_a.path_str(),
            0.7,
            0.0,
            false,
        ))
        .expect("load file A");
        assert_eq!(sub.wallpaper_load_count(), 1);
        let fp_a1 = sub.loaded_wallpaper_source().expect("fp A1");
        assert_eq!(sub.underlay.read().current().unwrap().width, 2);

        // 1. Overwrite file A on disk with different content/dimensions.
        std::fs::write(&file_a.path, encode_png(8, 8, [10, 10, 200, 255]))
            .expect("overwrite file A");
        let opened = std::fs::File::options()
            .write(true)
            .open(&file_a.path)
            .expect("open file A for mtime");
        opened
            .set_modified(fp_a1.modified + Duration::from_secs(5))
            .expect("bump mtime");
        drop(opened);

        sub.upsert_stylesheet(token_sheet("quick-css", LayerOrder::User, "#abcdef"))
            .expect("trigger side effects after file A modification");
        assert_eq!(sub.wallpaper_load_count(), 2);
        let fp_a2 = sub.loaded_wallpaper_source().expect("fp A2");
        assert_ne!(fp_a1, fp_a2);
        assert_eq!(sub.underlay.read().current().unwrap().width, 8);

        // 2. Switch to a different wallpaper path (file B).
        sub.upsert_stylesheet(wallpaper_sheet(
            "wp-theme",
            &file_b.path_str(),
            0.7,
            0.0,
            false,
        ))
        .expect("switch to file B");
        assert_eq!(sub.wallpaper_load_count(), 3);
        let fp_b = sub.loaded_wallpaper_source().expect("fp B");
        assert_eq!(fp_b.path, file_b.path_str());
        assert_ne!(fp_a2, fp_b);
        assert_eq!(sub.underlay.read().current().unwrap().width, 6);
        assert_eq!(sub.underlay.read().current().unwrap().height, 4);

        // 3. Missing stored fingerprint (e.g. filesystem without mtime) must force reload.
        *sub.wallpaper_source.lock() = None;
        sub.apply_merged_stylesheet_side_effects();
        assert_eq!(sub.wallpaper_load_count(), 4);
        assert_eq!(sub.loaded_wallpaper_source(), Some(fp_b));
    }

    #[test]
    fn unsafe_path_is_rejected_and_none_wallpaper_preserves_existing_behavior() {
        let file = TempWallpaperFile::new("safe.png", &encode_png(3, 3, [50, 100, 150, 255]));
        let sub = GpuiSubsystem::new(LocatorTable::default(), None);

        sub.upsert_stylesheet(wallpaper_sheet(
            "wp-theme",
            &file.path_str(),
            0.6,
            1.0,
            false,
        ))
        .expect("load safe wallpaper");
        assert_eq!(sub.wallpaper_load_count(), 1);

        // Unsafe path must not trigger a reload or corrupt loaded state.
        sub.upsert_stylesheet(wallpaper_sheet(
            "wp-theme",
            "https://example.com/evil.png",
            0.6,
            1.0,
            false,
        ))
        .expect("upsert unsafe wallpaper");
        assert_eq!(sub.wallpaper_load_count(), 1);
        assert_eq!(sub.underlay.read().current().unwrap().width, 3);

        // Removing wallpaper stylesheet (merged.wallpaper == None) preserves existing behavior.
        sub.remove_stylesheet("wp-theme")
            .expect("remove wallpaper theme");
        assert_eq!(sub.wallpaper_load_count(), 1);
        assert_eq!(sub.underlay.read().current().unwrap().width, 3);
    }
}
