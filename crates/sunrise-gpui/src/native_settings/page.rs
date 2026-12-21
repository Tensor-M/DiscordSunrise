//! What the Sunrise page in Discord's settings looks like and how it moves.
//!
//! Sizes and spacing follow Discord's own settings pages: one column of at most 696 px, item
//! cards like the ones under Connections, and plain rows for settings. Every element that can be
//! clicked only gets an id here. [`dispatch_native_settings_hit`](super::dispatch_native_settings_hit)
//! decides what it does.

use parking_lot::Mutex;
use rustc_hash::FxHashMap;
use std::ffi::c_void;
use sunrise_abi::{
    AlignValue, Edges, JustifyValue, LengthValue, ModalSize, ModalSpec, NodeId, TabItemSpec,
    UiEvent, UiNode,
};

use super::{
    EditListingField, MarketplaceReportReason, NativeAuthorBadge, NativeMarketplaceEntry,
    NativePluginRow, NativePluginSettingItem, NativeSettingsPageSnapshot, NativeThemeRow,
    PluginCategoryFilter, PluginFilterMode, SettingsUiState, SunriseSettingsTab,
    current_settings_grid_columns, emit_setting_value, format_number_json,
    marketplace_install_progress, snapshot_store, ui_state, validate_discord_invite_url,
};
use crate::animations::{
    LAYER_SLIDE_TIMING, MENU_TIMING, MotionCurve, MotionPass, PhoenixTimingSpec,
    global_motion_engine,
};
use crate::dcomp::ClipRectF;
use crate::interaction::{
    ControlValue, PaintLayer, get_measured_anchor, set_pending_value, shown_bool, shown_number,
    shown_text,
};
use crate::markdown::build_markdown_nodes;
use crate::redraw::{RedrawSurface, record_surface_view};
use crate::seams::{StyleRefinementPatcher, global_seam_coordinator};
use crate::settings_shell::SUNRISE_NATIVE_PAGE_HOST_ID;
use crate::splicer::{
    PHOENIX_DIV_SIZE, PhoenixHostOps, patch_div_style_with, push_child_into_phoenix_div,
};
use crate::theme_tokens::{ColorToken, current_live_tokens, mana, sync_live_tokens_if_changed};
use crate::ui_kit::{
    ControlSize, InputView, ModalStage, RetainedNode, SwitchStyleMode, UiStyle, VnodeContext,
    badge, banner, button, card, col, divider, field_label, fill_col, format_slider_value,
    heading, icon_button, input_field, materialize_retained_node, menu_panel, menu_row,
    modal_shell, muted, progress_bar, radio, row, select_trigger, setting_row, sized_button,
    slider, switch, tabs, text, text_input, vnode_to_retained, wrapped_text,
};

const MOTION_SURFACE: &str = "settings";
const CONTENT_MAX_WIDTH: f32 = 696.0;
const PAGE_SLIDE_PX: f32 = 8.0;
const MENU_SLIDE_PX: f32 = 4.0;
const MENU_ROW_PX: f32 = 34.0;
const MENU_MAX_HEIGHT: f32 = 320.0;
const MENU_MIN_HEIGHT: f32 = 84.0;

const DIALOG_TIMING: PhoenixTimingSpec = PhoenixTimingSpec {
    enter_ms: 200.0,
    exit_ms: 120.0,
    enter_curve: MotionCurve::EaseOut,
    exit_curve: MotionCurve::EaseIn,
};

const ICON_SETTINGS: &str = "icons/Settings.svg";
const ICON_SEARCH: &str = "icons/MagnifyingGlass.svg";
const ICON_CLOSE: &str = "icons/XSmall.svg";
const ICON_MORE: &str = "icons/MoreHorizontal.svg";
const ICON_BACK: &str = "icons/ArrowSmallLeft.svg";
const ICON_REFRESH: &str = "icons/Refresh.svg";
const ICON_EXTERNAL: &str = "icons/LinkExternalSmall.svg";

/// Discord's element that the page scrolls in. It has its own padding around the page.
const PANE_ID: &str = "user-settings-content";
const PANE_PADDING_PX: f32 = 64.0;
const EMPTY_ROW_PX: f32 = 48.0;

pub(crate) fn pane_anchor_id(element_id: &str) -> Option<&'static str> {
    (element_id == PANE_ID).then_some(PANE_ID)
}

/// The page scrolls inside its pane. What has scrolled out lies under Discord's own controls.
pub(crate) fn is_outside_pane(x: f32, y: f32) -> bool {
    get_measured_anchor(PANE_ID)
        .is_some_and(|r| x < r.left || x > r.right || y < r.top || y > r.bottom)
}

pub(super) fn render_native_page_into_div(
    host: &dyn PhoenixHostOps,
    div_buf: &mut [u8; PHOENIX_DIV_SIZE],
    window: *mut c_void,
    app: *mut c_void,
) -> bool {
    let _ = sync_live_tokens_if_changed();
    record_surface_view(RedrawSurface::SettingsPage, window);
    let pass = MotionPass::begin(MOTION_SURFACE, window);

    let page = build_settings_page();
    let patcher = global_seam_coordinator()
        .map(|s| s.style_patcher.read().clone())
        .unwrap_or_else(StyleRefinementPatcher::canonical);
    let tokens = current_live_tokens();
    patch_div_style_with(
        host,
        div_buf,
        &patcher,
        &tokens,
        &page.style.taffy,
        &page.style.visual,
        Some(&page.style.extra),
    );
    for child in &page.children {
        let elem = match materialize_retained_node(host, &patcher, &tokens, child, window, app) {
            Ok(elem) => elem,
            Err(err) => {
                tracing::warn!(error = %err, "could not draw the Sunrise settings page");
                return false;
            }
        };
        if push_child_into_phoenix_div(host, div_buf, elem).is_err() {
            host.release_any_element(elem);
        }
    }
    pass.complete();
    true
}

/// The whole page as it is right now, before any of it is turned into Phoenix elements.
pub fn build_settings_page() -> RetainedNode {
    let snap = snapshot_store().read().clone();
    let state = ui_state().lock().clone();
    let stage = visible_stage();

    let content = col()
        .with_style(|s| {
            let mut s = s.w_full().gap(24.0);
            s.taffy.max_width = Some(LengthValue::Px(CONTENT_MAX_WIDTH));
            s
        })
        .child(page_title())
        .child(tab_bar(&snap, state.active_tab))
        .children(notices(&snap, &state))
        .child(slide_in(active_view(&snap, &state), &state));

    let dialog = DIALOG.present(active_dialog(&snap, &state, stage), slide_dialog);
    let menu = active_menu(&snap, &state, stage);
    let backdrop = menu.is_some().then(|| menu_backdrop(stage));
    let menu = MENU.present(menu, slide_menu);

    let min_height = dialog
        .is_some()
        .then_some(stage.top + stage.height - PANE_PADDING_PX);
    col()
        .with_style(|s| {
            let mut s = s
                .w_full()
                .min_size(None, min_height)
                .align(AlignValue::Center)
                .justify(JustifyValue::Start)
                .gap(0.0)
                .p(0.0)
                .margin(Edges {
                    bottom: -EMPTY_ROW_PX,
                    ..Default::default()
                });
            // The page is added to an empty settings row. In reverse, that row's own space is
            // below the page and not above it.
            s.extra.flex_reverse = true;
            s
        })
        .child(content)
        .child_opt(dialog)
        .child_opt(backdrop)
        .child_opt(menu)
}

/// Something that floats above the page. It is drawn a moment longer than it is open, so that
/// it can fade out.
struct Overlay {
    motion_key: &'static str,
    timing: PhoenixTimingSpec,
    last_shown: Mutex<Option<RetainedNode>>,
}

static DIALOG: Overlay = Overlay {
    motion_key: "overlay:dialog",
    timing: DIALOG_TIMING,
    last_shown: Mutex::new(None),
};
static MENU: Overlay = Overlay {
    motion_key: "overlay:menu",
    timing: MENU_TIMING,
    last_shown: Mutex::new(None),
};

impl Overlay {
    fn present(
        &self,
        open: Option<RetainedNode>,
        place: impl FnOnce(RetainedNode, f32) -> RetainedNode,
    ) -> Option<RetainedNode> {
        let target = if open.is_some() { 1.0 } else { 0.0 };
        let shown = global_motion_engine()
            .lock()
            .drive(self.motion_key, target, self.timing);
        let mut last_shown = self.last_shown.lock();
        let node = match open {
            Some(node) => {
                *last_shown = Some(node.clone());
                node
            }
            None if shown > 0.01 => without_input(last_shown.clone()?),
            None => {
                *last_shown = None;
                return None;
            }
        };
        Some(if shown < 1.0 { place(node, shown) } else { node })
    }
}

pub(super) fn forget_motion() {
    *DIALOG.last_shown.lock() = None;
    *MENU.last_shown.lock() = None;
    global_motion_engine().lock().forget_surface(MOTION_SURFACE);
}

fn without_input(mut node: RetainedNode) -> RetainedNode {
    node.blocks_clicks = false;
    node.on_click = None;
    node.on_change = None;
    node.handler_id = None;
    node.bind = None;
    node.slider = None;
    node.focus_input = None;
    node.style.extra.mouse_cursor = None;
    node.style.hover = None;
    node.style.pressed = None;
    node.children = node.children.into_iter().map(without_input).collect();
    node
}

fn slide_dialog(mut scrim: RetainedNode, shown: f32) -> RetainedNode {
    scrim.style = scrim.style.opacity(shown);
    if let Some(window) = scrim
        .children
        .first_mut()
        .and_then(|centred| centred.children.first_mut())
    {
        window.style = std::mem::take(&mut window.style).shift(0.0, (1.0 - shown) * PAGE_SLIDE_PX);
    }
    scrim
}

fn slide_menu(mut menu: RetainedNode, shown: f32) -> RetainedNode {
    if let Some([Some(LengthValue::Px(top)), ..]) = &mut menu.style.taffy.inset {
        *top -= (1.0 - shown) * MENU_SLIDE_PX;
    }
    menu.style = menu.style.opacity(shown);
    menu
}

/// Each tab, and each package within the marketplace, slides in when it is opened.
fn slide_in(view: RetainedNode, state: &SettingsUiState) -> RetainedNode {
    let package = state.selected_marketplace_id.as_deref().unwrap_or_default();
    let shown = global_motion_engine().lock().enter(
        &format!("page:{}:{package}", state.active_tab.as_str()),
        LAYER_SLIDE_TIMING,
    );
    if shown >= 1.0 {
        return view;
    }
    view.with_style(|s| s.opacity(shown).shift(0.0, (1.0 - shown) * PAGE_SLIDE_PX))
}

/// The part of the page that is scrolled into view, so that dialogs open where they can be seen.
fn visible_stage() -> ModalStage {
    let (Some(host), Some(pane)) = (
        get_measured_anchor(SUNRISE_NATIVE_PAGE_HOST_ID),
        get_measured_anchor(PANE_ID),
    ) else {
        return ModalStage::default();
    };
    ModalStage {
        top: pane.top - host.top,
        height: pane.height().max(320.0),
        margins: Edges {
            top: (host.top - pane.top).max(0.0),
            right: (pane.right - host.right).max(0.0),
            bottom: (pane.bottom - host.bottom).max(0.0),
            left: (host.left - pane.left).max(0.0),
        },
    }
}

fn page_title() -> RetainedNode {
    col()
        .with_style(|s| s.w_full().gap(4.0))
        .child(heading("Sunrise", 1))
        .child(wrapped_text("Plugins and themes for Discord."))
}

fn tab_bar(snap: &NativeSettingsPageSnapshot, active: SunriseSettingsTab) -> RetainedNode {
    let tab = |tab: SunriseSettingsTab, label: String| TabItemSpec {
        id: tab.as_str().to_owned(),
        label,
        badge: None,
    };
    tabs(
        "sunrise-tab-bar",
        "sunrise-tab-",
        active.as_str(),
        &[
            tab(
                SunriseSettingsTab::Plugins,
                format!("Plugins ({})", snap.plugins.len()),
            ),
            tab(
                SunriseSettingsTab::Marketplace,
                format!("Marketplace ({})", snap.marketplace.len()),
            ),
            tab(
                SunriseSettingsTab::Themes,
                format!("Themes ({})", snap.themes.len()),
            ),
            tab(SunriseSettingsTab::Settings, "Settings".to_owned()),
        ],
    )
}

fn notices(snap: &NativeSettingsPageSnapshot, state: &SettingsUiState) -> Vec<RetainedNode> {
    let mut out = Vec::new();
    if let Some(error) = &state.error_banner {
        out.push(
            banner("sunrise-error-banner", ColorToken::Danger, error).child(icon_button(
                "sunrise-error-dismiss",
                ICON_CLOSE,
                12.0,
                Some("Dismiss"),
            )),
        );
    }
    if state.last_copied_manifest.is_some() {
        out.push(banner(
            "sunrise-copied-banner",
            ColorToken::Positive,
            "Copied the package's SHA-256 and permissions.",
        ));
    }
    if snap.quarantined_count > 0 {
        let what = match snap.quarantined_count {
            1 => "1 Sunrise feature is".to_owned(),
            n => format!("{n} Sunrise features are"),
        };
        out.push(banner(
            "sunrise-quarantine-banner",
            ColorToken::Warning,
            format!("{what} off because they do not work with this version of Discord."),
        ));
    }
    out
}

fn active_view(snap: &NativeSettingsPageSnapshot, state: &SettingsUiState) -> RetainedNode {
    let opened = state.selected_marketplace_id.as_deref();
    match state.active_tab {
        SunriseSettingsTab::Plugins => plugins_view(snap, state),
        SunriseSettingsTab::Marketplace => match opened.and_then(|id| snap.package(id)) {
            Some(entry) => package_view(snap, entry),
            None => marketplace_view(snap, state),
        },
        SunriseSettingsTab::Themes => themes_view(snap, state),
        SunriseSettingsTab::Settings => tools_view(snap),
    }
}

fn view(children: Vec<RetainedNode>) -> RetainedNode {
    col()
        .with_style(|s| s.w_full().gap(16.0))
        .children(children)
}

fn matches_search(state: &SettingsUiState, fields: [&str; 3]) -> bool {
    let query = state.search_query.trim().to_lowercase();
    query.is_empty() || fields.iter().any(|f| f.to_lowercase().contains(&query))
}

fn matches_mode(state: &SettingsUiState, is_on: bool) -> bool {
    match state.filter_mode {
        PluginFilterMode::All => true,
        PluginFilterMode::Enabled => is_on,
        PluginFilterMode::Disabled => !is_on,
    }
}

fn plugins_view(snap: &NativeSettingsPageSnapshot, state: &SettingsUiState) -> RetainedNode {
    let cards: Vec<RetainedNode> = snap
        .plugins
        .iter()
        .filter(|p| matches_mode(state, p.enabled))
        .filter(|p| matches_search(state, [&p.name, &p.description, &p.id]))
        .map(plugin_card)
        .collect();
    let mut children = vec![toolbar(state, "Search plugins", Vec::new())];
    if !cards.is_empty() {
        children.extend(cards);
    } else if snap.plugins.is_empty() {
        children.push(empty_state(
            "sunrise-empty-plugins",
            "No plugins yet",
            "Plugins you install from the Marketplace show up here.",
        ));
    } else {
        children.push(no_results("sunrise-empty-plugins"));
    }
    view(children)
}

fn themes_view(snap: &NativeSettingsPageSnapshot, state: &SettingsUiState) -> RetainedNode {
    let cards: Vec<RetainedNode> = snap
        .themes
        .iter()
        .filter(|t| matches_search(state, [&t.name, &t.description, &t.id]))
        .map(theme_card)
        .collect();
    let mut children = vec![toolbar(state, "Search themes", Vec::new())];
    if !cards.is_empty() {
        children.extend(cards);
    } else if snap.themes.is_empty() {
        children.push(empty_state(
            "sunrise-empty-themes",
            "No themes yet",
            "Put .css files into your Sunrise themes folder to use them here.",
        ));
    } else {
        children.push(no_results("sunrise-empty-themes"));
    }
    view(children)
}

fn marketplace_view(snap: &NativeSettingsPageSnapshot, state: &SettingsUiState) -> RetainedNode {
    let submit_label = if state.submit_guide_open {
        "Hide Guide"
    } else {
        "Submit Plugin"
    };
    let actions = vec![
        icon_button(
            "sunrise-market-refresh",
            ICON_REFRESH,
            20.0,
            Some("Refresh the catalog"),
        ),
        sized_button(
            "sunrise-market-submit-toggle",
            submit_label,
            "secondary",
            ControlSize::Large,
            None,
            false,
        ),
    ];
    let mut children = vec![
        toolbar(state, "Search the Marketplace", actions),
        category_chips(state.category_filter),
    ];
    if state.submit_guide_open {
        children.push(card(
            "sunrise-market-submit-guide",
            Some("Submit a Plugin to Sunrise Marketplace"),
            Some(
                "Build your package with bun run build, sign its manifest and include the SHA-256. \
                 Then add it to the DiscordSunrise registry.",
            ),
            Vec::new(),
        ));
    }
    let cards: Vec<RetainedNode> = snap
        .marketplace
        .iter()
        .filter(|m| matches_mode(state, m.installed))
        .filter(|m| {
            state
                .category_filter
                .matches_category(&m.category, m.installed)
        })
        .filter(|m| matches_search(state, [&m.name, &m.description, &m.id]))
        .map(|m| package_card(snap, m))
        .collect();
    if !cards.is_empty() {
        children.push(card_grid(cards, current_settings_grid_columns().min(2)));
    } else if snap.marketplace.is_empty() {
        children.push(empty_state(
            "sunrise-empty-marketplace",
            "The catalog is empty",
            "Refresh it to look for plugins again.",
        ));
    } else {
        children.push(no_results("sunrise-empty-marketplace"));
    }
    view(children)
}

fn empty_state(id: &str, title: &str, body: &str) -> RetainedNode {
    let centred = |node: RetainedNode| {
        row()
            .with_style(|s| s.max_w(440.0).justify(JustifyValue::Center))
            .child(node)
    };
    col()
        .with_id(id)
        .with_style(|s| {
            s.w_full()
                .min_size(None, Some(200.0))
                .align(AlignValue::Center)
                .justify(JustifyValue::Center)
                .gap(8.0)
        })
        .child(centred(text(title).with_style(|s| {
            s.font_size(20.0)
                .line_height(24.0)
                .font_weight(600)
                .fg(mana("text_strong"))
        })))
        .child(centred(text(body).with_style(|s| {
            s.text_lg().fg(ColorToken::TextMuted.to_color_value())
        })))
}

fn no_results(id: &str) -> RetainedNode {
    empty_state(id, "Nothing found", "Try another search or filter.")
}

fn toolbar(
    state: &SettingsUiState,
    placeholder: &str,
    actions: Vec<RetainedNode>,
) -> RetainedNode {
    let clear = (!state.search_query.is_empty()).then(|| {
        icon_button(
            "sunrise-search-clear",
            ICON_CLOSE,
            12.0,
            Some("Clear search"),
        )
    });
    let search = input_field(
        "sunrise-search-input",
        InputView {
            value: state.search_query.clone(),
            placeholder: placeholder.to_owned(),
            caret: state.search_focused.then_some(state.search_query.len()),
            leading_icon: Some(ICON_SEARCH.to_owned()),
            ..Default::default()
        },
        ControlSize::Medium,
    )
    .with_style(|s| {
        s.flex_grow(1.0)
            .flex_shrink(1.0)
            .flex_basis(LengthValue::Px(0.0))
    })
    .child_opt(clear);

    let marketplace = state.active_tab == SunriseSettingsTab::Marketplace;
    let filter = (state.active_tab != SunriseSettingsTab::Themes).then(|| {
        select_trigger(
            "sunrise-filter-dropdown-trigger",
            state.filter_mode.label(marketplace),
            state.filter_dropdown_open,
        )
        .with_style(|s| s.w(140.0).flex_shrink(0.0))
    });
    row()
        .with_style(|s| s.w_full().align(AlignValue::Center).gap(8.0))
        .child(search)
        .child_opt(filter)
        .children(actions)
}

fn category_chips(active: PluginCategoryFilter) -> RetainedNode {
    let chips = PluginCategoryFilter::ALL
        .iter()
        .map(|category| {
            sized_button(
                format!("sunrise-cat-{}", category.as_str()),
                category.label(true),
                if *category == active {
                    "primary"
                } else {
                    "secondary"
                },
                ControlSize::Small,
                None,
                false,
            )
        })
        .collect();
    row()
        .with_style(|s| s.w_full().wrap().gap(8.0))
        .children(chips)
}

fn on_card(node: RetainedNode) -> RetainedNode {
    node.with_layer(PaintLayer::ElevatedCard)
}

/// A name with a description, and controls at the end of the line.
fn item_card(
    id: String,
    title: Vec<RetainedNode>,
    description: &str,
    controls: Vec<RetainedNode>,
) -> RetainedNode {
    let about = fill_col()
        .with_style(|s| s.gap(4.0))
        .child(
            row()
                .with_style(|s| s.w_full().wrap().align(AlignValue::Center).gap(8.0))
                .children(title),
        )
        .child_opt((!description.is_empty()).then(|| wrapped_text(description)));
    card(id, None, None, Vec::new()).child(
        row()
            .with_style(|s| s.w_full().align(AlignValue::Center).gap(16.0))
            .child(about)
            .child(
                row()
                    .with_style(|s| s.flex_shrink(0.0).align(AlignValue::Center).gap(8.0))
                    .children(controls),
            ),
    )
}

fn plugin_switch(plugin_id: &str, reported: bool) -> RetainedNode {
    let id = format!("sunrise-plugin-toggle-{plugin_id}");
    let is_on = shown_bool(&id, reported);
    on_card(switch(id, is_on, false, SwitchStyleMode::Drawn))
}

fn plugin_card(plugin: &NativePluginRow) -> RetainedNode {
    let gear = (!plugin.settings.is_empty()).then(|| {
        on_card(icon_button(
            format!("sunrise-plugin-gear-{}", plugin.id),
            ICON_SETTINGS,
            16.0,
            Some("Plugin settings"),
        ))
    });
    item_card(
        format!("sunrise-plugin-{}", plugin.id),
        vec![
            heading(&plugin.name, 2),
            muted(format!("v{}", plugin.version)),
            badge(&plugin.category, None, None),
        ],
        &plugin.description,
        gear.into_iter()
            .chain([plugin_switch(&plugin.id, plugin.enabled)])
            .collect(),
    )
}

fn theme_card(theme: &NativeThemeRow) -> RetainedNode {
    let id = format!("sunrise-theme-toggle-{}", theme.id);
    let is_on = shown_bool(&id, theme.enabled);
    item_card(
        format!("sunrise-theme-{}", theme.id),
        vec![heading(&theme.name, 2)],
        &theme.description,
        vec![on_card(switch(id, is_on, false, SwitchStyleMode::Drawn))],
    )
}

fn card_grid(cards: Vec<RetainedNode>, columns: usize) -> RetainedNode {
    if columns <= 1 {
        return col()
            .with_style(|s| s.w_full().gap(16.0))
            .children(cards);
    }
    let cell = |card: Option<RetainedNode>| {
        fill_col()
            .with_style(|s| s.flex_basis(LengthValue::Px(0.0)))
            .child_opt(card.map(|card| card.with_style(|s| s.flex_grow(1.0))))
    };
    let mut lines = Vec::new();
    let mut cards = cards.into_iter().peekable();
    while cards.peek().is_some() {
        let line = (0..columns).map(|_| cell(cards.next())).collect();
        lines.push(
            row()
                .with_style(|s| s.w_full().align(AlignValue::Stretch).gap(16.0))
                .children(line),
        );
    }
    col()
        .with_style(|s| s.w_full().gap(16.0))
        .children(lines)
}

fn verified_badge(entry: &NativeMarketplaceEntry) -> Option<RetainedNode> {
    entry.verified_signature.then(|| {
        badge(
            "Verified",
            Some(mana("chip_green_dark_background")),
            Some(mana("chip_green_dark_text")),
        )
    })
}

fn authors_line(authors: &[NativeAuthorBadge]) -> Option<String> {
    if authors.is_empty() {
        return None;
    }
    let names: Vec<String> = authors
        .iter()
        .map(|a| match a.role.as_deref() {
            Some(role) if !role.is_empty() => format!("{} ({role})", a.name),
            _ => a.name.clone(),
        })
        .collect();
    Some(format!("By {}", names.join(", ")))
}

/// Install button, install progress, or the switch and settings of an installed package.
fn package_controls(
    snap: &NativeSettingsPageSnapshot,
    entry: &NativeMarketplaceEntry,
) -> Vec<RetainedNode> {
    if let Some(progress) = marketplace_install_progress(&entry.id) {
        let percent = (progress * 100.0).round().clamp(0.0, 100.0);
        return vec![
            col()
                .with_style(|s| s.w(120.0).gap(4.0))
                .child(muted(format!("Installing {percent}%")))
                .child(progress_bar(Some(progress), false, 0.0)),
        ];
    }
    if !entry.installed {
        return vec![on_card(button(
            format!("sunrise-market-install-{}", entry.id),
            "Install",
            "primary",
            false,
        ))];
    }
    vec![
        on_card(icon_button(
            format!("sunrise-market-gear-{}", entry.id),
            ICON_SETTINGS,
            16.0,
            Some("Plugin settings"),
        )),
        plugin_switch(
            &entry.id,
            snap.is_plugin_enabled(&entry.id).unwrap_or(false),
        ),
    ]
}

fn more_button(entry: &NativeMarketplaceEntry) -> RetainedNode {
    on_card(icon_button(
        format!("sunrise-market-more-{}", entry.id),
        ICON_MORE,
        16.0,
        Some("More actions"),
    ))
}

fn package_card(
    snap: &NativeSettingsPageSnapshot,
    entry: &NativeMarketplaceEntry,
) -> RetainedNode {
    let header = row()
        .with_style(|s| s.w_full().align(AlignValue::Start).gap(8.0))
        .child(
            fill_col()
                .with_style(|s| s.gap(4.0))
                .child(heading(&entry.name, 2).with_style(UiStyle::truncate))
                .child(
                    muted(authors_line(&entry.authors).unwrap_or_else(|| entry.id.clone()))
                        .with_style(UiStyle::truncate),
                ),
        )
        .child(more_button(entry));
    let footer = row()
        .with_style(|s| {
            s.w_full()
                .min_size(None, Some(32.0))
                .align(AlignValue::Center)
                .justify(JustifyValue::SpaceBetween)
                .gap(8.0)
        })
        .child(
            row()
                .with_style(|s| s.align(AlignValue::Center).gap(8.0))
                .child(badge(&entry.category, None, None))
                .child_opt(verified_badge(entry)),
        )
        .child(
            row()
                .with_style(|s| s.flex_shrink(0.0).align(AlignValue::Center).gap(8.0))
                .children(package_controls(snap, entry)),
        );
    card(
        format!("sunrise-market-open-{}", entry.id),
        None,
        None,
        vec![
            header,
            fill_col()
                .with_style(|s| s.w_full())
                .child(wrapped_text(&entry.description).with_style(|s| s.max_lines(2))),
            footer,
        ],
    )
    .with_style(|s| {
        s.cursor_pointer()
            .hover(UiStyle::default().bg(mana("background_mod_normal")))
    })
}

fn package_view(
    snap: &NativeSettingsPageSnapshot,
    entry: &NativeMarketplaceEntry,
) -> RetainedNode {
    let back = row().child(
        sized_button(
            "sunrise-market-back",
            "Marketplace",
            "ghost",
            ControlSize::Medium,
            Some(ICON_BACK),
            false,
        )
        // Lines the label up with the page, not the button's edge.
        .with_style(|s| s.margin(Edges { left: -12.0, ..Default::default() })),
    );
    let mut controls = package_controls(snap, entry);
    controls.push(more_button(entry));
    let title = row()
        .with_style(|s| s.w_full().align(AlignValue::Center).gap(16.0))
        .child(
            fill_col()
                .with_style(|s| s.gap(4.0))
                .child(heading(&entry.name, 1).with_style(UiStyle::truncate))
                .child(
                    row()
                        .with_style(|s| s.w_full().wrap().align(AlignValue::Center).gap(8.0))
                        .child_opt(authors_line(&entry.authors).map(muted))
                        .child(muted(format!("v{}", entry.version)))
                        .child(badge(&entry.category, None, None))
                        .child_opt(verified_badge(entry)),
                ),
        )
        .child(
            row()
                .with_style(|s| s.flex_shrink(0.0).align(AlignValue::Center).gap(8.0))
                .children(controls),
        );
    let has_invite = entry
        .discord_server
        .as_deref()
        .and_then(validate_discord_invite_url)
        .is_some();
    let invite = has_invite.then(|| {
        row().child(sized_button(
            format!("sunrise-market-link-discord-{}", entry.id),
            "Discord Server",
            "secondary",
            ControlSize::Medium,
            Some(ICON_EXTERNAL),
            false,
        ))
    });
    let permissions = (!entry.permissions.is_empty()).then(|| {
        col()
            .with_style(|s| s.w_full().gap(8.0))
            .child(heading("Permissions", 3))
            .child(
                row().with_style(|s| s.w_full().wrap().gap(8.0)).children(
                    entry
                        .permissions
                        .iter()
                        .map(|permission| badge(permission, None, None))
                        .collect(),
                ),
            )
    });
    let readme = (!entry.readme_markdown.trim().is_empty()).then(|| {
        col()
            .with_style(|s| s.w_full().gap(16.0))
            .child(divider())
            .child(
                col()
                    .with_id("sunrise-markdown-readme")
                    .with_style(|s| s.w_full().gap(8.0))
                    .children(build_markdown_nodes(&entry.readme_markdown)),
            )
    });
    view(vec![
        back,
        title,
        wrapped_text(&entry.description).with_style(UiStyle::text_lg),
    ])
    .child_opt(invite)
    .child_opt(permissions)
    .child_opt(readme)
}

fn tools_view(snap: &NativeSettingsPageSnapshot) -> RetainedNode {
    let build = if snap.build_version.is_empty() {
        "Unknown"
    } else {
        &snap.build_version
    };
    let catalog_status = if snap.marketplace_status.is_empty() {
        "Verified"
    } else {
        &snap.marketplace_status
    };
    let catalog_source = if snap.marketplace_registry_url.is_empty() {
        "Using the catalog that comes with Sunrise."
    } else {
        &snap.marketplace_registry_url
    };
    let catalog = if catalog_status.contains(catalog_source) {
        catalog_status.to_owned()
    } else {
        format!("{catalog_status} \u{2022} {catalog_source}")
    };
    col()
        .with_style(|s| s.w_full().gap(8.0))
        .child(setting_row(
            "sunrise-tool-quickcss",
            "QuickCSS & Live Diagnostics",
            Some("Edit your own CSS, set a wallpaper and see what Sunrise is doing. Ctrl+Shift+S"),
            button("sunrise-quickcss-drawer", "Open", "primary", false),
        ))
        .child(setting_row(
            "sunrise-tool-picker",
            "GPUI Element Picker",
            Some("Point at any part of Discord to copy its CSS selector. Ctrl+Shift+I"),
            button("sunrise-element-picker", "Inspect", "secondary", false),
        ))
        .child(setting_row(
            "sunrise-tool-console",
            "Phoenix Runtime & Console",
            Some("See loaded plugins and run commands."),
            button("sunrise-runtime-console", "Open", "secondary", false),
        ))
        .child(setting_row(
            "sunrise-tool-marketplace-status",
            "Marketplace Catalog & Verification",
            Some(&catalog),
            button("sunrise-market-refresh", "Refresh", "secondary", false),
        ))
        .child(setting_row(
            "sunrise-tool-build",
            "Discord Version",
            None,
            muted(build).with_style(UiStyle::text_md),
        ))
}

fn active_dialog(
    snap: &NativeSettingsPageSnapshot,
    state: &SettingsUiState,
    stage: ModalStage,
) -> Option<RetainedNode> {
    if let Some(pid) = &state.report_modal_plugin_id {
        let name = snap.package(pid).map_or(pid.as_str(), |m| m.name.as_str());
        return Some(report_dialog(name, state.report_reason, stage));
    }
    if let Some(pid) = &state.edit_modal_plugin_id {
        let name = snap.package(pid).map_or(pid.as_str(), |m| m.name.as_str());
        return Some(edit_dialog(name, state, stage));
    }
    if let Some(pid) = &state.active_plugin_modal_id {
        if let Some(plugin) = snap.plugins.iter().find(|p| p.id == *pid) {
            let open_select = state.modal_open_select_key.as_deref();
            return Some(plugin_dialog(plugin, open_select, stage));
        }
        // An installed package that Sunrise has not loaded has nothing to configure.
        return snap.installed_package(pid).map(|entry| {
            let plugin = NativePluginRow {
                id: entry.id.clone(),
                name: entry.name.clone(),
                description: entry.description.clone(),
                ..Default::default()
            };
            plugin_dialog(&plugin, None, stage)
        });
    }
    state
        .active_custom_modal
        .as_ref()
        .map(|spec| custom_dialog(spec, stage))
}

fn plugin_dialog(
    plugin: &NativePluginRow,
    open_select: Option<&str>,
    stage: ModalStage,
) -> RetainedNode {
    let done = button("sunrise-modal-done", "Done", "primary", false);
    let (body, footer) = if plugin.settings.is_empty() {
        (
            vec![wrapped_text("This plugin has no settings.")],
            vec![done],
        )
    } else {
        let reset = button(
            format!("sunrise-modal-reset-{}", plugin.id),
            "Reset to Defaults",
            "danger-secondary",
            false,
        );
        let rows = plugin
            .settings
            .iter()
            .map(|item| setting_control(&plugin.id, item, open_select))
            .collect::<Vec<_>>();
        let list = col().with_style(|s| s.w_full().gap(8.0)).children(rows);
        (vec![list], vec![reset, done])
    };
    modal_shell(
        "sunrise-modal-card",
        format!("{} Settings", plugin.name),
        Some(plugin.description.as_str()).filter(|d| !d.is_empty()),
        540.0,
        stage,
        body,
        footer,
    )
}

/// Switches sit at the end of their row. Everything else needs the width and goes below its
/// label.
fn setting_control(
    plugin_id: &str,
    item: &NativePluginSettingItem,
    open_select: Option<&str>,
) -> RetainedNode {
    let compound = format!("{plugin_id}__{}", item.key);
    let row_id = format!("sunrise-modal-setting-row-{compound}");
    if let Some(reported) = item.bool_value {
        let id = format!("sunrise-plugin-setting-{compound}");
        let is_on = shown_bool(&id, reported);
        return setting_row(
            row_id,
            &item.label,
            Some(&item.description),
            switch(id, is_on, false, SwitchStyleMode::Drawn),
        );
    }

    if item.is_action {
        return setting_row(
            row_id,
            &item.label,
            Some(&item.description),
            button(
                format!("sunrise-modal-action-{compound}"),
                "Run",
                "secondary",
                false,
            ),
        );
    }

    let mut value_label = None;
    let control = if !item.select_options.is_empty() {
        let id = format!("sunrise-modal-select-trigger-{compound}");
        let selected = shown_text(&id, &item.selected_value);
        let label = item
            .select_options
            .iter()
            .find(|(value, _)| *value == selected)
            .map_or(selected.as_str(), |(_, label)| label.as_str());
        select_trigger(id, label, open_select == Some(compound.as_str()))
    } else if let Some((reported, min, max, step)) = item.slider {
        let id = format!("sunrise-modal-slider-track-{compound}");
        let value = shown_number(&id, reported);
        value_label = Some(format_slider_value(value, step));
        let (pid, key) = (plugin_id.to_owned(), item.key.clone());
        slider(id, value, min, max, step).on_change(move |ev| {
            if let UiEvent::Slider(next) = ev {
                emit_setting_value(&pid, &key, format_number_json(next));
            }
        })
    } else {
        text_setting(plugin_id, item, &compound)
    };
    col()
        .with_id(row_id)
        .with_style(|s| s.w_full().py(8.0).gap(8.0))
        .child(
            row()
                .with_style(|s| s.w_full().align(AlignValue::Start).gap(24.0))
                .child(fill_col().child(field_label(&item.label, Some(&item.description))))
                .child_opt(value_label.map(|value| {
                    text(value).with_style(|s| s.flex_shrink(0.0).line_height(20.0))
                })),
        )
        .child(control)
}

fn text_setting(plugin_id: &str, item: &NativePluginSettingItem, compound: &str) -> RetainedNode {
    let id = format!("sunrise-modal-input-{compound}");
    let lower_key = item.key.to_ascii_lowercase();
    let is_secret = item.is_secret
        || ["secret", "token", "password", "apikey"]
            .iter()
            .any(|word| lower_key.contains(word));
    let shown = shown_text(&id, &item.text_value);
    let (pid, key, input_id) = (plugin_id.to_owned(), item.key.clone(), id.clone());
    let is_numeric = item.numeric;
    text_input(
        id,
        format!("setting:{compound}"),
        shown,
        "",
        is_secret,
        is_numeric,
    )
    .on_change(move |ev| {
        let (UiEvent::Input(value) | UiEvent::Submit(value)) = ev else {
            return;
        };
        let json = if is_numeric {
            // Half typed numbers such as "-" are not saved.
            match (value.parse::<i64>(), value.parse::<f64>()) {
                (Ok(whole), _) => whole.to_string(),
                (_, Ok(number)) if number.is_finite() => serde_json::json!(number).to_string(),
                _ => return,
            }
        } else {
            serde_json::Value::from(value.as_str()).to_string()
        };
        set_pending_value(&input_id, ControlValue::Text(value));
        emit_setting_value(&pid, &key, json);
    })
}

fn report_dialog(
    package_name: &str,
    selected: MarketplaceReportReason,
    stage: ModalStage,
) -> RetainedNode {
    let reasons = MarketplaceReportReason::ALL
        .into_iter()
        .map(|reason| {
            radio(
                format!("sunrise-market-report-reason-{}", reason.code()),
                reason == selected,
                false,
                Some(reason.label().to_owned()),
            )
        })
        .collect();
    modal_shell(
        "sunrise-modal-card",
        format!("Report {package_name}"),
        Some("What is wrong with this plugin?"),
        440.0,
        stage,
        reasons,
        vec![
            button("sunrise-market-report-cancel", "Cancel", "secondary", false),
            button(
                "sunrise-market-report-submit",
                "Submit Report",
                "danger",
                false,
            ),
        ],
    )
}

fn edit_dialog(package_name: &str, state: &SettingsUiState, stage: ModalStage) -> RetainedNode {
    let field = |id: &str, label: &str, placeholder: &str, value: &str, kind: EditListingField| {
        let view = InputView {
            value: value.to_owned(),
            placeholder: placeholder.to_owned(),
            caret: (state.edit_field_focus == Some(kind)).then_some(value.len()),
            multiline: kind != EditListingField::DiscordInvite,
            ..Default::default()
        };
        col()
            .with_style(|s| s.w_full().gap(8.0))
            .child(field_label(label, None))
            .child(input_field(id, view, ControlSize::Medium))
    };
    let mut body = vec![
        field(
            "sunrise-market-edit-field-desc",
            "Description",
            "What does your plugin do?",
            &state.edit_description,
            EditListingField::Description,
        ),
        field(
            "sunrise-market-edit-field-discord",
            "Discord Server Invite",
            "https://discord.gg/code",
            &state.edit_discord_invite,
            EditListingField::DiscordInvite,
        ),
        field(
            "sunrise-market-edit-field-readme",
            "README",
            "Markdown",
            &state.edit_readme,
            EditListingField::Readme,
        ),
    ];
    if let Some(error) = &state.edit_error {
        body.insert(
            0,
            banner("sunrise-market-edit-error", ColorToken::Danger, error),
        );
    }
    modal_shell(
        "sunrise-modal-card",
        format!("Edit {package_name}"),
        None,
        540.0,
        stage,
        body,
        vec![
            button("sunrise-market-edit-cancel", "Cancel", "secondary", false),
            button("sunrise-market-edit-save", "Save Changes", "primary", false),
        ],
    )
}

/// A dialog a plugin opened.
fn custom_dialog(spec: &ModalSpec, stage: ModalStage) -> RetainedNode {
    let ctx = VnodeContext {
        id_prefix: Some(format!("sunrise-sdk-modal-{}", spec.modal_id)),
        plugin_id: Some(spec.plugin_id.clone()),
        surface_id: Some(format!("modal:{}", spec.modal_id)),
        layer: PaintLayer::ModalContent,
    };
    let build = |nodes: &[UiNode], root: Option<NodeId>| -> Vec<RetainedNode> {
        let Some(root) = root else {
            return Vec::new();
        };
        let map: FxHashMap<NodeId, &UiNode> = nodes.iter().map(|n| (n.id, n)).collect();
        match vnode_to_retained(&map, root, &ctx, &mut 0) {
            Ok(node) => vec![node],
            Err(err) => {
                tracing::warn!(plugin = %spec.plugin_id, error = %err, "could not build a dialog");
                vec![wrapped_text("This plugin sent a dialog that cannot be shown.")]
            }
        }
    };
    let width = match spec.size {
        ModalSize::Small => 440.0,
        ModalSize::Medium => 540.0,
        ModalSize::Large => 680.0,
    };
    modal_shell(
        "sunrise-modal-card",
        &spec.title,
        spec.subtitle.as_deref(),
        width,
        stage,
        build(&spec.body_nodes, spec.body_root),
        build(&spec.footer_nodes, spec.footer_root),
    )
}

/// Lies behind an open menu, so that a click anywhere else closes the menu and does nothing
/// more.
fn menu_backdrop(stage: ModalStage) -> RetainedNode {
    stage
        .cover(row())
        .with_id("sunrise-dropdown-scrim")
        .with_layer(PaintLayer::FloatingPopover)
        .blocks_clicks()
}

fn active_menu(
    snap: &NativeSettingsPageSnapshot,
    state: &SettingsUiState,
    stage: ModalStage,
) -> Option<RetainedNode> {
    if let Some(compound) = &state.modal_open_select_key {
        let (_, item) = snap.setting(compound)?;
        let trigger_id = format!("sunrise-modal-select-trigger-{compound}");
        let selected = shown_text(&trigger_id, &item.selected_value);
        let rows = item
            .select_options
            .iter()
            .map(|(value, label)| {
                menu_row(
                    format!("sunrise-modal-select-opt-{compound}__{value}"),
                    label,
                    None,
                    *value == selected,
                    false,
                )
            })
            .collect();
        return Some(anchored_menu(
            format!("sunrise-modal-select-menu-{compound}"),
            rows,
            &trigger_id,
            MenuSide::SameWidth,
            stage,
        ));
    }
    if state.filter_dropdown_open {
        let marketplace = state.active_tab == SunriseSettingsTab::Marketplace;
        let rows = PluginFilterMode::ALL
            .into_iter()
            .map(|mode| {
                menu_row(
                    format!("sunrise-dropdown-item-{}", mode.as_str()),
                    mode.label(marketplace),
                    None,
                    mode == state.filter_mode,
                    false,
                )
            })
            .collect();
        return Some(anchored_menu(
            "sunrise-filter-dropdown-menu".to_owned(),
            rows,
            "sunrise-filter-dropdown-trigger",
            MenuSide::SameWidth,
            stage,
        ));
    }
    let entry = snap.package(state.open_overflow_menu_id.as_deref()?)?;
    Some(anchored_menu(
        format!("sunrise-market-menu-{}", entry.id),
        package_menu_rows(entry),
        &format!("sunrise-market-more-{}", entry.id),
        MenuSide::AlignRight(196.0),
        stage,
    ))
}

fn package_menu_rows(entry: &NativeMarketplaceEntry) -> Vec<RetainedNode> {
    let item = |action: &str, label: &str, icon: &str, danger: bool| {
        menu_row(
            format!("sunrise-overflow-item-{action}-{}", entry.id),
            label,
            Some(icon),
            false,
            danger,
        )
    };
    let mut rows = vec![item("copy", "Copy SHA-256", "icons/Copy.svg", false)];
    if entry.owned_by_user {
        rows.push(item("edit", "Edit Listing", "icons/Pencil.svg", false));
    }
    rows.push(item("report", "Report Plugin", "icons/Flag.svg", true));
    if entry.installed && marketplace_install_progress(&entry.id).is_none() {
        rows.push(item("uninstall", "Uninstall", "icons/Trash.svg", true));
    }
    rows
}

enum MenuSide {
    /// As wide as the element that opened it.
    SameWidth,
    /// This wide, ending where the element that opened it ends.
    AlignRight(f32),
}

/// A menu below the element that opened it, or above if there is more room. It scrolls if the
/// rows need more than there is.
fn anchored_menu(
    id: String,
    rows: Vec<RetainedNode>,
    trigger_id: &str,
    side: MenuSide,
    stage: ModalStage,
) -> RetainedNode {
    let trigger = page_rect(trigger_id).unwrap_or(ClipRectF::new(24.0, 120.0, 212.0, 160.0));
    let (left, width) = match side {
        MenuSide::SameWidth => (trigger.left, trigger.width().max(140.0)),
        MenuSide::AlignRight(width) => ((trigger.right - width).max(8.0), width),
    };
    let full_height = rows.len() as f32 * MENU_ROW_PX + 16.0;
    let wanted = full_height.min(MENU_MAX_HEIGHT);
    let room_below = stage.top + stage.height - trigger.bottom - 4.0;
    let room_above = trigger.top - 4.0 - stage.top;
    let goes_below = wanted <= room_below || room_below >= room_above;
    let room = if goes_below { room_below } else { room_above };
    let height = wanted.min(room.max(MENU_MIN_HEIGHT));
    let top = if goes_below {
        trigger.bottom + 4.0
    } else {
        trigger.top - 4.0 - height
    };
    menu_panel(id, rows).with_style(|s| {
        let mut s = s.absolute(Some(top), None, None, Some(left)).w(width);
        if height < full_height {
            s = s.h(height).scroll_y();
        }
        s
    })
}

/// Where an element was last drawn, measured from the page's own corner.
fn page_rect(element_id: &str) -> Option<ClipRectF> {
    let rect = get_measured_anchor(element_id)?;
    let host = get_measured_anchor(SUNRISE_NATIVE_PAGE_HOST_ID)?;
    Some(ClipRectF::new(
        rect.left - host.left,
        rect.top - host.top,
        rect.right - host.left,
        rect.bottom - host.top,
    ))
}
