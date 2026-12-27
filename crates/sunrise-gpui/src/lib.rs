pub mod account_actions;
pub mod animations;
pub mod assets;
pub mod avatar_dots;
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
pub mod theme_tokens;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
pub mod title_bar;
pub mod title_bar_buttons;
pub mod toast;
pub mod ui_kit;
pub mod underlay;
pub mod voice_volume;
pub mod webview_studio;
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
    SunriseCaps, TemplateDef, UiEvent,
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
use crate::fonts::{FontManager, register_global_font_manager};
use crate::live_overlay::{LiveOverlayHost, set_live_overlay_active_fast};
use crate::picker::{ElementPicker, copy_text_to_windows_clipboard};
use crate::scope_tree::{
    ScopeTree, TopDownEvalReport, on_seam3_frame_committed, set_seam3_active,
};
use crate::seams::{SeamCoordinator, StyleRefinementPatcher};
use crate::slots::{BoundsTreeSnapshot, SlotRegistry, TemplateContextProvider};
use crate::splicer::{PhoenixHostOps, SimulatedPhoenixHostOps, VNodeMaterializer};
use crate::underlay::UnderlayWallpaper;
use crate::webview_studio::{StudioInboundMessage, WebViewStudioHost, resolve_studio_user_data_dir};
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
    pub studio_messages: Vec<StudioInboundMessage>,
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
    pub fonts: Arc<FontManager>,
    pub animations: Arc<Mutex<AnimationClock>>,
    pub splicer: Arc<VNodeMaterializer>,
    pub mutations: Arc<GuiMutationEngine>,
    pub chatbar: Arc<ChatbarButtonRegistry>,
    pub slots: Arc<SlotRegistry>,
    pub drawer: Arc<Mutex<SafeModeDrawer>>,
    pub picker: Arc<Mutex<ElementPicker>>,
    pub input_router: Arc<Mutex<InputRouter>>,
    pub studio: Arc<Mutex<WebViewStudioHost>>,
    pub live_overlay: Arc<Mutex<LiveOverlayHost>>,
    pub egui_ctx: Mutex<Context>,
    ui_event_tx: Sender<(HandlerId, UiEvent)>,
    ui_event_rx: Receiver<(HandlerId, UiEvent)>,
    stylesheet_side_effects_count: AtomicU64,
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
        let fonts = Arc::new(FontManager::new());
        let input_router = Arc::new(Mutex::new(InputRouter::new()));
        let (ui_event_tx, ui_event_rx) = unbounded();

        Self {
            locators: RwLock::new(locators),
            dcomp,
            underlay: Arc::new(RwLock::new(UnderlayWallpaper::empty())),
            scope_tree: Arc::new(RwLock::new(ScopeTree::new())),
            seams,
            fonts,
            animations: Arc::new(Mutex::new(AnimationClock::new())),
            splicer,
            mutations: Arc::new(GuiMutationEngine::new()),
            chatbar: Arc::new(ChatbarButtonRegistry::new()),
            slots,
            drawer: Arc::new(Mutex::new(SafeModeDrawer::new())),
            picker: Arc::new(Mutex::new(ElementPicker::new())),
            input_router,
            studio: Arc::new(Mutex::new(WebViewStudioHost::new(
                resolve_studio_user_data_dir(),
            ))),
            live_overlay: Arc::new(Mutex::new(LiveOverlayHost::new())),
            egui_ctx: Mutex::new(Context::default()),
            ui_event_tx,
            ui_event_rx,
            stylesheet_side_effects_count: AtomicU64::new(0),
        }
    }

    pub fn install_global_singletons(&self) {
        register_global_sandwich(self.dcomp.clone());
        register_global_font_manager(self.fonts.clone());
        register_global_input_router(self.input_router.clone());
        crate::scope_tree::register_global_scope_tree(self.scope_tree.clone());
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

    pub fn update_caps(&self, caps: SunriseCaps) {
        self.locators.write().set_caps(caps);
        self.slots.set_caps(caps);
        let _ = self.splicer.configure_native_settings_page(caps);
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
        crate::redraw::install_window_redraw_from_locators(module_base, &locators, wrap);
        crate::smooth_scroll::install_from_locators(&locators);
        crate::zoom::install_from_locators(module_base, &locators, wrap);
        crate::toast::install_toasts_from_locators(module_base, &locators, wrap);
        crate::title_bar::install_title_bar_from_locators(module_base, &locators, wrap);
        crate::title_bar_buttons::install_icon_table_from_locators(module_base, &locators);
        crate::slash_commands::install_slash_commands_from_locators(module_base, &locators, wrap);
        crate::chat_reply::install_chat_reply_from_locators(module_base, &locators, wrap);
        crate::chat_edits::install_chat_edits_from_locators(module_base, &locators, wrap);
        crate::account_actions::install_account_actions_from_locators(module_base, &locators, wrap);
        crate::read_all::install_read_all_from_locators(module_base, &locators, wrap);
        crate::menu_translate::install_menu_translate_from_locators(&locators);
        crate::node_tree::install_nodes_from_locators(module_base, &locators, wrap);
        crate::voice_volume::install_voice_volume_from_locators(module_base, &locators, wrap);
    }

    pub fn sync_fast_path_flags(&self) {
        let picker_on = self.picker.lock().active;
        let has_gutters = self.scope_tree.read().has_active_gutters();
        crate::prepaint::set_picker_active_fast(picker_on);
        set_seam3_active(picker_on || has_gutters);
    }

    pub fn sync_post_command_state(&self, has_fallback_batches: bool) -> bool {
        let (drawer_open, drawer_rect) = {
            let d = self.drawer.lock();
            (d.open, d.last_panel_rect)
        };
        let picker_active = self.picker.lock().active;
        let (studio_open, studio_rect) = {
            let s = self.studio.lock();
            (s.is_open(), if s.is_open() { Some(s.bounds()) } else { None })
        };
        {
            let mut router = self.input_router.lock();
            router.drawer_open = drawer_open;
            router.drawer_rect = drawer_rect;
            router.picker_active = picker_active;
            router.studio_open = studio_open;
            router.studio_rect = studio_rect;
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
        on_seam3_frame_committed();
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

    pub fn sync_style_patcher_from_locators(&self) {
        let map = self.locators.read().style_map.clone();
        if let Ok(patcher) = StyleRefinementPatcher::from_map(map) {
            *self.seams.style_patcher.write() = patcher.clone();
            self.splicer.update_style_patcher(patcher);
        }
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
                    self.studio.lock().close();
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

        let studio_mouse = self.input_router.lock().drain_studio_mouse();
        if !studio_mouse.is_empty() {
            let studio = self.studio.lock();
            for (msg, x, y, delta) in studio_mouse {
                studio.forward_mouse_message(msg, x, y, delta);
            }
        }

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

        let studio_messages = self.studio.lock().drain_messages();
        let overlay_active = self.sync_post_command_state(fallback_batch_count > 0);

        FrameStepOutput {
            egui_output,
            drawer_commands,
            studio_messages,
            animations: anim_out,
            underlay_dirty,
            overlay_active,
            fallback_batch_count,
        }
    }

    pub fn stylesheet_side_effects_count(&self) -> u64 {
        self.stylesheet_side_effects_count.load(Ordering::Relaxed)
    }

    pub fn apply_merged_stylesheet_side_effects(&self, hwnd: Option<HWND>) {
        self.stylesheet_side_effects_count
            .fetch_add(1, Ordering::Relaxed);
        let merged = self.scope_tree.read().merged_stylesheet().clone();
        let translucent = merged
            .wallpaper
            .as_ref()
            .map(|w| (1.0 - w.opacity * 0.5).clamp(0.15, 0.95));
        self.seams
            .update_theme_tokens(&merged.tokens, translucent, hwnd);
        let _ = self.fonts.replace_fonts(&merged.fonts);
        self.animations
            .lock()
            .set_keyframes(merged.keyframes.clone());

        if let Some(wp_spec) = &merged.wallpaper {
            let raw = wp_spec.url_or_path.trim();
            if crate::underlay::is_safe_local_wallpaper_path(raw) {
                let path = std::path::Path::new(raw);
                if std::fs::metadata(path).is_ok_and(|meta| meta.is_file()) {
                    if let Ok(loaded) = UnderlayWallpaper::load_from_path(path, wp_spec) {
                        *self.underlay.write() = loaded;
                        self.dcomp.lock().set_underlay_active(true);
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
        let hwnd = self.dcomp.lock().hwnd();
        self.apply_merged_stylesheet_side_effects(hwnd);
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
            let hwnd = self.dcomp.lock().hwnd();
            self.apply_merged_stylesheet_side_effects(hwnd);
        }
        Ok(())
    }

    fn remove_stylesheet(&self, stylesheet_id: &str) -> Result<(), BridgeError> {
        self.scope_tree.write().remove_stylesheet(stylesheet_id);
        let hwnd = self.dcomp.lock().hwnd();
        self.apply_merged_stylesheet_side_effects(hwnd);
        Ok(())
    }

    fn set_stylesheet_enabled(&self, stylesheet_id: &str, enabled: bool) -> Result<(), BridgeError> {
        self.scope_tree
            .write()
            .set_stylesheet_enabled(stylesheet_id, enabled);
        let hwnd = self.dcomp.lock().hwnd();
        self.apply_merged_stylesheet_side_effects(hwnd);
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
        crate::native_settings::open_custom_modal(modal);
        Ok(())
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
mod host_hook_wrapper_tests {
    use super::*;
    use sunrise_abi::{
        OFF_APP_ENTITIES, OFF_APP_WINDOWS, OFF_CHAT_BOX_TEXT, OFF_CHAT_STATE, OFF_CHAT_STATE_EDIT,
        OFF_INVALIDATOR_DIRTY, OFF_WINDOW_INVALIDATOR, OFF_WINDOW_VIEW_STACK_LEN, RVA_APP_ENTITY,
        RVA_EDIT_HAS_BLANK, RVA_EDIT_PLAN, RVA_EDIT_SAVE, RVA_MANA_PALETTE_GET_TOKEN,
        RVA_WINDOW_NOTIFY_NEXT_FRAME, RVA_WINDOW_REFRESH,
    };

    #[test]
    fn install_host_motion_and_theme_hooks_skips_only_sub_installers_whose_wrapper_fails() {
        const BASE: usize = 0x1_4000_0000;
        const RVA_PALETTE: u64 = 0x1000;
        const RVA_REFRESH: u64 = 0x2000;
        const RVA_NOTIFY: u64 = 0x2100;
        const RVA_ENTITY: u64 = 0x3000;
        const RVA_HAS_BLANK: u64 = 0x3100;
        const RVA_SAVE: u64 = 0x3200;
        const RVA_PLAN: u64 = 0x3300;

        crate::redraw::clear_window_redraw_for_tests();

        let mut locators = LocatorTable::default();
        locators
            .rvas
            .insert(RVA_MANA_PALETTE_GET_TOKEN.to_owned(), RVA_PALETTE);
        locators
            .rvas
            .insert(RVA_WINDOW_REFRESH.to_owned(), RVA_REFRESH);
        locators
            .rvas
            .insert(RVA_WINDOW_NOTIFY_NEXT_FRAME.to_owned(), RVA_NOTIFY);
        locators.rvas.insert(RVA_APP_ENTITY.to_owned(), RVA_ENTITY);
        locators
            .rvas
            .insert(RVA_EDIT_HAS_BLANK.to_owned(), RVA_HAS_BLANK);
        locators.rvas.insert(RVA_EDIT_SAVE.to_owned(), RVA_SAVE);
        locators.rvas.insert(RVA_EDIT_PLAN.to_owned(), RVA_PLAN);

        for (key, off) in [
            (OFF_WINDOW_INVALIDATOR, 0x100),
            (OFF_INVALIDATOR_DIRTY, 0x10),
            (OFF_WINDOW_VIEW_STACK_LEN, 0x200),
            (OFF_APP_WINDOWS, 0x108),
            (OFF_APP_ENTITIES, 0x20),
            (OFF_CHAT_BOX_TEXT, 0x30),
            (OFF_CHAT_STATE, 0x40),
            (OFF_CHAT_STATE_EDIT, 0x50),
        ] {
            locators.struct_offsets.insert(key.to_owned(), off);
        }

        let subsystem = GpuiSubsystem::new(locators, None);
        crate::chat_edits::set_chat_edits_hooked(true);
        // Fail only window redraw's RVA_WINDOW_REFRESH; allow theme_tokens and chat_edits to succeed.
        subsystem.install_host_motion_and_theme_hooks(BASE, |va| {
            if va == BASE + RVA_REFRESH as usize {
                None
            } else {
                Some(va + 0x10_0000)
            }
        });

        assert!(
            !crate::redraw::is_window_redraw_installed(),
            "redraw installer must abort when its wrapper returns None"
        );
        assert!(
            crate::theme_tokens::is_mana_palette_token_resolver_installed(),
            "theme_tokens installer must remain active when another installer fails"
        );
        assert!(
            crate::chat_edits::is_chat_edits_hook_installed(),
            "chat_edits installer must remain active when another installer fails"
        );

        // Now fail only chat_edits's RVA_EDIT_HAS_BLANK; redraw should now install cleanly.
        subsystem.install_host_motion_and_theme_hooks(BASE, |va| {
            if va == BASE + RVA_HAS_BLANK as usize {
                None
            } else {
                Some(va + 0x20_0000)
            }
        });

        assert!(
            crate::redraw::is_window_redraw_installed(),
            "redraw installer must succeed when its wrapper returns Some"
        );
        assert!(
            !crate::chat_edits::is_chat_edits_hook_installed(),
            "chat_edits installer must clear its bindings when its wrapper returns None"
        );

        crate::chat_edits::set_chat_edits_hooked(false);
        crate::redraw::clear_window_redraw_for_tests();
    }
}
