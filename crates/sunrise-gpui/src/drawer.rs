use egui::{Color32, Context, RichText, ScrollArea, SidePanel, Stroke, TextEdit};
use std::collections::BTreeMap;
use sunrise_abi::{
    BootPhase, BootStage, PluginManifest, PluginSettingDef, SettingOptionType, SlotDiagnostics,
    SlotStatus, SunriseCaps, ThemeImportDiagnostic,
};

use crate::dcomp::ClipRectF;
use crate::seams::ManaThemeTokens;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DrawerTab {
    #[default]
    Plugins,
    Themes,
    QuickCss,
    Diagnostics,
}

#[derive(Debug, Clone)]
pub struct DrawerPluginEntry {
    pub manifest: PluginManifest,
    pub enabled: bool,
    pub settings_defs: Vec<PluginSettingDef>,
    pub settings_values: BTreeMap<String, serde_json::Value>,
}

#[derive(Debug, Clone)]
pub struct DrawerThemeEntry {
    pub id: String,
    pub name: String,
    pub author: Option<String>,
    pub description: Option<String>,
    pub enabled: bool,
    pub is_legacy: bool,
    pub diagnostics: Vec<ThemeImportDiagnostic>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum DrawerCommand {
    TogglePlugin {
        plugin_id: String,
        enabled: bool,
    },
    ReloadPlugin {
        plugin_id: String,
    },
    UpdatePluginSetting {
        plugin_id: String,
        key: String,
        value_json: String,
    },
    ToggleTheme {
        theme_id: String,
        enabled: bool,
    },
    UpdateWallpaper {
        opacity: f32,
        blur_px: f32,
    },
    ApplyQuickCss {
        css: String,
    },
    OpenWebViewStudio,
    StartElementPicker,
    UnquarantineHook {
        hook_id: String,
    },
    CloseDrawer,
}

#[derive(Debug, Clone)]
pub struct DiagnosticsSnapshot {
    pub caps: SunriseCaps,
    pub boot_stage: BootStage,
    pub boot_phase: BootPhase,
    pub quarantined_hooks: Vec<String>,
    pub slots: Vec<SlotDiagnostics>,
    pub allocator_live_bytes: i64,
    pub build_version: String,
    pub telemetry_shield_enabled: bool,
    /// What Discord still sends, because this version of it does that in a place we don't know.
    pub unblocked_analytics: Vec<&'static str>,
    pub blocked_telemetry_requests: u64,
    pub blocked_crash_reports: u64,
}

impl Default for DiagnosticsSnapshot {
    fn default() -> Self {
        Self {
            caps: SunriseCaps::tier0(),
            boot_stage: BootStage::NormalBoot,
            boot_phase: BootPhase::FirstFrame,
            quarantined_hooks: Vec::new(),
            slots: Vec::new(),
            allocator_live_bytes: 0,
            build_version: String::new(),
            telemetry_shield_enabled: true,
            unblocked_analytics: Vec::new(),
            blocked_telemetry_requests: 0,
            blocked_crash_reports: 0,
        }
    }
}

pub struct SafeModeDrawer {
    pub open: bool,
    pub active_tab: DrawerTab,
    pub plugin_search: String,
    pub selected_plugin: Option<String>,
    pub plugins: Vec<DrawerPluginEntry>,
    pub themes: Vec<DrawerThemeEntry>,
    pub quick_css: String,
    pub quick_css_auto_apply: bool,
    pub quick_css_error: Option<String>,
    pub wallpaper_opacity: f32,
    pub wallpaper_blur_px: f32,
    pub diagnostics: DiagnosticsSnapshot,
    pub last_panel_rect: Option<ClipRectF>,
    pub width: f32,
}

impl Default for SafeModeDrawer {
    fn default() -> Self {
        Self::new()
    }
}

impl SafeModeDrawer {
    pub fn new() -> Self {
        Self {
            open: false,
            active_tab: DrawerTab::Plugins,
            plugin_search: String::new(),
            selected_plugin: None,
            plugins: Vec::new(),
            themes: Vec::new(),
            quick_css: String::new(),
            quick_css_auto_apply: true,
            quick_css_error: None,
            wallpaper_opacity: 0.35,
            wallpaper_blur_px: 0.0,
            diagnostics: DiagnosticsSnapshot::default(),
            last_panel_rect: None,
            width: 420.0,
        }
    }

    pub fn toggle(&mut self) {
        self.open = !self.open;
    }

    pub fn set_open(&mut self, open: bool) {
        self.open = open;
    }

    pub fn apply_mana_looks(&self, ctx: &Context, tokens: &ManaThemeTokens) {
        let mut style = (*ctx.style()).clone();
        let bg_primary = rgba_to_color32(tokens.background_primary);
        let bg_secondary = rgba_to_color32(tokens.background_secondary);
        let bg_tertiary = rgba_to_color32(tokens.background_tertiary);
        let text_normal = rgba_to_color32(tokens.text_normal);
        let brand = rgba_to_color32(tokens.brand_experiment);
        let input_bg = rgba_to_color32(tokens.channeltextarea_background);

        style.visuals.dark_mode = true;
        style.visuals.panel_fill = bg_secondary;
        style.visuals.window_fill = bg_primary;
        style.visuals.extreme_bg_color = bg_tertiary;
        style.visuals.faint_bg_color = bg_primary;
        style.visuals.override_text_color = Some(text_normal);
        style.visuals.selection.bg_fill = brand;
        style.visuals.selection.stroke = Stroke::new(1.0_f32, Color32::WHITE);
        style.visuals.widgets.noninteractive.bg_fill = bg_secondary;
        style.visuals.widgets.inactive.bg_fill = input_bg;
        style.visuals.widgets.hovered.bg_fill = brand;
        style.visuals.widgets.active.bg_fill = brand;
        style.visuals.window_rounding = egui::Rounding::same(8.0);
        ctx.set_style(style);
    }

    pub fn show(&mut self, ctx: &Context, tokens: &ManaThemeTokens) -> Vec<DrawerCommand> {
        let mut commands = Vec::new();
        if !self.open {
            self.last_panel_rect = None;
            return commands;
        }
        self.apply_mana_looks(ctx, tokens);

        let brand = rgba_to_color32(tokens.brand_experiment);
        let muted = rgba_to_color32(tokens.text_muted);
        let positive = rgba_to_color32(tokens.status_positive);
        let warning = rgba_to_color32(tokens.status_warning);
        let danger = rgba_to_color32(tokens.status_danger);

        let resp = SidePanel::right("sunrise_safe_mode_drawer")
            .resizable(true)
            .default_width(self.width)
            .min_width(340.0)
            .max_width(680.0)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.heading(RichText::new("DiscordSunrise").color(brand).strong());
                    ui.label(RichText::new("Ctrl+Shift+S").small().color(muted));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Close").clicked() {
                            self.open = false;
                            commands.push(DrawerCommand::CloseDrawer);
                        }
                        if ui.button("Picker (Ctrl+Shift+I)").clicked() {
                            commands.push(DrawerCommand::StartElementPicker);
                        }
                    });
                });
                ui.separator();

                ui.horizontal(|ui| {
                    ui.selectable_value(&mut self.active_tab, DrawerTab::Plugins, "Plugins");
                    ui.selectable_value(&mut self.active_tab, DrawerTab::Themes, "Themes");
                    ui.selectable_value(&mut self.active_tab, DrawerTab::QuickCss, "QuickCSS");
                    ui.selectable_value(
                        &mut self.active_tab,
                        DrawerTab::Diagnostics,
                        "Diagnostics",
                    );
                });
                ui.separator();

                match self.active_tab {
                    DrawerTab::Plugins => self.render_plugins_tab(ui, muted, warning, &mut commands),
                    DrawerTab::Themes => self.render_themes_tab(ui, muted, danger, &mut commands),
                    DrawerTab::QuickCss => {
                        self.render_quickcss_tab(ui, muted, danger, &mut commands)
                    }
                    DrawerTab::Diagnostics => {
                        self.render_diagnostics_tab(ui, muted, positive, warning, danger, &mut commands)
                    }
                }
            });

        let r = resp.response.rect;
        self.width = r.width();
        self.last_panel_rect = Some(ClipRectF::new(r.min.x, r.min.y, r.max.x, r.max.y));
        commands
    }

    fn render_plugins_tab(
        &mut self,
        ui: &mut egui::Ui,
        muted: Color32,
        warning: Color32,
        commands: &mut Vec<DrawerCommand>,
    ) {
        ui.horizontal(|ui| {
            ui.label("Search:");
            ui.add(
                TextEdit::singleline(&mut self.plugin_search)
                    .hint_text("Filter plugins...")
                    .desired_width(f32::INFINITY),
            );
        });
        ui.add_space(6.0);

        let query = self.plugin_search.to_ascii_lowercase();
        ScrollArea::vertical().show(ui, |ui| {
            for entry in &mut self.plugins {
                if !query.is_empty()
                    && !entry.manifest.name.to_ascii_lowercase().contains(&query)
                    && !entry.manifest.id.to_ascii_lowercase().contains(&query)
                {
                    continue;
                }
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let mut enabled = entry.enabled;
                        if ui.checkbox(&mut enabled, "").changed() {
                            entry.enabled = enabled;
                            commands.push(DrawerCommand::TogglePlugin {
                                plugin_id: entry.manifest.id.clone(),
                                enabled,
                            });
                        }
                        ui.label(RichText::new(&entry.manifest.name).strong());
                        ui.label(RichText::new(&entry.manifest.version).small().color(muted));
                        if entry.manifest.is_wasm {
                            ui.label(RichText::new("[WASM]").small().color(warning));
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button("Reload").clicked() {
                                commands.push(DrawerCommand::ReloadPlugin {
                                    plugin_id: entry.manifest.id.clone(),
                                });
                            }
                            if !entry.settings_defs.is_empty() {
                                let is_open = self.selected_plugin.as_deref()
                                    == Some(entry.manifest.id.as_str());
                                let label = if is_open { "Hide Settings" } else { "Settings" };
                                if ui.small_button(label).clicked() {
                                    self.selected_plugin = if is_open {
                                        None
                                    } else {
                                        Some(entry.manifest.id.clone())
                                    };
                                }
                            }
                        });
                    });
                    ui.label(RichText::new(&entry.manifest.description).small().color(muted));

                    if self.selected_plugin.as_deref() == Some(entry.manifest.id.as_str()) {
                        ui.separator();
                        render_plugin_settings_form(
                            ui,
                            &entry.manifest.id,
                            &entry.settings_defs,
                            &mut entry.settings_values,
                            muted,
                            commands,
                        );
                    }
                });
                ui.add_space(4.0);
            }
        });
    }

    fn render_themes_tab(
        &mut self,
        ui: &mut egui::Ui,
        muted: Color32,
        danger: Color32,
        commands: &mut Vec<DrawerCommand>,
    ) {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.label(RichText::new("Underlay Wallpaper Controls").strong());
            let op_changed = ui
                .add(
                    egui::Slider::new(&mut self.wallpaper_opacity, 0.0..=1.0)
                        .text("Opacity"),
                )
                .changed();
            let blur_changed = ui
                .add(
                    egui::Slider::new(&mut self.wallpaper_blur_px, 0.0..=32.0)
                        .text("Blur (px)"),
                )
                .changed();
            if op_changed || blur_changed {
                commands.push(DrawerCommand::UpdateWallpaper {
                    opacity: self.wallpaper_opacity,
                    blur_px: self.wallpaper_blur_px,
                });
            }
        });
        ui.add_space(6.0);

        ScrollArea::vertical().show(ui, |ui| {
            for theme in &mut self.themes {
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let mut enabled = theme.enabled;
                        if ui.checkbox(&mut enabled, "").changed() {
                            theme.enabled = enabled;
                            commands.push(DrawerCommand::ToggleTheme {
                                theme_id: theme.id.clone(),
                                enabled,
                            });
                        }
                        ui.label(RichText::new(&theme.name).strong());
                        if theme.is_legacy {
                            ui.label(RichText::new("[Tier-A Legacy]").small().color(muted));
                        }
                    });
                    if let Some(desc) = &theme.description {
                        ui.label(RichText::new(desc).small().color(muted));
                    }
                    if !theme.diagnostics.is_empty() {
                        ui.label(
                            RichText::new(format!("{} import notices", theme.diagnostics.len()))
                                .small()
                                .color(danger),
                        );
                    }
                });
                ui.add_space(4.0);
            }
        });
    }

    fn render_quickcss_tab(
        &mut self,
        ui: &mut egui::Ui,
        muted: Color32,
        danger: Color32,
        commands: &mut Vec<DrawerCommand>,
    ) {
        ui.horizontal(|ui| {
            if ui.button("Apply QuickCSS").clicked() {
                commands.push(DrawerCommand::ApplyQuickCss {
                    css: self.quick_css.clone(),
                });
            }
            ui.checkbox(&mut self.quick_css_auto_apply, "Live reload");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Open WebView2 Studio").clicked() {
                    commands.push(DrawerCommand::OpenWebViewStudio);
                }
            });
        });

        if let Some(err) = &self.quick_css_error {
            ui.label(RichText::new(err).small().color(danger));
        } else {
            ui.label(
                RichText::new("Write SunriseSS rules (#id, [id^=\"message-row-\"], view(...), leyline(...))")
                    .small()
                    .color(muted),
            );
        }

        let edit = TextEdit::multiline(&mut self.quick_css)
            .code_editor()
            .desired_rows(20)
            .desired_width(f32::INFINITY);
        if ui.add(edit).changed() && self.quick_css_auto_apply {
            commands.push(DrawerCommand::ApplyQuickCss {
                css: self.quick_css.clone(),
            });
        }
    }

    fn render_diagnostics_tab(
        &mut self,
        ui: &mut egui::Ui,
        muted: Color32,
        positive: Color32,
        warning: Color32,
        danger: Color32,
        commands: &mut Vec<DrawerCommand>,
    ) {
        ScrollArea::vertical().show(ui, |ui| {
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.label(RichText::new("Runtime Status").strong());
                ui.label(format!(
                    "Phoenix Build: {}",
                    if self.diagnostics.build_version.is_empty() {
                        "unknown"
                    } else {
                        &self.diagnostics.build_version
                    }
                ));
                ui.label(format!("Boot Stage: {:?}", self.diagnostics.boot_stage));
                ui.label(format!("Boot Phase: {:?}", self.diagnostics.boot_phase));
                ui.label(format!(
                    "Tracking Allocator Live Bytes: {}",
                    self.diagnostics.allocator_live_bytes
                ));
                let (text, color) = telemetry_status(&self.diagnostics, positive, danger);
                ui.label(RichText::new(text).color(color));
                ui.label(
                    RichText::new(format!(
                        "Stopped since Discord started: {} analytics, {} crash reports",
                        self.diagnostics.blocked_telemetry_requests,
                        self.diagnostics.blocked_crash_reports
                    ))
                    .small()
                    .color(positive),
                );
            });

            ui.add_space(6.0);
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.label(RichText::new("SunriseCaps Matrix").strong());
                render_cap_tier(ui, "Tier 0 (OS / COM)", SunriseCaps::tier0(), self.diagnostics.caps, positive, danger);
                render_cap_tier(ui, "Tier 1 (Core Choke Points)", SunriseCaps::tier1(), self.diagnostics.caps, positive, danger);
                render_cap_tier(ui, "Tier 2 (GPUI / Leyline)", SunriseCaps::tier2(), self.diagnostics.caps, positive, danger);
                render_cap_tier(ui, "Tier A Components", SunriseCaps::tier_components(), self.diagnostics.caps, positive, danger);
            });

            ui.add_space(6.0);
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.label(RichText::new("Quarantined Hooks").strong());
                if self.diagnostics.quarantined_hooks.is_empty() {
                    ui.label(RichText::new("None").small().color(positive));
                } else {
                    for hook in &self.diagnostics.quarantined_hooks {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(hook).color(danger));
                            if ui.small_button("Unquarantine").clicked() {
                                commands.push(DrawerCommand::UnquarantineHook {
                                    hook_id: hook.clone(),
                                });
                            }
                        });
                    }
                }
            });

            ui.add_space(6.0);
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.label(RichText::new("Slot Status").strong());
                for slot in &self.diagnostics.slots {
                    let (tag, col) = match slot.status {
                        SlotStatus::ActiveNative => ("NATIVE", positive),
                        SlotStatus::DegradedOverlay => ("OVERLAY", warning),
                        SlotStatus::Unavailable => ("OFFLINE", danger),
                    };
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&slot.slot_id).monospace());
                        ui.label(RichText::new(tag).small().color(col));
                        if let Some(reason) = &slot.fallback_reason {
                            ui.label(RichText::new(reason).small().color(muted));
                        }
                    });
                }
            });
        });
    }
}

fn telemetry_status(
    diagnostics: &DiagnosticsSnapshot,
    positive: Color32,
    danger: Color32,
) -> (String, Color32) {
    if !diagnostics.telemetry_shield_enabled {
        ("Discord's analytics and crash reports are not blocked".to_owned(), danger)
    } else if !diagnostics.unblocked_analytics.is_empty() {
        let requests = diagnostics.unblocked_analytics.join(", ");
        (format!("This version of Discord still sends {requests}"), danger)
    } else {
        ("Discord's analytics and crash reports are blocked".to_owned(), positive)
    }
}

fn render_cap_tier(
    ui: &mut egui::Ui,
    title: &str,
    tier_mask: SunriseCaps,
    active: SunriseCaps,
    positive: Color32,
    danger: Color32,
) {
    ui.label(RichText::new(title).small().strong());
    ui.horizontal_wrapped(|ui| {
        for (name, flag) in tier_mask.iter_names() {
            let on = active.contains(flag);
            let col = if on { positive } else { danger };
            ui.label(RichText::new(format!("[{name}]")).small().color(col));
        }
    });
}

fn render_plugin_settings_form(
    ui: &mut egui::Ui,
    plugin_id: &str,
    defs: &[PluginSettingDef],
    values: &mut BTreeMap<String, serde_json::Value>,
    muted: Color32,
    commands: &mut Vec<DrawerCommand>,
) {
    for def in defs {
        let current = values
            .entry(def.key.clone())
            .or_insert_with(|| {
                serde_json::from_str(&def.default_json).unwrap_or(serde_json::Value::Null)
            });

        ui.horizontal(|ui| {
            ui.label(&def.label);
            match def.option_type {
                SettingOptionType::Boolean => {
                    let mut b = current.as_bool().unwrap_or(false);
                    if ui.checkbox(&mut b, "").changed() {
                        *current = serde_json::Value::Bool(b);
                        commands.push(DrawerCommand::UpdatePluginSetting {
                            plugin_id: plugin_id.to_owned(),
                            key: def.key.clone(),
                            value_json: current.to_string(),
                        });
                    }
                }
                SettingOptionType::String | SettingOptionType::Color | SettingOptionType::Keybind => {
                    let mut s = current.as_str().unwrap_or("").to_owned();
                    if ui.text_edit_singleline(&mut s).changed() {
                        *current = serde_json::Value::String(s);
                        commands.push(DrawerCommand::UpdatePluginSetting {
                            plugin_id: plugin_id.to_owned(),
                            key: def.key.clone(),
                            value_json: current.to_string(),
                        });
                    }
                }
                SettingOptionType::Secret => {
                    let mut s = current.as_str().unwrap_or("").to_owned();
                    if ui.add(TextEdit::singleline(&mut s).password(true)).changed() {
                        *current = serde_json::Value::String(s);
                        commands.push(DrawerCommand::UpdatePluginSetting {
                            plugin_id: plugin_id.to_owned(),
                            key: def.key.clone(),
                            value_json: current.to_string(),
                        });
                    }
                }
                SettingOptionType::Button => {
                    if ui.button(&def.label).clicked() {
                        commands.push(DrawerCommand::UpdatePluginSetting {
                            plugin_id: plugin_id.to_owned(),
                            key: def.key.clone(),
                            value_json: "true".to_owned(),
                        });
                    }
                }
                SettingOptionType::Integer => {
                    let mut n = current.as_i64().unwrap_or(0);
                    let min = def.min.unwrap_or(i32::MIN as f64) as i64;
                    let max = def.max.unwrap_or(i32::MAX as f64) as i64;
                    if ui.add(egui::DragValue::new(&mut n).range(min..=max)).changed() {
                        *current = serde_json::Value::from(n);
                        commands.push(DrawerCommand::UpdatePluginSetting {
                            plugin_id: plugin_id.to_owned(),
                            key: def.key.clone(),
                            value_json: current.to_string(),
                        });
                    }
                }
                SettingOptionType::Number => {
                    let mut f = current.as_f64().unwrap_or(0.0);
                    if ui.add(egui::DragValue::new(&mut f)).changed() {
                        *current = serde_json::json!(f);
                        commands.push(DrawerCommand::UpdatePluginSetting {
                            plugin_id: plugin_id.to_owned(),
                            key: def.key.clone(),
                            value_json: current.to_string(),
                        });
                    }
                }
                SettingOptionType::Slider => {
                    let mut f = current.as_f64().unwrap_or(0.0);
                    let min = def.min.unwrap_or(0.0);
                    let max = def.max.unwrap_or(100.0);
                    let mut slider = egui::Slider::new(&mut f, min..=max);
                    if let Some(step) = def.step {
                        slider = slider.step_by(step);
                    }
                    if ui.add(slider).changed() {
                        *current = serde_json::json!(f);
                        commands.push(DrawerCommand::UpdatePluginSetting {
                            plugin_id: plugin_id.to_owned(),
                            key: def.key.clone(),
                            value_json: current.to_string(),
                        });
                    }
                }
                SettingOptionType::Select => {
                    let mut selected = current.as_str().unwrap_or("").to_owned();
                    egui::ComboBox::from_id_salt((plugin_id, &def.key))
                        .selected_text(selected.clone())
                        .show_ui(ui, |ui| {
                            for choice in &def.choices {
                                if ui
                                    .selectable_value(
                                        &mut selected,
                                        choice.value.clone(),
                                        &choice.label,
                                    )
                                    .changed()
                                {
                                    *current = serde_json::Value::String(selected.clone());
                                    commands.push(DrawerCommand::UpdatePluginSetting {
                                        plugin_id: plugin_id.to_owned(),
                                        key: def.key.clone(),
                                        value_json: current.to_string(),
                                    });
                                }
                            }
                        });
                }
                SettingOptionType::Component | SettingOptionType::Custom => {
                    ui.label(RichText::new("(custom component)").small().color(muted));
                }
            }
        });
        if !def.description.is_empty() {
            ui.label(RichText::new(&def.description).small().color(muted));
        }
    }
}

fn rgba_to_color32(rgba: [u8; 4]) -> Color32 {
    Color32::from_rgba_unmultiplied(rgba[0], rgba[1], rgba[2], rgba[3])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_says_what_discord_still_sends() {
        let (positive, danger) = (Color32::GREEN, Color32::RED);
        let mut diagnostics = DiagnosticsSnapshot::default();
        let status = telemetry_status(&diagnostics, positive, danger);
        assert_eq!(status.1, positive);

        diagnostics.unblocked_analytics = vec!["POST /science", "POST /beaker"];
        let status = telemetry_status(&diagnostics, positive, danger);
        assert!(status.0.ends_with("still sends POST /science, POST /beaker"));
        assert_eq!(status.1, danger);

        diagnostics.telemetry_shield_enabled = false;
        let status = telemetry_status(&diagnostics, positive, danger);
        assert!(status.0.ends_with("not blocked"));
        assert_eq!(status.1, danger);
    }
}
