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
    NativeAuthorBadge, NativeMarketplaceEntry,
    NativePluginRow, NativePluginSettingItem, NativeSettingsPageSnapshot, NativeThemeRow,
    PluginCategoryFilter, PluginFilterMode, PluginSort, SettingsUiState, SunriseSettingsTab,
    current_settings_grid_columns, emit_setting_value, format_number_json,
    marketplace_install_progress, plugin_source_url, snapshot_store, ui_state, validate_discord_invite_url,
};
use crate::animations::{
    DIALOG_TIMING, LAYER_SLIDE_TIMING, MENU_TIMING, MotionPass, PhoenixTimingSpec,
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
use crate::zoom::unzoomed;
use crate::ui_kit::{
    ControlSize, InputView, ModalStage, RetainedNode, Select, SelectOption, SwitchStyleMode,
    UiStyle, VnodeContext, badge, banner, button, card, col, divider, field_label, fill_col,
    format_slider_value, heading, icon_button, input_field, materialize_retained_node, menu_panel,
    menu_row, modal_shell, modal_shell_with_eyebrow, muted, progress_bar, row, select,
    setting_row, sized_button,
    slider, switch, tabs, text, text_input, vnode_to_retained, wrapped_text,
};

const MOTION_SURFACE: &str = "settings";
const WINDOW_MOTION_SURFACE: &str = "window-dialog";
/// Discord's title bar stays free, so that the window can still be moved and closed.
const TITLE_BAR_PX: f32 = 32.0;
const CONTENT_MAX_WIDTH: f32 = 696.0;
const PAGE_SLIDE_PX: f32 = 8.0;
const MENU_SLIDE_PX: f32 = 4.0;
const MENU_ROW_PX: f32 = 34.0;
const MENU_MIN_HEIGHT: f32 = 84.0;
const MENU_GAP_PX: f32 = 4.0;
const PACKAGE_MENU_WIDTH: f32 = 196.0;
/// Stands in for an element that was not drawn yet.
const UNKNOWN_ANCHOR: ClipRectF = ClipRectF {
    left: 24.0,
    top: 120.0,
    right: 212.0,
    bottom: 160.0,
};
/// How far a select's list stays away from the edge of the window.
const SELECT_MARGIN_PX: f32 = 12.0;

const ICON_SETTINGS: &str = "icons/Settings.svg";
const ICON_SEARCH: &str = "icons/MagnifyingGlass.svg";
const ICON_CLOSE: &str = "icons/XSmall.svg";
const ICON_MORE: &str = "icons/MoreHorizontal.svg";
const ICON_BACK: &str = "icons/ArrowSmallLeft.svg";
const ICON_EXTERNAL: &str = "icons/LinkExternalSmall.svg";
const SHOWN_NOTES: usize = 5;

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
    crate::prepaint::await_render();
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

/// Draws the dialog of a plugin over the whole window. False once it is closed and gone.
pub(super) fn render_window_dialog(
    host: &dyn PhoenixHostOps,
    root: &mut [u8; PHOENIX_DIV_SIZE],
    window: *mut c_void,
    app: *mut c_void,
) -> bool {
    let _ = sync_live_tokens_if_changed();
    let open = ui_state().lock().active_custom_modal.clone();
    let open = open.filter(|_| !crate::settings_shell::is_sunrise_settings_page_active());
    record_surface_view(RedrawSurface::SettingsPage, window);
    crate::prepaint::await_render();
    let pass = MotionPass::begin(WINDOW_MOTION_SURFACE, window);
    let dialog = open.map(|spec| {
        let snap = snapshot_store().read();
        custom_dialog(&spec, &snap, window_stage())
    });
    let dialog = WINDOW_DIALOG.present(dialog, pop_dialog);
    if let Some(dialog) = &dialog {
        let patcher = global_seam_coordinator()
            .map(|s| s.style_patcher.read().clone())
            .unwrap_or_else(StyleRefinementPatcher::canonical);
        let tokens = current_live_tokens();
        match materialize_retained_node(host, &patcher, &tokens, dialog, window, app) {
            Ok(elem) => {
                if push_child_into_phoenix_div(host, root, elem).is_err() {
                    host.release_any_element(elem);
                }
            }
            Err(err) => tracing::warn!(error = %err, "could not draw a dialog"),
        }
    }
    pass.complete();
    dialog.is_some()
}

pub(super) fn forget_window_dialog() {
    *WINDOW_DIALOG.last_shown.lock() = None;
    global_motion_engine().lock().forget_surface(WINDOW_MOTION_SURFACE);
}

fn window_stage() -> ModalStage {
    let height = crate::wndproc::subclassed_hwnd()
        .map(crate::live_overlay::query_hwnd_metrics)
        .map(|(_, height, scale)| unzoomed(height as f32 / scale.max(0.5)))
        .filter(|height| *height > 0.0)
        .unwrap_or(ModalStage::default().height);
    ModalStage {
        top: TITLE_BAR_PX,
        height: (height - TITLE_BAR_PX).max(200.0),
        margins: Edges {
            top: -TITLE_BAR_PX,
            ..Default::default()
        },
    }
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

    let dialog = DIALOG.present(active_dialog(&snap, &state, stage), pop_dialog);
    let list = open_select(&snap, &state).map(|select| below_field(select, stage));
    let menu = package_menu(&snap, &state, stage);
    let backdrop = (list.is_some() || menu.is_some())
        .then(|| menu_backdrop(stage, dialog.is_some()));
    let goes_below = list.as_ref().is_none_or(|(_, goes_below)| *goes_below);
    let list = SELECT_LIST.present(list.map(|(list, _)| list), |list, shown| {
        select::growing(list, shown, goes_below)
    });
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
        .child_opt(list)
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
static WINDOW_DIALOG: Overlay = Overlay {
    motion_key: "overlay:window-dialog",
    timing: DIALOG_TIMING,
    last_shown: Mutex::new(None),
};
static SELECT_LIST: Overlay = Overlay {
    motion_key: "overlay:select",
    timing: select::LIST_TIMING,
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
            .open(self.motion_key, target, self.timing);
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
        Some(if shown == 1.0 { node } else { place(node, shown) })
    }
}

pub(super) fn forget_motion() {
    *DIALOG.last_shown.lock() = None;
    *SELECT_LIST.last_shown.lock() = None;
    *MENU.last_shown.lock() = None;
    select::forget_selects();
    crate::smooth_scroll::forget_boxes();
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

fn pop_dialog(mut scrim: RetainedNode, shown: f32) -> RetainedNode {
    let opacity = shown.clamp(0.0, 1.0);
    if let Some(centred) = scrim.children.first_mut() {
        centred.pop = Some(shown);
    }
    scrim.style = scrim.style.opacity(opacity);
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
        top: unzoomed(pane.top - host.top),
        height: unzoomed(pane.height()).max(320.0),
        margins: Edges {
            top: unzoomed(host.top - pane.top).max(0.0),
            right: unzoomed(pane.right - host.right).max(0.0),
            bottom: unzoomed(pane.bottom - host.bottom).max(0.0),
            left: unzoomed(host.left - pane.left).max(0.0),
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
    let folder = sized_button(
        "sunrise-themes-folder",
        "Open Themes Folder",
        "secondary",
        ControlSize::Large,
        Some(ICON_EXTERNAL),
        false,
    );
    let mut children = vec![toolbar(state, "Search themes", vec![folder])];
    if !snap.can_theme_colors {
        children.push(banner(
            "sunrise-themes-banner",
            ColorToken::Warning,
            "Themes cannot change the colors of this version of Discord yet.",
        ));
    }
    if !cards.is_empty() {
        children.extend(cards);
    } else if snap.themes.is_empty() {
        children.push(empty_state(
            "sunrise-empty-themes",
            "No themes yet",
            "Put .css files into the themes folder to use them here.",
        ));
    } else {
        children.push(no_results("sunrise-empty-themes"));
    }
    view(children)
}

fn marketplace_view(snap: &NativeSettingsPageSnapshot, state: &SettingsUiState) -> RetainedNode {
    let submit = sized_button(
        "sunrise-market-submit",
        "Submit Plugin",
        "secondary",
        ControlSize::Large,
        Some(ICON_EXTERNAL),
        false,
    );
    let mut children = vec![
        toolbar(state, "Search the Marketplace", vec![submit]),
        row()
            .with_style(|s| s.w_full().align(AlignValue::Center).gap(8.0))
            .child(fill_col().child(category_chips(state.category_filter)))
            .child(
                sort_select(state)
                    .field()
                    .with_style(|s| s.w(160.0).flex_shrink(0.0)),
            ),
    ];
    let mut found: Vec<&NativeMarketplaceEntry> = snap
        .marketplace
        .iter()
        .filter(|m| matches_mode(state, m.installed))
        .filter(|m| {
            state
                .category_filter
                .matches_category(&m.category, m.installed)
        })
        .filter(|m| matches_search(state, [&m.name, &m.description, &m.id]))
        .collect();
    let by_newest = state.sort == PluginSort::Newest;
    if by_newest {
        found.sort_by(|a, b| b.released_at.cmp(&a.released_at));
    }
    let cards: Vec<RetainedNode> = found
        .into_iter()
        .map(|m| package_card(snap, m, by_newest))
        .collect();
    if !cards.is_empty() {
        children.push(card_grid(cards, current_settings_grid_columns().min(2)));
    } else if snap.marketplace.is_empty() {
        let retry = button("sunrise-market-refresh", "Try Again", "secondary", false);
        children.push(
            empty_state(
                "sunrise-empty-marketplace",
                "No plugins here yet",
                &snap.marketplace_status,
            )
            .child(retry),
        );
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

    let filter = (state.active_tab != SunriseSettingsTab::Themes).then(|| {
        filter_select(state)
            .field()
            .with_style(|s| s.w(160.0).flex_shrink(0.0))
    });
    row()
        .with_style(|s| s.w_full().align(AlignValue::Center).gap(8.0))
        .child(search)
        .child_opt(filter)
        .children(actions)
}

fn filter_select(state: &SettingsUiState) -> Select {
    let marketplace = state.active_tab == SunriseSettingsTab::Marketplace;
    Select {
        id: "sunrise-filter-dropdown-trigger".to_owned(),
        label: state.filter_mode.label(marketplace).to_owned(),
        options: PluginFilterMode::ALL
            .into_iter()
            .map(|mode| SelectOption {
                id: format!("sunrise-dropdown-item-{}", mode.as_str()),
                label: mode.label(marketplace).to_owned(),
            })
            .collect(),
        selected: PluginFilterMode::ALL
            .into_iter()
            .position(|mode| mode == state.filter_mode),
        is_open: state.filter_dropdown_open,
    }
}

fn sort_select(state: &SettingsUiState) -> Select {
    Select {
        id: "sunrise-sort-dropdown-trigger".to_owned(),
        label: state.sort.label().to_owned(),
        options: PluginSort::ALL
            .into_iter()
            .map(|sort| SelectOption {
                id: format!("sunrise-dropdown-item-sort-{}", sort.as_str()),
                label: sort.label().to_owned(),
            })
            .collect(),
        selected: PluginSort::ALL
            .into_iter()
            .position(|sort| sort == state.sort),
        is_open: state.sort_dropdown_open,
    }
}

fn setting_select(item: &NativePluginSettingItem, compound: &str, is_open: bool) -> Select {
    let id = format!("sunrise-modal-select-trigger-{compound}");
    let value = shown_text(&id, &item.selected_value);
    let selected = item.select_options.iter().position(|(v, _)| *v == value);
    Select {
        label: selected.map_or(value, |index| item.select_options[index].1.clone()),
        options: item
            .select_options
            .iter()
            .map(|(value, label)| SelectOption {
                id: format!("sunrise-modal-select-opt-{compound}__{value}"),
                label: label.clone(),
            })
            .collect(),
        id,
        selected,
        is_open,
    }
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
    let asks_for = (!plugin.asks_for.is_empty()).then(|| {
        col()
            .with_style(|s| s.w_full().gap(8.0))
            .child(muted("If you turn it on, it can:"))
            .child(permission_badges(plugin.asks_for.iter().map(|scope| permission_text(scope))))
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
    .child_opt(asks_for)
}

fn permission_badges(permissions: impl Iterator<Item = String>) -> RetainedNode {
    row()
        .with_style(|s| s.w_full().wrap().gap(8.0))
        .children(permissions.map(|permission| badge(permission, None, None)).collect())
}

fn permission_text(scope: &str) -> String {
    if let Some(host) = scope.strip_prefix("network:") {
        return format!("Connect to {host}");
    }
    let text = match scope {
        "store:read" => "See your servers, channels and messages",
        "gateway:listen" => "See what happens in Discord live",
        "gateway:mutate" => "Change what Discord receives",
        "gateway:replay" => "Make Discord show things that nobody sent",
        "rest:send" => "Load public things from Discord",
        "rest:write" => "Send requests to Discord without your login",
        "rest:intercept" => "Stop your typing signal, and change what plugins load",
        "styles:write" => "Change how Discord looks",
        "storage:kv" => "Save data on your PC",
        "storage:secrets" => "Save secrets on your PC",
        "keybinds" => "Use keyboard shortcuts",
        "external:fetch" => "Connect to websites",
        "local:ipc" => "Change your activity",
        "message:box" => "Start replies",
        "message:delete" => "Delete messages when you click them",
        "expressions:add" => "Add emojis and stickers to your servers",
        other => other,
    };
    text.to_owned()
}

fn theme_card(theme: &NativeThemeRow) -> RetainedNode {
    let id = format!("sunrise-theme-toggle-{}", theme.id);
    let is_on = shown_bool(&id, theme.enabled);
    let more = theme.notes.len().saturating_sub(SHOWN_NOTES);
    let notes = (!theme.notes.is_empty()).then(|| {
        let shown = theme.notes.iter().take(SHOWN_NOTES).cloned();
        col()
            .with_style(|s| s.w_full().gap(4.0))
            .children(shown.map(wrapped_text).collect())
            .child_opt((more > 0).then(|| muted(format!("And {more} more"))))
    });
    item_card(
        format!("sunrise-theme-{}", theme.id),
        vec![heading(&theme.name, 2)],
        &theme.description,
        vec![on_card(switch(id, is_on, false, SwitchStyleMode::Drawn))],
    )
    .child_opt(notes)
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

fn release_day(released_at: &str) -> Option<String> {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let mut parts = released_at.get(..10)?.split('-');
    let (year, month, day) = (parts.next()?, parts.next()?, parts.next()?);
    let month = MONTHS.get(month.parse::<usize>().ok()?.checked_sub(1)?)?;
    Some(format!("{month} {}, {year}", day.trim_start_matches('0')))
}

/// Install button, install progress, or what there is to do with an installed package.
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
    let gear = on_card(icon_button(
        format!("sunrise-market-gear-{}", entry.id),
        ICON_SETTINGS,
        16.0,
        Some("Plugin settings"),
    ));
    let is_enabled = snap.is_plugin_enabled(&entry.id).unwrap_or(false);
    vec![gear, plugin_switch(&entry.id, is_enabled)]
}

fn update_button(entry: &NativeMarketplaceEntry, size: ControlSize) -> Option<RetainedNode> {
    let can_update = entry.installed
        && entry.new_version.is_some()
        && marketplace_install_progress(&entry.id).is_none();
    can_update.then(|| {
        on_card(sized_button(
            format!("sunrise-market-install-{}", entry.id),
            "Update",
            "primary",
            size,
            None,
            false,
        ))
    })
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
    shows_day: bool,
) -> RetainedNode {
    let day = release_day(&entry.released_at).filter(|_| shows_day);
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
        .child(
            row()
                .with_style(|s| s.flex_shrink(0.0).align(AlignValue::Center).gap(4.0))
                .child_opt(update_button(entry, ControlSize::Small))
                .child(more_button(entry)),
        );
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
                .child_opt(day.map(muted)),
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
    let mut controls: Vec<_> = update_button(entry, ControlSize::Medium).into_iter().collect();
    controls.extend(package_controls(snap, entry));
    controls.push(more_button(entry));
    let version = match &entry.new_version {
        Some(new) if *new != entry.version => format!("v{} (v{new} is available)", entry.version),
        _ => format!("v{}", entry.version),
    };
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
                        .child(muted(version))
                        .child(badge(&entry.category, None, None)),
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
            .child(permission_badges(entry.permissions.iter().map(|name| permission_text(name))))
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
    let updates_plugins = shown_bool("sunrise-auto-update", snap.updates_plugins);
    col()
        .with_style(|s| s.w_full().gap(8.0))
        .child(setting_row(
            "sunrise-tool-auto-update",
            "Automatic Updates",
            Some("Automatically updates plugins."),
            switch("sunrise-auto-update", updates_plugins, false, SwitchStyleMode::Drawn),
        ))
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
            "sunrise-tool-marketplace-status",
            "Marketplace Catalog",
            Some(&snap.marketplace_status),
            button("sunrise-market-refresh", "Refresh", "secondary", false),
        ))
        .child(setting_row(
            "sunrise-tool-diagnostics",
            "Diagnostics Report",
            Some("Saves a text file you can post. Your messages, logins, names and folders are not in it."),
            button("sunrise-diagnostics", "Save Report", "secondary", false),
        ))
        .child(setting_row(
            "sunrise-tool-diagnostics-with-log",
            "Diagnostics Report With Log",
            Some("The log can contain folder names and other private details. Read the file before you share it."),
            button("sunrise-diagnostics-with-log", "Save With Log", "secondary", false),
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
    if let Some((plugin_id, hosts)) = &state.asked_install {
        return snap.package(plugin_id).map(|entry| install_dialog(entry, hosts, stage));
    }
    state
        .active_custom_modal
        .as_ref()
        .map(|spec| custom_dialog(spec, snap, stage))
}

fn install_dialog(
    entry: &NativeMarketplaceEntry,
    hosts: &[String],
    stage: ModalStage,
) -> RetainedNode {
    let (verb, question) = if entry.installed {
        ("Update", "The new version can also connect to:")
    } else {
        ("Install", "It can connect to:")
    };
    modal_shell(
        "sunrise-modal-card",
        format!("{verb} {}?", entry.name),
        None,
        440.0,
        stage,
        vec![
            wrapped_text(question),
            permission_badges(hosts.iter().cloned()),
        ],
        vec![
            button("sunrise-modal-cancel", "Cancel", "secondary", false),
            button("sunrise-modal-install", verb, "primary", false),
        ],
    )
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
        setting_select(item, &compound, open_select == Some(compound.as_str())).field()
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

fn plugin_display_name<'a>(snap: &'a NativeSettingsPageSnapshot, plugin_id: &'a str) -> &'a str {
    snap.plugins
        .iter()
        .find(|p| p.id == plugin_id)
        .map(|p| p.name.as_str())
        .or_else(|| snap.package(plugin_id).map(|m| m.name.as_str()))
        .filter(|name| !name.trim().is_empty())
        .unwrap_or(plugin_id)
}

/// A dialog a plugin opened.
fn custom_dialog(
    spec: &ModalSpec,
    snap: &NativeSettingsPageSnapshot,
    stage: ModalStage,
) -> RetainedNode {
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
    let attribution = format!("Plugin: {}", plugin_display_name(snap, &spec.plugin_id));
    modal_shell_with_eyebrow(
        "sunrise-modal-card",
        Some(attribution.as_str()),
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
fn menu_backdrop(stage: ModalStage, is_in_dialog: bool) -> RetainedNode {
    let backdrop = stage
        .cover(row())
        .with_id("sunrise-dropdown-scrim")
        .with_layer(PaintLayer::FloatingPopover);
    if is_in_dialog {
        backdrop.blocks_mouse()
    } else {
        backdrop.blocks_clicks()
    }
}

fn open_select(snap: &NativeSettingsPageSnapshot, state: &SettingsUiState) -> Option<Select> {
    if let Some(compound) = &state.modal_open_select_key {
        let (_, item) = snap.setting(compound)?;
        return Some(setting_select(item, compound, true));
    }
    if state.sort_dropdown_open {
        return Some(sort_select(state));
    }
    state.filter_dropdown_open.then(|| filter_select(state))
}

/// The list of a select with the field it belongs to, and whether it is below that field. It
/// only goes above if it does not fit below and does fit there.
fn below_field(select: Select, stage: ModalStage) -> (RetainedNode, bool) {
    let field = page_rect(&select.id).unwrap_or(UNKNOWN_ANCHOR);
    let wanted = select.list_height();
    let room_below =
        stage.top + stage.height - SELECT_MARGIN_PX - field.bottom - MENU_GAP_PX;
    let room_above = field.top - MENU_GAP_PX - stage.top;
    let goes_below = wanted <= room_below || wanted > room_above;
    let height = if goes_below {
        wanted.min(room_below.max(MENU_MIN_HEIGHT))
    } else {
        wanted
    };
    let top = if goes_below {
        field.bottom + MENU_GAP_PX
    } else {
        field.top - MENU_GAP_PX - height
    };
    let list = select
        .list(format!("sunrise-select-list-{}", select.id), height, |_, row| row)
        .with_style(|s| {
            s.absolute(Some(top), None, None, Some(field.left))
                .w(field.width())
                .h(height)
        });
    (list, goes_below)
}

/// The menu behind the "..." button of a package.
fn package_menu(
    snap: &NativeSettingsPageSnapshot,
    state: &SettingsUiState,
    stage: ModalStage,
) -> Option<RetainedNode> {
    let entry = snap.package(state.open_overflow_menu_id.as_deref()?)?;
    let button = page_rect(&format!("sunrise-market-more-{}", entry.id)).unwrap_or(UNKNOWN_ANCHOR);
    let rows = package_menu_rows(entry);
    let height = rows.len() as f32 * MENU_ROW_PX + 16.0;
    let room_below = stage.top + stage.height - button.bottom - MENU_GAP_PX;
    let room_above = button.top - MENU_GAP_PX - stage.top;
    let top = if height <= room_below || room_below >= room_above {
        button.bottom + MENU_GAP_PX
    } else {
        button.top - MENU_GAP_PX - height
    };
    let left = (button.right - PACKAGE_MENU_WIDTH).max(8.0);
    Some(
        menu_panel(format!("sunrise-market-menu-{}", entry.id), rows).with_style(|s| {
            s.absolute(Some(top), None, None, Some(left))
                .w(PACKAGE_MENU_WIDTH)
        }),
    )
}

fn package_menu_rows(entry: &NativeMarketplaceEntry) -> Vec<RetainedNode> {
    let item = |action: &str, label: &str, icon: &str, danger: bool| {
        menu_row(
            format!("sunrise-overflow-item-{action}-{}", entry.id),
            label,
            icon,
            danger,
        )
    };
    let mut rows = vec![item("copy", "Copy SHA-256", "icons/Copy.svg", false)];
    if plugin_source_url(entry).is_some() {
        rows.push(item("source", "View Source", ICON_EXTERNAL, false));
    }
    rows.push(item("report", "Report Plugin", "icons/Flag.svg", true));
    if entry.installed && marketplace_install_progress(&entry.id).is_none() {
        rows.push(item("uninstall", "Uninstall", "icons/Trash.svg", true));
    }
    rows
}

/// Where an element was last drawn, measured from the page's own corner.
fn page_rect(element_id: &str) -> Option<ClipRectF> {
    let rect = get_measured_anchor(element_id)?;
    let host = get_measured_anchor(SUNRISE_NATIVE_PAGE_HOST_ID)?;
    Some(ClipRectF::new(
        unzoomed(rect.left - host.left),
        unzoomed(rect.top - host.top),
        unzoomed(rect.right - host.left),
        unzoomed(rect.bottom - host.top),
    ))
}
