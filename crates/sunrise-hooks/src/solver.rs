use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use iced_x86::{Decoder, DecoderOptions, Mnemonic, OpKind, Register};
use memchr::memmem;
use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};
use serde::{Deserialize, Serialize};
use sunrise_abi::{
    BuildFingerprint, GLOBAL_ACTION_LIST_HEAD, GLOBAL_GATEWAY_HASHMAP, GLOBAL_TRACKING_LIVE_BYTES,
    LOCATOR_SCHEMA_VERSION, LocatorTable, OFF_DIV_CHILDREN, OFF_DIV_SIZE, OFF_DRAWABLE_DIV_INNER,
    OFF_DRAWABLE_DIV_INTERACTIVITY, OFF_INTERACTIVITY_ELEMENT_ID, OFF_INTERACTIVITY_HITBOX,
    OFF_INTERACTIVITY_CONTENT_SIZE, OFF_INTERACTIVITY_SCROLL_OFFSET,
    OFF_INTERACTIVITY_SIZE, OFF_INTERACTIVITY_STYLE_PTR, OFF_LEY_PROGRESS_BAR_DESC_SIZE,
    OFF_LEY_SPINNER_DESC_SIZE, OFF_MANA_CHECKBOX_DESC_SIZE, OFF_MANA_PALETTE_SIZE,
    OFF_MANA_RADIO_DESC_SIZE, OFF_MANA_SWITCH_DESC_SIZE, OFF_STYLE_SIZE,
    OFF_WINDOW_ELEM_HASH_STACK, OFF_WINDOW_ELEM_ID_STACK, OFF_WINDOW_INVALIDATOR,
    OFF_APP_ENTITIES, OFF_APP_PENDING_UPDATES, OFF_APP_WINDOWS, OFF_CHAT_BOX,
    OFF_CHAT_BOX_TEXT, OFF_CHAT_ENTER_PICKS, OFF_CHAT_FOCUS_MESSAGE, OFF_CHAT_ITEMS, OFF_CHAT_LIST_ROW, OFF_CHAT_STATE,
    OFF_CHAT_STATE_EDIT, RVA_EDIT_HAS_BLANK, RVA_EDIT_PLAN, RVA_EDIT_SAVE,
    OFF_CHAT_STATE_REPLY, OFF_ITEM_ID, OFF_ITEM_LIST, OFF_ITEM_MESSAGE, OFF_MESSAGE_FLAGS,
    OFF_MESSAGE_TYPE, RVA_CHAT_EDIT_LAST, RVA_EDIT_LAST_ACTION, RVA_LAYER_OPEN, RVA_MESSAGE_ACTION,
    RVA_REPLY_CANCEL, RVA_CHAT_IN_SLOT, RVA_ESCAPE_CHANNELS, RVA_ESCAPE_CHANNELS_ACTION,
    RVA_REPLY_JUMP, RVA_SCROLL_TO_MESSAGE, RVA_WORKSPACE_CHATS, RVA_WINDOW_DISPATCH_ACTION, OFF_INVALIDATOR_DIRTY, OFF_TOAST_ID,
    OFF_TOAST_KIND, OFF_TOOLTIP_OPTIONS_SIZE, OFF_WINDOW_CONTENT_MASK_LEN, OFF_WINDOW_LAYOUT_FRAME_STACK, OFF_WINDOW_VIEW_STACK_LEN, RVA_A11Y_TREE_SNAPSHOT, RVA_ANY_DIV_PREPAINT,
    RVA_ANY_DIV_REQUEST_LAYOUT, RVA_ANY_ELEMENT_DROP, RVA_ANY_STATEFUL_DIV_PAINT,
    RVA_APP_BORROW_DROP, RVA_APP_ENTITY, RVA_APP_FINISH_UPDATE, RVA_CHAT_ENTER, RVA_CHAT_PLAN,
    RVA_CHAT_OPTIONS, RVA_CHAT_OPTIONS_DROP, RVA_CHAT_PLAN_DROP, RVA_CHAT_SHOW_WRONG_OPTION,
    RVA_CHAT_SUBMIT, RVA_COMMAND_BY_ID, RVA_COMMAND_FROM_ROW, RVA_COMMAND_LIST, RVA_COMMAND_SELECTED_EVENT, RVA_TOAST_NEW,
    RVA_TOAST_SHOW_FOR, RVA_TYPED_COMMAND,
    OFF_CLICKABLE_NO_DRAG, OFF_CLICKABLE_ON_CLICK, OFF_CLICKABLE_SIZE, OFF_TITLE_BAR_UPDATE_ICON,
    RVA_CLICKABLE_INTO_ANY, RVA_CLICKABLE_OCCLUDE, RVA_CLICKABLE_PUSH_CHILD, RVA_TITLE_BAR,
    RVA_TITLE_BAR_BUTTON, RVA_TITLE_BAR_UPDATE_STATE, RVA_ICON_TABLE,
    RVA_ASSET_SOURCE_LOAD, RVA_COMPOSER_APPS, RVA_COMPOSER_GIFT_MOUNT_RENDER,
    RVA_COMPOSER_STICKER, RVA_DCOMP_HDR_SWAPCHAIN, RVA_DCOMP_SDR_SWAPCHAIN,
    RVA_DISCORD_BOUNDS_TREE, RVA_DISCORD_CACHED_VIEWS_A, RVA_DISCORD_CACHED_VIEWS_B,
    RVA_DISCORD_DAMAGE_DIFF, RVA_DIV_LAYOUT_CORE, RVA_DIV_SET_ID_STR, RVA_DIV_SET_LABEL,
    RVA_DIV_SET_TEXT, RVA_DIV_SET_TOOLTIP, RVA_DWRITE_INIT, RVA_ELEM_ID_AS_SLICE,
    RVA_ELEM_ID_GUARD_DROP,
    RVA_ELEM_ID_PUSH, RVA_GATEWAY_DISPATCH_SINGLE, RVA_GATEWAY_LOOKUP,
    RVA_GATEWAY_REGISTRY_BUILDER, RVA_GPUI_APP_REFRESH_WINDOWS, RVA_GPUI_DIV_INTO_ANY,
    RVA_GPUI_DIV_NEW, RVA_GPUI_DIV_REQUEST_LAYOUT, RVA_GPUI_STYLE_DEBUG_FMT,
    RVA_GPUI_IMAGE_INTO_ANY, RVA_GPUI_IMAGE_NEW,
    RVA_GPUI_STYLE_DEFAULT, RVA_GPUI_SVG_INTO_ANY, RVA_GPUI_SVG_NEW, RVA_HTTP_CLIENT_POLL,
    RVA_HTTP_RESPONSE_POLL, RVA_HTTP_TYPING_POLL, RVA_LEYLINE_MENU_COPY,
    RVA_LEYLINE_TEXT_INPUT_COPY, RVA_LEY_PROGRESS_BAR, RVA_LEY_SPINNER, RVA_LEY_TOOLTIP,
    RVA_MANA_CHECKBOX, RVA_MANA_CX_THEME, RVA_MANA_ICON, RVA_MANA_ICON_INTO_ANY,
    RVA_MANA_PALETTE_GET_TOKEN, RVA_MANA_PALETTE_POOL_64, RVA_MANA_PALETTE_POOL_80,
    RVA_MANA_RADIO, RVA_MANA_SWITCH, RVA_MANA_TEXT, RVA_MANA_THEME_UPDATE, RVA_NATIVE_BADGE_A,
    RVA_NATIVE_BADGE_B, RVA_NODE_H_FLEX, RVA_NODE_PUSH_ANY, RVA_NODE_SET_ID, RVA_NODE_V_FLEX,
    RVA_SETTINGS_BTN_A, RVA_SETTINGS_BTN_B, RVA_SETTINGS_PAGE_DESC, RVA_SETTINGS_PAGE_SECTION,
    RVA_SETTINGS_PAGE_TITLE, RVA_SETTINGS_ROW_BUILD, RVA_SETTINGS_ROW_WRAP,
    RVA_SETTINGS_SECTION_APPEND, RVA_SETTINGS_SIDEBAR, RVA_SETTINGS_SIDEBAR_COMMIT,
    RVA_SETTINGS_SIDEBAR_GROW, RVA_SHARED_STRING_INTO_ANY, RVA_TAFFY_CACHE_STORE,
    RVA_TAFFY_COMPUTE_CHILD_LAYOUT, RVA_TAFFY_MARK_DIRTY, RVA_TAFFY_NODE_STYLE,
    RVA_TEXT_STYLE_DEBUG_FMT, RVA_TRACKING_ALLOC, RVA_TRACKING_DEALLOC, RVA_US_CONTENT,
    RVA_US_CONTENT_HDR, RVA_US_FRAME, RVA_US_ITEM_CLICK, RVA_US_NAV_ITEM_ON_CLICK,
    RVA_US_PANE_DISPATCH, RVA_US_RENDER_NAV_ITEM, RVA_US_SIDEBAR_ROW_WRAP, RVA_WINDOW_REFRESH,
    RVA_WINDOW_NOTIFY_NEXT_FRAME, SunriseCaps,
};

use crate::analytics::{AnalyticsSend, Answer, solve_send};
use crate::chat_commands::{
    find_command_table, solve_chat_submit, solve_command_list, solve_command_lookup,
    solve_command_selected_event,
};
use crate::chat_edits::solve_chat_edits;
use crate::account_actions;
use crate::cached_servers::add_cached_server_locators;
use crate::gateway_login::add_login_locators;
use crate::menu_translate::add_menu_translate_locators;
use crate::read_all;
use crate::voice_volume;
use crate::chat_reply::solve_chat_reply;
use crate::image_element::solve_image_element;
use crate::loaded_messages::insert_messages;
use crate::error::HooksError;
use crate::manifest::verify_fallback_manifest;
use crate::node_render::{insert_node_render, resolves_node_render};
use crate::pe::{
    PeImage, RdataRelocIndex, RuntimeFunction, rdata_bytes_access_count, text_bytes_access_count,
};
use crate::style_recovery::{
    extract_alloc_size_in_fn, inspect_div_drop_callee, recover_div_layout,
    recover_style_offset_map, recover_text_style_offset_map,
};

const RS_ANCHOR_SUFFIXES: &[&str] = &[
    "state-core/src/domains/mod.rs",
    "crates/http/src/client.rs",
    "crates/client/src/ops/challenge.rs",
    "vendor/gpui/src/taffy.rs",
    "src/tree/taffy_tree.rs",
    "src/tree/cache.rs",
    "vendor/gpui/src/window.rs",
    "vendor/gpui/src/arena.rs",
    "vendor/gpui/src/window/a11y/debug.rs",
    "vendor/gpui/src/element.rs",
    "leyline/src/el.rs",
    "mana-gpui/src/theme.rs",
    "mana-gpui/src/palette.rs",
    "vendor/gpui/src/window/discord_cached_views.rs",
    "vendor/gpui/src/damage/discord_damage_diff.rs",
    "vendor/gpui/src/discord_bounds_tree.rs",
    "mana-gpui/src/a11y_tree/snapshot.rs",
    "vendor/gpui/src/action.rs",
    "directx_renderer/discord_frame_latency.rs",
    "gpui_platform_windows/src/direct_write.rs",
];

const RS_DOMAINS_MOD: usize = 0;
const RS_HTTP_CLIENT: usize = 1;
const RS_CLIENT_CHALLENGE: usize = 2;
const RS_GPUI_TAFFY: usize = 3;
const RS_TAFFY_TREE: usize = 4;
const RS_TAFFY_CACHE: usize = 5;
const RS_GPUI_WINDOW: usize = 6;
const RS_GPUI_ARENA: usize = 7;
const RS_A11Y_DEBUG: usize = 8;
const RS_GPUI_ELEMENT: usize = 9;
const RS_LEYLINE_EL: usize = 10;
const RS_MANA_THEME: usize = 11;
const RS_MANA_PALETTE: usize = 12;
const RS_CACHED_VIEWS: usize = 13;
const RS_DAMAGE_DIFF: usize = 14;
const RS_BOUNDS_TREE: usize = 15;
const RS_A11Y_SNAPSHOT: usize = 16;
const RS_GPUI_ACTION: usize = 17;
const RS_FRAME_LATENCY: usize = 18;
const RS_DIRECT_WRITE: usize = 19;

const STR_ANCHORS: &[&[u8]] = &[
    b"no domains::ALL row has this name",
    b"/users/@me/mfa/webauthn/credentials",
    b"we should avoid taffy layout errors by construction if possible",
    b"invalid SecondaryMap key used",
    b"invalid SlotMap key used",
    b"arena callback produces a result",
    b"attempted to dereference an ArenaRef after its Arena was cleared",
    b"StyleRefinement",
    b"allow_concurrent_scroll",
    b"internal error: entered unreachable code: a body that ran set its result",
    b"no entry found for key",
    b"leyline::hosted::menu::Menu",
    b"leyline::hosted::text_input::TextInput",
    b"logout_sidebar_item",
    b"us-sidebar-fixed",
    b"frame latency: the swap chain gave no waitable",
    b"IDXGISwapChain3",
    b"SetColorSpace1",
    b"devices missing",
    b"multiselectable",
    b"hook minidump kept: crash reports off",
    b"live minidump not created",
    b"/metrics/v2",
    b"playground/cat_illocon_2x.png",
    b"user-settings-content-anchor",
    b"us-panel-bottom",
    b"us-tools-room",
    b"us-content-header",
    b"us-sections",
    b"PHOENIX_SETTINGS_CANCEL_SWITCH",
    b"opacityscale",
    b"quest-bar-bounty-shadow",
    b"apps-button",
    b"STICKER_BUTTON_LABEL",
    b"\n/channels/\xc0\x07/typing\x00",
    b"typing failed",
    b"discord_desktop_user_settings::nav::settings::user::host::state::HostState",
    b"gift-button-mount",
    b"gift-button.wrap",
    b"SEND_MESSAGE",
    b"gpui::elements::div::Stateful<gpui::elements::div::Div>",
    b"TextStyleRefinement",
    b"activity-timebar-progress-background",
    b"background-app-launcher-card-default",
    b"mana_gpui::components::switch::SwitchIndicator",
    b"mana_gpui::components::checkbox_indicator::CheckboxIndicator",
    b"mana_gpui::components::radio_indicator::RadioIndicator",
    b"leyline::progress::ProgressBar",
    b"leyline::spinner_native::Spinner",
    b"leyline::tooltip_view::Tooltip",
    b"mana_gpui::components::icon::IconArt",
    b"TOAST_IMAGE_SAVED",
    b"title-bar-update-bounce",
    b"UPDATE_DOWNLOADED",
    b"/science",
    b"/beaker",
    b"mana-tooltip-hover",
];

const TAG_STR_BASE: u16 = 0;
const TAG_LOC_BASE: u16 = 1000;

const STR_NO_DOMAINS: u16 = TAG_STR_BASE;
const STR_WEBAUTHN_CREDS: u16 = TAG_STR_BASE + 1;
const STR_TAFFY_ERR: u16 = TAG_STR_BASE + 2;
const STR_SECONDARY_MAP: u16 = TAG_STR_BASE + 3;
const STR_SLOT_MAP: u16 = TAG_STR_BASE + 4;
const STR_ARENA_CB: u16 = TAG_STR_BASE + 5;
const STR_ARENA_DEREF: u16 = TAG_STR_BASE + 6;
const STR_STYLE_REFINEMENT: u16 = TAG_STR_BASE + 7;
const STR_ALLOW_CONCURRENT_SCROLL: u16 = TAG_STR_BASE + 8;
const STR_BODY_RAN: u16 = TAG_STR_BASE + 9;
const STR_NO_ENTRY: u16 = TAG_STR_BASE + 10;
const STR_LEYLINE_MENU: u16 = TAG_STR_BASE + 11;
const STR_LEYLINE_TEXT_INPUT: u16 = TAG_STR_BASE + 12;
const STR_LOGOUT_SIDEBAR: u16 = TAG_STR_BASE + 13;
const STR_US_SIDEBAR_FIXED: u16 = TAG_STR_BASE + 14;
const STR_FRAME_LATENCY: u16 = TAG_STR_BASE + 15;
const STR_DXGI_SWAPCHAIN3: u16 = TAG_STR_BASE + 16;
const STR_SET_COLOR_SPACE1: u16 = TAG_STR_BASE + 17;
const STR_DEVICES_MISSING: u16 = TAG_STR_BASE + 18;
const STR_MULTISELECTABLE: u16 = TAG_STR_BASE + 19;
const STR_HOOK_MINIDUMP_KEPT: u16 = TAG_STR_BASE + 20;
const STR_LIVE_MINIDUMP_NOT_CREATED: u16 = TAG_STR_BASE + 21;
const STR_METRICS_V2: u16 = TAG_STR_BASE + 22;
const STR_CAT_ILLOCON: u16 = TAG_STR_BASE + 23;
const STR_US_CONTENT_ANCHOR: u16 = TAG_STR_BASE + 24;
const STR_US_PANEL_BOTTOM: u16 = TAG_STR_BASE + 25;
const STR_US_TOOLS_ROOM: u16 = TAG_STR_BASE + 26;
const STR_US_CONTENT_HEADER: u16 = TAG_STR_BASE + 27;
const STR_US_SECTIONS: u16 = TAG_STR_BASE + 28;
const STR_PHOENIX_CANCEL_SWITCH: u16 = TAG_STR_BASE + 29;
const STR_OPACITY_SCALE: u16 = TAG_STR_BASE + 30;
const STR_QUEST_BAR_BOUNTY_SHADOW: u16 = TAG_STR_BASE + 31;
const STR_APPS_BUTTON: u16 = TAG_STR_BASE + 32;
const STR_STICKER_BUTTON_LABEL: u16 = TAG_STR_BASE + 33;
const STR_TYPING_ROUTE: u16 = TAG_STR_BASE + 34;
const STR_TYPING_FAILED: u16 = TAG_STR_BASE + 35;
const STR_US_HOST_STATE: u16 = TAG_STR_BASE + 36;
const STR_GIFT_BUTTON_MOUNT: u16 = TAG_STR_BASE + 37;
const STR_GIFT_BUTTON_WRAP: u16 = TAG_STR_BASE + 38;
const STR_SEND_MESSAGE: u16 = TAG_STR_BASE + 39;
const STR_STATEFUL_DIV: u16 = TAG_STR_BASE + 40;
const STR_TEXT_STYLE_REFINEMENT: u16 = TAG_STR_BASE + 41;
const STR_PALETTE_TIMEBAR_BG: u16 = TAG_STR_BASE + 42;
const STR_PALETTE_LAUNCHER_CARD: u16 = TAG_STR_BASE + 43;
const STR_VE_SWITCH_INDICATOR: u16 = TAG_STR_BASE + 44;
const STR_VE_CHECKBOX_INDICATOR: u16 = TAG_STR_BASE + 45;
const STR_VE_RADIO_INDICATOR: u16 = TAG_STR_BASE + 46;
const STR_VE_PROGRESS_BAR: u16 = TAG_STR_BASE + 47;
const STR_VE_SPINNER: u16 = TAG_STR_BASE + 48;
const STR_VE_TOOLTIP: u16 = TAG_STR_BASE + 49;
const STR_VE_MANA_ICON: u16 = TAG_STR_BASE + 50;
const STR_TOAST_IMAGE_SAVED: u16 = TAG_STR_BASE + 51;
const STR_UPDATE_BOUNCE: u16 = TAG_STR_BASE + 52;
const STR_UPDATE_DOWNLOADED: u16 = TAG_STR_BASE + 53;
const STR_SCIENCE: u16 = TAG_STR_BASE + 54;
const STR_CLIENT_TELEMETRY: u16 = TAG_STR_BASE + 55;
const STR_TOOLTIP_HOVER: u16 = TAG_STR_BASE + 56;

const INTERACTIVITY_FIELDS: std::ops::Range<usize> = 0x100..0x1000;

const BLOOM_WORDS: usize = 1024;
const BLOOM_MASK: usize = (BLOOM_WORDS * 64) - 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StageTimingsMs {
    pub fingerprint_ms: f64,
    pub reloc_and_strings_ms: f64,
    pub text_xref_harvest_ms: f64,
    pub graph_solve_ms: f64,
    pub style_recovery_ms: f64,
    pub total_ms: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelemetryChokePoints {
    pub sentry_hook_minidump: Option<u64>,
    pub live_minidump_writer: Option<u64>,
    pub science: Option<AnalyticsSend>,
    pub client_telemetry: Option<AnalyticsSend>,
    pub metrics: Option<AnalyticsSend>,
}

impl TelemetryChokePoints {
    pub fn as_rva_list(&self) -> Vec<u64> {
        let mut out = Vec::new();
        if let Some(r) = self.sentry_hook_minidump {
            out.push(r);
        }
        if let Some(r) = self.live_minidump_writer {
            out.push(r);
        }
        for send in [self.science, self.client_telemetry, self.metrics] {
            out.extend(send.map(|send| send.poll));
        }
        out
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResolveReport {
    pub locators: LocatorTable,
    pub telemetry_choke_points: TelemetryChokePoints,
    pub cache_hit: bool,
    pub fallback_manifest_used: bool,
    pub timings: StageTimingsMs,
}

#[derive(Debug, Clone, Copy)]
struct RdataXref {
    site_rva: u32,
    tag: u16,
    fat_len: Option<u32>,
}

pub fn resolve_binary(
    exe_path: &Path,
    cache_path: Option<&Path>,
    fallback_manifest: Option<&[u8]>,
    pubkey: Option<&[u8; 32]>,
) -> Result<LocatorTable, HooksError> {
    resolve_binary_with_report(exe_path, cache_path, fallback_manifest, pubkey).map(|r| r.locators)
}

pub fn resolve_binary_with_report(
    exe_path: &Path,
    cache_path: Option<&Path>,
    fallback_manifest: Option<&[u8]>,
    pubkey: Option<&[u8; 32]>,
) -> Result<ResolveReport, HooksError> {
    let total_start = Instant::now();
    let pe = PeImage::open_readonly(exe_path)?;
    let fp_start = Instant::now();
    let fingerprint = pe.compute_fingerprint();
    let fingerprint_ms = fp_start.elapsed().as_secs_f64() * 1000.0;

    if let Some(cpath) = cache_path {
        if let Some(cached) = try_load_cache(cpath, &fingerprint) {
            let total_ms = total_start.elapsed().as_secs_f64() * 1000.0;
            return Ok(ResolveReport {
                locators: cached,
                telemetry_choke_points: TelemetryChokePoints::default(),
                cache_hit: true,
                fallback_manifest_used: false,
                timings: StageTimingsMs {
                    fingerprint_ms,
                    reloc_and_strings_ms: 0.0,
                    text_xref_harvest_ms: 0.0,
                    graph_solve_ms: 0.0,
                    style_recovery_ms: 0.0,
                    total_ms,
                },
            });
        }
    }

    let stage12_start = Instant::now();
    let (relocs, rdata_anchors) = rayon::join(
        || pe.scan_rdata_relocs_and_locations(RS_ANCHOR_SUFFIXES),
        || harvest_rdata_anchors(&pe),
    );
    let text_ptr_relocs = &relocs.text_ptr_relocs;
    let mut target_rdata: FxHashMap<u32, Vec<u16>> = FxHashMap::default();
    let mut rdata_bloom = [0u64; BLOOM_WORDS];
    for (idx, &needle) in STR_ANCHORS.iter().enumerate() {
        let tag = TAG_STR_BASE + idx as u16;
        for &rva in rdata_anchors.rvas(needle) {
            target_rdata.entry(rva).or_default().push(tag);
            bloom_insert(&mut rdata_bloom, rva);
        }
    }
    for (&rs_idx, locs) in &relocs.loc_matches {
        let tag = TAG_LOC_BASE + rs_idx as u16;
        for loc in locs {
            target_rdata.entry(loc.loc_rva).or_default().push(tag);
            bloom_insert(&mut rdata_bloom, loc.loc_rva);
        }
    }
    let reloc_and_strings_ms = stage12_start.elapsed().as_secs_f64() * 1000.0;

    let stage2_start = Instant::now();
    let (xrefs_by_tag, xref_index) = harvest_text_xrefs(&pe, &target_rdata, &rdata_bloom);
    let heavy_callers = heavy_hitters_from_index(&xref_index);
    let text_xref_harvest_ms = stage2_start.elapsed().as_secs_f64() * 1000.0;

    let stage34_text_before = text_bytes_access_count();
    let stage34_rdata_before = rdata_bytes_access_count();
    let section_index = SectionIndex {
        relocs: &relocs,
        rdata: &rdata_anchors,
        text: &xref_index,
    };
    let stage34_start = Instant::now();
    let mut table = LocatorTable {
        fingerprint: Some(fingerprint.clone()),
        resolved_caps: 0,
        quarantined_hooks: Vec::new(),
        rvas: BTreeMap::new(),
        globals: BTreeMap::new(),
        struct_offsets: BTreeMap::new(),
        style_map: Default::default(),
    };

    let (tracking_alloc, tracking_dealloc, tracking_live_bytes) =
        solve_tracking_allocator(&pe, &heavy_callers);
    if let Some(rva) = tracking_alloc {
        table.rvas.insert(RVA_TRACKING_ALLOC.to_owned(), rva as u64);
    }
    if let Some(rva) = tracking_dealloc {
        table.rvas.insert(RVA_TRACKING_DEALLOC.to_owned(), rva as u64);
    }
    if let Some(rva) = tracking_live_bytes {
        table
            .globals
            .insert(GLOBAL_TRACKING_LIVE_BYTES.to_owned(), rva as u64);
    }

    let gw_builder = solve_gateway_registry_builder(&pe, &xrefs_by_tag);
    if let Some(rva) = gw_builder {
        table
            .rvas
            .insert(RVA_GATEWAY_REGISTRY_BUILDER.to_owned(), rva as u64);
    }

    let lazylock_vtable_rva =
        gw_builder.and_then(|b| find_gateway_lazylock_vtable(&pe, b, &text_ptr_relocs));

    let http_client_poll = solve_http_client_poll(&pe, &xrefs_by_tag);
    if let Some(rva) = http_client_poll {
        table
            .rvas
            .insert(RVA_HTTP_CLIENT_POLL.to_owned(), rva as u64);
    }
    let http_response_poll = http_client_poll.and_then(|rva| solve_http_response_poll(&pe, rva));
    if let Some(rva) = http_response_poll {
        table
            .rvas
            .insert(RVA_HTTP_RESPONSE_POLL.to_owned(), rva as u64);
    }

    let (taffy_node_style, taffy_mark_dirty) = solve_taffy_node_and_mark_dirty(&pe, &xrefs_by_tag);
    if let Some(rva) = taffy_node_style {
        table
            .rvas
            .insert(RVA_TAFFY_NODE_STYLE.to_owned(), rva as u64);
    }
    if let Some(rva) = taffy_mark_dirty {
        table
            .rvas
            .insert(RVA_TAFFY_MARK_DIRTY.to_owned(), rva as u64);
    }

    let taffy_compute = solve_taffy_compute_child_layout(&pe, &xrefs_by_tag);
    if let Some(rva) = taffy_compute {
        table
            .rvas
            .insert(RVA_TAFFY_COMPUTE_CHILD_LAYOUT.to_owned(), rva as u64);
    }

    let taffy_cache = solve_taffy_cache_store(&pe, &xrefs_by_tag, tracking_dealloc);
    if let Some(rva) = taffy_cache {
        table
            .rvas
            .insert(RVA_TAFFY_CACHE_STORE.to_owned(), rva as u64);
    }

    let gpui_style_debug_fmt = solve_gpui_style_debug_fmt(&pe, &xrefs_by_tag);
    if let Some(rva) = gpui_style_debug_fmt {
        table
            .rvas
            .insert(RVA_GPUI_STYLE_DEBUG_FMT.to_owned(), rva as u64);
    }

    let (gpui_style_default, style_struct_size) =
        solve_gpui_style_default(&pe, &xrefs_by_tag, tracking_alloc);
    if let Some(rva) = gpui_style_default {
        table
            .rvas
            .insert(RVA_GPUI_STYLE_DEFAULT.to_owned(), rva as u64);
    }

    let gpui_div_request_layout = solve_gpui_div_request_layout(&pe, &xrefs_by_tag);
    if let Some(rva) = gpui_div_request_layout {
        table
            .rvas
            .insert(RVA_GPUI_DIV_REQUEST_LAYOUT.to_owned(), rva as u64);
    }

    let (elem_id_as_slice, elem_id_push, elem_id_guard_drop, win_elem_stack, win_hash_stack) =
        solve_elem_id_family(&pe, &xrefs_by_tag, tracking_alloc);
    if let Some(rva) = elem_id_push {
        table.rvas.insert(RVA_ELEM_ID_PUSH.to_owned(), rva as u64);
    }
    if let Some(rva) = elem_id_as_slice {
        table
            .rvas
            .insert(RVA_ELEM_ID_AS_SLICE.to_owned(), rva as u64);
    }
    if let Some(rva) = elem_id_guard_drop {
        table
            .rvas
            .insert(RVA_ELEM_ID_GUARD_DROP.to_owned(), rva as u64);
    }
    if let Some(off) = win_elem_stack {
        table
            .struct_offsets
            .insert(OFF_WINDOW_ELEM_ID_STACK.to_owned(), off);
    }
    if let Some(off) = win_hash_stack {
        table
            .struct_offsets
            .insert(OFF_WINDOW_ELEM_HASH_STACK.to_owned(), off);
    }
    if let (Some(push_rva), Some(elem_off)) = (elem_id_push, win_elem_stack) {
        if let Some(frame_off) = solve_window_layout_frame_stack(&pe, &xrefs_by_tag, push_rva, elem_off) {
            table
                .struct_offsets
                .insert(OFF_WINDOW_LAYOUT_FRAME_STACK.to_owned(), frame_off);
        }
    }

    let (mana_pool_80, mana_pool_64) = solve_mana_palette_pools(&pe, &xrefs_by_tag, tracking_alloc);
    if let Some(rva) = mana_pool_80 {
        table
            .rvas
            .insert(RVA_MANA_PALETTE_POOL_80.to_owned(), rva as u64);
    }
    if let Some(rva) = mana_pool_64 {
        table
            .rvas
            .insert(RVA_MANA_PALETTE_POOL_64.to_owned(), rva as u64);
    }

    let mana_theme_candidates = funcs_for_tag(&pe, &xrefs_by_tag, TAG_LOC_BASE + RS_MANA_THEME as u16);
    let mana_theme_update = solve_mana_theme_update(&pe, &mana_theme_candidates);
    if let Some(rva) = mana_theme_update {
        table
            .rvas
            .insert(RVA_MANA_THEME_UPDATE.to_owned(), rva as u64);
    }

    let (cached_views_a, cached_views_b) = solve_discord_cached_views(&pe, &xrefs_by_tag);
    if let Some(rva) = cached_views_a {
        table
            .rvas
            .insert(RVA_DISCORD_CACHED_VIEWS_A.to_owned(), rva as u64);
    }
    if let Some(rva) = cached_views_b {
        table
            .rvas
            .insert(RVA_DISCORD_CACHED_VIEWS_B.to_owned(), rva as u64);
    }

    if let Some(rva) = solve_discord_damage_diff(&pe, &xrefs_by_tag) {
        table
            .rvas
            .insert(RVA_DISCORD_DAMAGE_DIFF.to_owned(), rva as u64);
    }
    if let Some(rva) = solve_discord_bounds_tree(&pe, &xrefs_by_tag) {
        table
            .rvas
            .insert(RVA_DISCORD_BOUNDS_TREE.to_owned(), rva as u64);
    }
    if let Some(rva) = solve_a11y_tree_snapshot(&pe, &xrefs_by_tag) {
        table
            .rvas
            .insert(RVA_A11Y_TREE_SNAPSHOT.to_owned(), rva as u64);
    }
    if let Some(rva) = solve_settings_sidebar(&pe, &xrefs_by_tag) {
        table
            .rvas
            .insert(RVA_SETTINGS_SIDEBAR.to_owned(), rva as u64);
        let (commit_rva, grow_rva) = solve_settings_sidebar_helpers(&pe, rva);
        if let Some(c) = commit_rva {
            table
                .rvas
                .insert(RVA_SETTINGS_SIDEBAR_COMMIT.to_owned(), c as u64);
        }
        if let Some(g) = grow_rva {
            table
                .rvas
                .insert(RVA_SETTINGS_SIDEBAR_GROW.to_owned(), g as u64);
        }
    }
    if let Some(rva) = solve_action_list_head(&pe, &xrefs_by_tag) {
        table
            .globals
            .insert(GLOBAL_ACTION_LIST_HEAD.to_owned(), rva as u64);
    }
    if let Some(rva) = solve_dcomp_sdr_swapchain(&pe, &xrefs_by_tag) {
        table
            .rvas
            .insert(RVA_DCOMP_SDR_SWAPCHAIN.to_owned(), rva as u64);
    }
    if let Some(rva) = solve_dcomp_hdr_swapchain(&pe, &xrefs_by_tag) {
        table
            .rvas
            .insert(RVA_DCOMP_HDR_SWAPCHAIN.to_owned(), rva as u64);
    }
    if let Some(rva) = solve_dwrite_init(&pe, &xrefs_by_tag) {
        table.rvas.insert(RVA_DWRITE_INIT.to_owned(), rva as u64);
    }

    let analytics_send = |tag: u16, answer: Answer| {
        let functions = funcs_for_whole_text(&pe, &xrefs_by_tag, tag);
        solve_send(&pe, &functions, answer, &text_ptr_relocs)
    };
    let telemetry_choke_points = TelemetryChokePoints {
        sentry_hook_minidump: funcs_for_tag(&pe, &xrefs_by_tag, STR_HOOK_MINIDUMP_KEPT)
            .into_iter()
            .next()
            .map(|r| r as u64),
        live_minidump_writer: funcs_for_tag(&pe, &xrefs_by_tag, STR_LIVE_MINIDUMP_NOT_CREATED)
            .into_iter()
            .next()
            .map(|r| r as u64),
        science: analytics_send(STR_SCIENCE, Answer::Words(2)),
        client_telemetry: analytics_send(STR_CLIENT_TELEMETRY, Answer::Words(1)),
        metrics: analytics_send(STR_METRICS_V2, Answer::Flag),
    };

    let div_new_candidates = find_div_new_candidates(&pe, &xrefs_by_tag, tracking_alloc);
    let div_into_any_candidates =
        find_gpui_div_into_any_candidates(&pe, &xrefs_by_tag, &div_new_candidates, tracking_alloc, tracking_dealloc);
    let leyline_menu_candidates = find_leyline_copy_candidates(&pe, &xrefs_by_tag, STR_LEYLINE_MENU);
    let leyline_input_candidates =
        find_leyline_copy_candidates(&pe, &xrefs_by_tag, STR_LEYLINE_TEXT_INPUT);
    let mana_cx_candidates: Vec<u32> = mana_theme_candidates
        .iter()
        .copied()
        .filter(|&rva| {
            pe.find_function(rva)
                .map(|f| (150..=700).contains(&f.len()))
                .unwrap_or(false)
        })
        .collect();

    let lazylock_force_fn =
        lazylock_vtable_rva.and_then(|vt| find_single_rdata_lea_func(&pe, &xref_index, vt));

    let text_style_debug_fmt = solve_text_style_debug_fmt(&pe, &xrefs_by_tag);
    if let Some(rva) = text_style_debug_fmt {
        table
            .rvas
            .insert(RVA_TEXT_STYLE_DEBUG_FMT.to_owned(), rva as u64);
    }

    let mana_palette_candidates = find_mana_palette_get_token_candidates(&pe, &xrefs_by_tag);

    let cat_illocon_candidates = funcs_for_tag(&pe, &xrefs_by_tag, STR_CAT_ILLOCON);
    let us_content = solve_us_content(&pe, &xrefs_by_tag);
    if let Some(rva) = us_content {
        table.rvas.insert(RVA_US_CONTENT.to_owned(), rva as u64);
    }
    let us_content_hdr = funcs_for_tag(&pe, &xrefs_by_tag, STR_US_CONTENT_HEADER)
        .into_iter()
        .next();
    if let Some(rva) = us_content_hdr {
        table.rvas.insert(RVA_US_CONTENT_HDR.to_owned(), rva as u64);
    }
    let us_frame_candidates = funcs_for_tag(&pe, &xrefs_by_tag, STR_US_TOOLS_ROOM);
    let tooltip_hover_fns = funcs_for_tag(&pe, &xrefs_by_tag, STR_TOOLTIP_HOVER);

    let mut caller_query_targets: Vec<u32> = Vec::new();
    caller_query_targets.extend_from_slice(&div_new_candidates);
    caller_query_targets.extend_from_slice(&div_into_any_candidates);
    caller_query_targets.extend_from_slice(&leyline_menu_candidates);
    caller_query_targets.extend_from_slice(&leyline_input_candidates);
    caller_query_targets.extend_from_slice(&mana_cx_candidates);
    caller_query_targets.extend_from_slice(&cat_illocon_candidates);
    caller_query_targets.extend_from_slice(&us_frame_candidates);
    caller_query_targets.extend_from_slice(&tooltip_hover_fns);
    if let Some(rva) = us_content {
        caller_query_targets.push(rva);
    }
    if let Some(force_rva) = lazylock_force_fn {
        caller_query_targets.push(force_rva);
    }
    caller_query_targets.extend_from_slice(&mana_palette_candidates);
    caller_query_targets.sort_unstable();
    caller_query_targets.dedup();

    let batch_callers = find_direct_callers_batch(&pe, &xref_index, &caller_query_targets);

    let gpui_div_new = pick_highest_caller(&div_new_candidates, &batch_callers);
    if let Some(rva) = gpui_div_new {
        table.rvas.insert(RVA_GPUI_DIV_NEW.to_owned(), rva as u64);
    }
    let gpui_div_into_any = pick_highest_caller(&div_into_any_candidates, &batch_callers);
    if let Some(rva) = gpui_div_into_any {
        table
            .rvas
            .insert(RVA_GPUI_DIV_INTO_ANY.to_owned(), rva as u64);
    }

    let mana_cx_theme = pick_highest_caller(&mana_cx_candidates, &batch_callers);
    if let Some(rva) = mana_cx_theme {
        table.rvas.insert(RVA_MANA_CX_THEME.to_owned(), rva as u64);
    }
    if let Some(rva) = pick_highest_caller(&leyline_menu_candidates, &batch_callers) {
        table
            .rvas
            .insert(RVA_LEYLINE_MENU_COPY.to_owned(), rva as u64);
    }
    if let Some(rva) = pick_highest_caller(&leyline_input_candidates, &batch_callers) {
        table
            .rvas
            .insert(RVA_LEYLINE_TEXT_INPUT_COPY.to_owned(), rva as u64);
    }

    if let Some(rva) = solve_asset_source_load(
        &pe,
        &cat_illocon_candidates,
        &batch_callers,
        &text_ptr_relocs,
    ) {
        table
            .rvas
            .insert(RVA_ASSET_SOURCE_LOAD.to_owned(), rva as u64);
    }

    let us_item_click = us_content.and_then(|c| solve_us_item_click(&pe, c, &batch_callers));
    if let Some(rva) = us_item_click {
        table.rvas.insert(RVA_US_ITEM_CLICK.to_owned(), rva as u64);
    }

    let (us_frame, us_pane_dispatch) =
        solve_us_frame_and_pane_dispatch(&pe, &us_frame_candidates, us_item_click, &batch_callers);
    if let Some(rva) = us_frame {
        table.rvas.insert(RVA_US_FRAME.to_owned(), rva as u64);
    }
    if let Some(rva) = us_pane_dispatch {
        table
            .rvas
            .insert(RVA_US_PANE_DISPATCH.to_owned(), rva as u64);
    }

    let phoenix_page = funcs_for_tag(&pe, &xrefs_by_tag, STR_PHOENIX_CANCEL_SWITCH)
        .into_iter()
        .next();

    let node_v_flex = solve_node_v_flex(&pe, us_content_hdr, us_frame, phoenix_page, tracking_alloc);
    if let Some(rva) = node_v_flex {
        table.rvas.insert(RVA_NODE_V_FLEX.to_owned(), rva as u64);
    }

    let (us_sidebar_row_wrap, us_render_nav_item, node_h_flex, rc_make_mut) =
        solve_us_render_nav_and_h_flex(&pe, &xrefs_by_tag, node_v_flex);
    if let Some(rva) = us_sidebar_row_wrap {
        table
            .rvas
            .insert(RVA_US_SIDEBAR_ROW_WRAP.to_owned(), rva as u64);
    }
    if let Some(rva) = us_render_nav_item {
        table
            .rvas
            .insert(RVA_US_RENDER_NAV_ITEM.to_owned(), rva as u64);
    }
    if let Some(rva) = node_h_flex {
        table.rvas.insert(RVA_NODE_H_FLEX.to_owned(), rva as u64);
    }
    if let Some(rva) = solve_us_nav_item_on_click(&pe, &xrefs_by_tag, &text_ptr_relocs) {
        table
            .rvas
            .insert(RVA_US_NAV_ITEM_ON_CLICK.to_owned(), rva as u64);
    }

    let mut smallvec_push = None;
    if let (Some(pp_rva), Some(v_flex)) = (phoenix_page, node_v_flex) {
        let pp = solve_phoenix_page_components(&pe, pp_rva, v_flex);
        if let Some(rva) = pp.row_build {
            table
                .rvas
                .insert(RVA_SETTINGS_ROW_BUILD.to_owned(), rva as u64);
        }
        if let Some(rva) = pp.row_wrap {
            table
                .rvas
                .insert(RVA_SETTINGS_ROW_WRAP.to_owned(), rva as u64);
        }
        if let Some(rva) = pp.page_title {
            table
                .rvas
                .insert(RVA_SETTINGS_PAGE_TITLE.to_owned(), rva as u64);
        }
        if let Some(rva) = pp.page_desc {
            table
                .rvas
                .insert(RVA_SETTINGS_PAGE_DESC.to_owned(), rva as u64);
        }
        if let Some(rva) = pp.page_section {
            table
                .rvas
                .insert(RVA_SETTINGS_PAGE_SECTION.to_owned(), rva as u64);
        }
        if let Some(rva) = pp.section_append {
            table
                .rvas
                .insert(RVA_SETTINGS_SECTION_APPEND.to_owned(), rva as u64);
        }
        if let Some(rva) = pp.btn_a {
            table
                .rvas
                .insert(RVA_SETTINGS_BTN_A.to_owned(), rva as u64);
        }
        if let Some(rva) = pp.btn_b {
            table
                .rvas
                .insert(RVA_SETTINGS_BTN_B.to_owned(), rva as u64);
        }
        if let Some(rva) = pp.badge_a {
            table
                .rvas
                .insert(RVA_NATIVE_BADGE_A.to_owned(), rva as u64);
        }
        if let Some(rva) = pp.badge_b {
            table
                .rvas
                .insert(RVA_NATIVE_BADGE_B.to_owned(), rva as u64);
        }
        smallvec_push = pp.smallvec_push;
    }

    if let (Some(content_rva), Some(rc_mut)) = (us_content, rc_make_mut) {
        if let Some(rva) = solve_node_set_id(&pe, content_rva, rc_mut) {
            table.rvas.insert(RVA_NODE_SET_ID.to_owned(), rva as u64);
        }
    }

    if let (Some(click_rva), Some(pane_rva), Some(rc_mut), Some(sv_push)) =
        (us_item_click, us_pane_dispatch, rc_make_mut, smallvec_push)
    {
        if let Some(rva) = solve_node_push_any(&pe, click_rva, pane_rva, rc_mut, sv_push) {
            table.rvas.insert(RVA_NODE_PUSH_ANY.to_owned(), rva as u64);
        }
    }

    if let Some(into_any) = gpui_div_into_any {
        let (req_layout, prepaint, layout_core) = solve_any_div_layout_and_prepaint(&pe, into_any);
        if let Some(rva) = req_layout {
            table
                .rvas
                .insert(RVA_ANY_DIV_REQUEST_LAYOUT.to_owned(), rva as u64);
        }
        if let Some(rva) = prepaint {
            table
                .rvas
                .insert(RVA_ANY_DIV_PREPAINT.to_owned(), rva as u64);
        }
        if let Some(rva) = layout_core {
            table
                .rvas
                .insert(RVA_DIV_LAYOUT_CORE.to_owned(), rva as u64);
        }
    }

    if let Some(rva) = solve_any_stateful_div_paint(&pe, &xrefs_by_tag) {
        table
            .rvas
            .insert(RVA_ANY_STATEFUL_DIV_PAINT.to_owned(), rva as u64);
    }

    if let Some(rva) = solve_shared_string_into_any(&pe, &xrefs_by_tag) {
        table
            .rvas
            .insert(RVA_SHARED_STRING_INTO_ANY.to_owned(), rva as u64);
    }

    if let (Some(div_new), Some(div_into_any), Some(cx_theme)) =
        (gpui_div_new, gpui_div_into_any, mana_cx_theme)
    {
        if let Some(rva) = solve_mana_switch(&pe, &xrefs_by_tag, div_new, div_into_any, cx_theme) {
            table.rvas.insert(RVA_MANA_SWITCH.to_owned(), rva as u64);
        }
    }

    if let Some((pal_rva, sz)) =
        resolve_mana_palette_token_and_size(&pe, &mana_palette_candidates, &batch_callers)
    {
        table
            .rvas
            .insert(RVA_MANA_PALETTE_GET_TOKEN.to_owned(), pal_rva as u64);
        table.struct_offsets.insert(OFF_MANA_PALETTE_SIZE.to_owned(), sz);
    }

    if let Some(div_new) = gpui_div_new {
        let (mana_text, div_set_id_str, div_set_text) =
            solve_mana_text_and_div_setters(&pe, &xrefs_by_tag, div_new);
        if let Some(rva) = mana_text {
            table.rvas.insert(RVA_MANA_TEXT.to_owned(), rva as u64);
        }
        if let Some(rva) = div_set_id_str {
            table.rvas.insert(RVA_DIV_SET_ID_STR.to_owned(), rva as u64);
            if let Some(elem_id_off) = extract_interactivity_elem_id_offset(&pe, rva) {
                table
                    .struct_offsets
                    .insert(OFF_INTERACTIVITY_ELEMENT_ID.to_owned(), elem_id_off);
            }
        }
        if let Some(rva) = div_set_text {
            table.rvas.insert(RVA_DIV_SET_TEXT.to_owned(), rva as u64);
        }
        if let (Some(text_rva), Some(set_txt_rva)) = (mana_text, div_set_text) {
            if let Some(rva) = solve_div_set_label(&pe, text_rva, set_txt_rva) {
                table.rvas.insert(RVA_DIV_SET_LABEL.to_owned(), rva as u64);
            }
        }
        if let Some((rva, options_size)) =
            solve_div_set_tooltip(&pe, &tooltip_hover_fns, &batch_callers)
        {
            table.rvas.insert(RVA_DIV_SET_TOOLTIP.to_owned(), rva as u64);
            table
                .struct_offsets
                .insert(OFF_TOOLTIP_OPTIONS_SIZE.to_owned(), options_size);
        }
        let (svg_new, svg_into_any) =
            solve_gpui_svg_helpers(&pe, &xrefs_by_tag, div_new, div_set_id_str);
        if let Some(rva) = svg_new {
            table.rvas.insert(RVA_GPUI_SVG_NEW.to_owned(), rva as u64);
        }
        if let Some(rva) = svg_into_any {
            table
                .rvas
                .insert(RVA_GPUI_SVG_INTO_ANY.to_owned(), rva as u64);
        }
    }

    if let Some(redraw) = solve_window_redraw(&pe, &xref_index) {
        table
            .rvas
            .insert(RVA_WINDOW_REFRESH.to_owned(), redraw.refresh as u64);
        table
            .rvas
            .insert(RVA_WINDOW_NOTIFY_NEXT_FRAME.to_owned(), redraw.notify_next_frame as u64);
        for (key, off) in [
            (OFF_WINDOW_INVALIDATOR, redraw.invalidator_off),
            (OFF_INVALIDATOR_DIRTY, redraw.dirty_off),
            (OFF_WINDOW_VIEW_STACK_LEN, redraw.view_stack_len_off),
            (OFF_APP_WINDOWS, redraw.app_windows_off),
        ] {
            table.struct_offsets.insert(key.to_owned(), off);
        }
    }

    if let Some(len_off) = solve_window_content_mask_indexed(&xref_index) {
        table
            .struct_offsets
            .insert(OFF_WINDOW_CONTENT_MASK_LEN.to_owned(), len_off);
    }

    if let Some((scroll_offset, content_size)) = solve_scroll_fields(&pe, &xref_index) {
        for (key, off) in [
            (OFF_INTERACTIVITY_SCROLL_OFFSET, scroll_offset),
            (OFF_INTERACTIVITY_CONTENT_SIZE, content_size),
        ] {
            table.struct_offsets.insert(key.to_owned(), off);
        }
    }

    if let Some(toast) = solve_toast(&pe, &xref_index, &xrefs_by_tag) {
        for (key, rva) in [
            (RVA_TOAST_NEW, toast.new),
            (RVA_TOAST_SHOW_FOR, toast.show_for),
            (RVA_APP_FINISH_UPDATE, toast.finish_update),
            (RVA_APP_BORROW_DROP, toast.borrow_drop),
        ] {
            table.rvas.insert(key.to_owned(), rva as u64);
        }
        for (key, off) in [
            (OFF_APP_PENDING_UPDATES, toast.pending_updates_off),
            (OFF_TOAST_KIND, toast.kind_off),
            (OFF_TOAST_ID, toast.id_off),
        ] {
            table.struct_offsets.insert(key.to_owned(), off);
        }
    }

    if let Some(title_bar) = solve_title_bar(&pe, &xrefs_by_tag) {
        if let Some(off) = solve_hitbox_offset(&pe, title_bar.occlude) {
            table
                .struct_offsets
                .insert(OFF_INTERACTIVITY_HITBOX.to_owned(), off);
        }
        for (key, rva) in [
            (RVA_TITLE_BAR, title_bar.render),
            (RVA_TITLE_BAR_BUTTON, title_bar.button),
            (RVA_TITLE_BAR_UPDATE_STATE, title_bar.update_state),
            (RVA_CLICKABLE_OCCLUDE, title_bar.occlude),
            (RVA_CLICKABLE_INTO_ANY, title_bar.into_any),
            (RVA_CLICKABLE_PUSH_CHILD, title_bar.push_child),
        ] {
            table.rvas.insert(key.to_owned(), rva as u64);
        }
        for (key, off) in [
            (OFF_CLICKABLE_SIZE, title_bar.clickable_size),
            (OFF_CLICKABLE_ON_CLICK, title_bar.on_click_off),
            (OFF_CLICKABLE_NO_DRAG, title_bar.no_drag_off),
            (OFF_TITLE_BAR_UPDATE_ICON, title_bar.update_icon),
        ] {
            table.struct_offsets.insert(key.to_owned(), off);
        }
        if let Some(icons) = crate::icon_table::solve_icon_table(&pe, title_bar.button) {
            table.rvas.insert(RVA_ICON_TABLE.to_owned(), icons as u64);
        }
    }

    if let Some(commands) = find_command_table(&pe, &section_index) {
        if let Some(rva) = solve_command_list(&pe, &xref_index, commands) {
            table.rvas.insert(RVA_COMMAND_LIST.to_owned(), rva as u64);
            if let Some(lookup) = solve_command_lookup(&pe, &xref_index, commands, rva) {
                for (key, rva) in [
                    (RVA_TYPED_COMMAND, lookup.typed),
                    (RVA_COMMAND_BY_ID, lookup.by_id),
                    (RVA_COMMAND_FROM_ROW, lookup.from_row),
                ] {
                    table.rvas.insert(key.to_owned(), rva as u64);
                }
            }
        }
        if let Some(rva) = solve_command_selected_event(&pe, &section_index) {
            table.rvas.insert(RVA_COMMAND_SELECTED_EVENT.to_owned(), rva as u64);
        }
        if let Some(chat) = solve_chat_submit(&pe, &section_index, commands) {
            for (key, rva) in [
                (RVA_CHAT_SUBMIT, chat.submit),
                (RVA_CHAT_PLAN, chat.plan),
                (RVA_CHAT_PLAN_DROP, chat.plan_drop),
                (RVA_CHAT_ENTER, chat.enter.rva),
                (RVA_APP_ENTITY, chat.entity),
            ] {
                table.rvas.insert(key.to_owned(), rva as u64);
            }
            if let Some(options) = chat.options {
                for (key, rva) in [
                    (RVA_CHAT_OPTIONS, options.read),
                    (RVA_CHAT_SHOW_WRONG_OPTION, options.show_wrong),
                    (RVA_CHAT_OPTIONS_DROP, options.drop),
                ] {
                    table.rvas.insert(key.to_owned(), rva as u64);
                }
            }
            for (key, off) in [
                (OFF_APP_ENTITIES, chat.entities_off),
                (OFF_CHAT_BOX, chat.box_off),
                (OFF_CHAT_BOX_TEXT, chat.text_off),
                (OFF_CHAT_ENTER_PICKS, chat.enter.picks_off),
                (OFF_CHAT_LIST_ROW, chat.enter.row_off),
            ] {
                table.struct_offsets.insert(key.to_owned(), off);
            }
            if let Some(reply) = solve_chat_reply(&pe, &section_index, chat.entity) {
                for (key, rva) in [
                    (RVA_WINDOW_DISPATCH_ACTION, reply.dispatch_action),
                    (RVA_EDIT_LAST_ACTION, reply.edit_last_action),
                    (RVA_CHAT_EDIT_LAST, reply.edit_last),
                    (RVA_MESSAGE_ACTION, reply.message_action),
                    (RVA_LAYER_OPEN, reply.layer_open),
                    (RVA_REPLY_CANCEL, reply.cancel),
                    (RVA_REPLY_JUMP, reply.jump),
                    (RVA_SCROLL_TO_MESSAGE, reply.scroll),
                    (RVA_ESCAPE_CHANNELS_ACTION, reply.escape_action),
                    (RVA_ESCAPE_CHANNELS, reply.escape),
                    (RVA_WORKSPACE_CHATS, reply.workspace_chats),
                    (RVA_CHAT_IN_SLOT, reply.chat_in_slot),
                ] {
                    table.rvas.insert(key.to_owned(), rva as u64);
                }
                for (key, off) in [
                    (OFF_CHAT_FOCUS_MESSAGE, reply.focus_off),
                    (OFF_CHAT_ITEMS, reply.items.items_off),
                    (OFF_ITEM_LIST, reply.items.list_off),
                    (OFF_ITEM_ID, reply.items.id_off),
                    (OFF_ITEM_MESSAGE, reply.items.message_off),
                    (OFF_CHAT_STATE, reply.state_off),
                    (OFF_CHAT_STATE_REPLY, reply.reply_off),
                    (OFF_MESSAGE_TYPE, reply.type_off),
                    (OFF_MESSAGE_FLAGS, reply.flags_off),
                ] {
                    table.struct_offsets.insert(key.to_owned(), off);
                }
                if let Some(edits) = solve_chat_edits(&pe, &xref_index, chat.submit, reply.state_off) {
                    for (key, rva) in [
                        (RVA_EDIT_SAVE, edits.save),
                        (RVA_EDIT_PLAN, edits.plan),
                        (RVA_EDIT_HAS_BLANK, edits.has_blank),
                    ] {
                        table.rvas.insert(key.to_owned(), rva as u64);
                    }
                    table.struct_offsets.insert(OFF_CHAT_STATE_EDIT.to_owned(), edits.edit_off);
                }
            }
        }
    }

    insert_messages(&pe, &section_index, &mut table);

    account_actions::add_account_locators(&pe, &section_index, &mut table);
    read_all::add_read_all_locators(&pe, &section_index, &mut table);
    add_menu_translate_locators(&pe, &section_index, &mut table);
    crate::expressions::add_expression_locators(&pe, &section_index, &mut table);
    crate::scale_fade::add_locators(&pe, &section_index, &mut table);
    voice_volume::add_volume_locators(&pe, &section_index, &mut table);
    crate::zoom::add_locators(&pe, &section_index, &mut table);
    crate::sidebar::add_locators(&pe, &section_index, &mut table);

    insert_node_render(&pe, &section_index, &mut table);
    solve_view_element_components(&pe, &xrefs_by_tag, &mut table);

    if let Some(image) = solve_image_element(&pe, &section_index) {
        for (key, rva) in [
            (RVA_GPUI_IMAGE_NEW, image.new),
            (RVA_GPUI_IMAGE_INTO_ANY, image.into_any),
        ] {
            table.rvas.insert(key.to_owned(), rva.into());
        }
    }

    if let Some(theme_upd) = mana_theme_update {
        if let Some(rva) = solve_gpui_app_refresh_windows(&pe, theme_upd) {
            table
                .rvas
                .insert(RVA_GPUI_APP_REFRESH_WINDOWS.to_owned(), rva as u64);
        }
    }

    let composer_apps = funcs_for_tag(&pe, &xrefs_by_tag, STR_APPS_BUTTON)
        .into_iter()
        .next();
    if let Some(rva) = composer_apps {
        table.rvas.insert(RVA_COMPOSER_APPS.to_owned(), rva as u64);
    }
    if let Some(rva) = solve_composer_sticker(&pe, &xrefs_by_tag, composer_apps) {
        table
            .rvas
            .insert(RVA_COMPOSER_STICKER.to_owned(), rva as u64);
    }
    if let Some(rva) = solve_composer_gift_mount_render(&pe, &xrefs_by_tag) {
        table
            .rvas
            .insert(RVA_COMPOSER_GIFT_MOUNT_RENDER.to_owned(), rva as u64);
    }
    if let Some(rva) = solve_mana_icon_into_any(&pe, &xref_index, mana_cx_theme) {
        table
            .rvas
            .insert(RVA_MANA_ICON_INTO_ANY.to_owned(), rva as u64);
    }
    if let Some(rva) = solve_http_typing_poll(&pe, &xrefs_by_tag) {
        table
            .rvas
            .insert(RVA_HTTP_TYPING_POLL.to_owned(), rva as u64);
    }

    let (gateway_lookup, gateway_hashmap) = lazylock_force_fn
        .and_then(|force_rva| {
            let callers = batch_callers.get(&force_rva)?;
            solve_gateway_lookup_and_hashmap(&pe, callers)
        })
        .unwrap_or((None, None));
    if let Some(rva) = gateway_lookup {
        table
            .rvas
            .insert(RVA_GATEWAY_LOOKUP.to_owned(), rva as u64);
    }
    if let Some(rva) = gateway_hashmap {
        table
            .globals
            .insert(GLOBAL_GATEWAY_HASHMAP.to_owned(), rva as u64);
    }

    if let Some(lookup_rva) = gateway_lookup {
        let lookup_callers_map = find_direct_callers_batch(&pe, &xref_index, &[lookup_rva]);
        if let Some(lookup_callers) = lookup_callers_map.get(&lookup_rva) {
            if let Some(dispatch_rva) = solve_gateway_dispatch_single(
                &pe,
                lookup_rva,
                lookup_callers,
                tracking_alloc,
                tracking_dealloc,
            ) {
                table
                    .rvas
                    .insert(RVA_GATEWAY_DISPATCH_SINGLE.to_owned(), dispatch_rva as u64);
            }
        }
    }
    add_login_locators(&pe, &section_index, &mut table);
    add_cached_server_locators(&pe, &section_index, &mut table);
    LAST_STAGE34_TEXT_SCANS.store(
        text_bytes_access_count().saturating_sub(stage34_text_before),
        Ordering::Relaxed,
    );
    LAST_STAGE34_RDATA_SCANS.store(
        rdata_bytes_access_count().saturating_sub(stage34_rdata_before),
        Ordering::Relaxed,
    );
    drop(xref_index);
    let graph_solve_ms = stage34_start.elapsed().as_secs_f64() * 1000.0;

    let stage5_start = Instant::now();
    let div_styled_setter = solve_div_styled_setter(&pe, &xrefs_by_tag);
    if let (Some(div_new), Some(div_into_any), Some(alloc_rva), Some(dealloc_rva)) = (
        gpui_div_new,
        gpui_div_into_any,
        tracking_alloc,
        tracking_dealloc,
    ) {
        if let Ok(div_layout) = recover_div_layout(
            &pe,
            div_new,
            div_into_any,
            alloc_rva,
            dealloc_rva,
            div_styled_setter,
        ) {
            table
                .struct_offsets
                .insert(OFF_DIV_SIZE.to_owned(), div_layout.div_size);
            table
                .struct_offsets
                .insert(OFF_INTERACTIVITY_SIZE.to_owned(), div_layout.interactivity_size);
            table
                .struct_offsets
                .insert(OFF_DIV_CHILDREN.to_owned(), div_layout.div_children_offset);
            table
                .struct_offsets
                .insert(OFF_DRAWABLE_DIV_INNER.to_owned(), div_layout.drawable_div_inner_offset);
            table.struct_offsets.insert(
                OFF_DRAWABLE_DIV_INTERACTIVITY.to_owned(),
                div_layout.drawable_div_inner_offset + 8,
            );
            table.struct_offsets.insert(
                OFF_INTERACTIVITY_STYLE_PTR.to_owned(),
                div_layout.interactivity_style_ptr_offset,
            );
            let style_sz = style_struct_size.unwrap_or(640);
            table
                .struct_offsets
                .insert(OFF_STYLE_SIZE.to_owned(), style_sz);
            if let Some(drop_rva) = div_layout.any_element_drop_rva {
                table
                    .rvas
                    .insert(RVA_ANY_ELEMENT_DROP.to_owned(), drop_rva as u64);
            }

            if let Some(fmt_rva) = gpui_style_debug_fmt {
                if let Ok(mut style_map) = recover_style_offset_map(
                    &pe,
                    fmt_rva,
                    style_sz,
                    div_layout.interactivity_style_ptr_offset,
                ) {
                    if let Some(txt_fmt_rva) = text_style_debug_fmt {
                        let _ = recover_text_style_offset_map(&pe, txt_fmt_rva, &mut style_map);
                    }
                    table.style_map = style_map;
                }
            }
        }
    }
    let style_recovery_ms = stage5_start.elapsed().as_secs_f64() * 1000.0;

    table.set_caps(compute_resolved_caps(&table));

    let mut fallback_manifest_used = false;
    if !table.missing_rvas().is_empty()
        || !table.missing_globals().is_empty()
        || !table.missing_offsets().is_empty()
    {
        if let (Some(manifest_bytes), Some(pk)) = (fallback_manifest, pubkey) {
            let full_sha256 = pe.compute_full_sha256();
            let fallback = verify_fallback_manifest(manifest_bytes, &full_sha256, pk)?;
            merge_fallback_locators(&mut table, &fallback);
            table.set_caps(compute_resolved_caps(&table));
            fallback_manifest_used = true;
        }
    }

    if let Some(cpath) = cache_path {
        let _ = save_cache_atomic(cpath, &table);
    }

    let total_ms = total_start.elapsed().as_secs_f64() * 1000.0;
    Ok(ResolveReport {
        locators: table,
        telemetry_choke_points,
        cache_hit: false,
        fallback_manifest_used,
        timings: StageTimingsMs {
            fingerprint_ms,
            reloc_and_strings_ms,
            text_xref_harvest_ms,
            graph_solve_ms,
            style_recovery_ms,
            total_ms,
        },
    })
}

pub fn resolve_telemetry_choke_points(exe_path: &Path) -> Result<TelemetryChokePoints, HooksError> {
    let report = resolve_binary_with_report(exe_path, None, None, None)?;
    Ok(report.telemetry_choke_points)
}

fn try_load_cache(path: &Path, expected: &BuildFingerprint) -> Option<LocatorTable> {
    let raw = fs::read(path).ok()?;
    let table: LocatorTable = serde_json::from_slice(&raw).ok()?;
    let fp = table.fingerprint.as_ref()?;
    if fp.schema_version == LOCATOR_SCHEMA_VERSION && fp.matches(expected) {
        Some(table)
    } else {
        None
    }
}

fn save_cache_atomic(path: &Path, table: &LocatorTable) -> Result<(), HooksError> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let tmp = path.with_extension("tmp");
    let json = serde_json::to_vec_pretty(table)
        .map_err(|e| HooksError::Cache(e.to_string()))?;
    fs::write(&tmp, json)?;
    let _ = fs::remove_file(path);
    fs::rename(&tmp, path)?;
    Ok(())
}

fn merge_fallback_locators(dst: &mut LocatorTable, src: &LocatorTable) {
    for (k, &v) in &src.rvas {
        dst.rvas.entry(k.clone()).or_insert(v);
    }
    for (k, &v) in &src.globals {
        dst.globals.entry(k.clone()).or_insert(v);
    }
    for (k, &v) in &src.struct_offsets {
        dst.struct_offsets.entry(k.clone()).or_insert(v);
    }
    if dst.style_map.fields.is_empty() && src.style_map.validate_bounds() {
        dst.style_map = src.style_map.clone();
    }
}

fn compute_resolved_caps(table: &LocatorTable) -> SunriseCaps {
    let mut caps = SunriseCaps::tier0();

    if table.rva(RVA_TRACKING_ALLOC).is_some()
        && table.rva(RVA_TRACKING_DEALLOC).is_some()
        && table.global(GLOBAL_TRACKING_LIVE_BYTES).is_some()
    {
        caps |= SunriseCaps::TRACKING_ALLOC;
    }
    if (table.rva(RVA_GATEWAY_DISPATCH_SINGLE).is_some() && table.rva(RVA_GATEWAY_LOOKUP).is_some())
        || table.rva(RVA_GATEWAY_REGISTRY_BUILDER).is_some()
    {
        caps |= SunriseCaps::GATEWAY_DISPATCH;
    }
    if table.rva(RVA_HTTP_CLIENT_POLL).is_some() && table.rva(RVA_HTTP_RESPONSE_POLL).is_some() {
        caps |= SunriseCaps::HTTP_TRANSPORT;
    }
    if table.rva(RVA_MANA_CX_THEME).is_some()
        && table.rva(RVA_MANA_PALETTE_POOL_80).is_some()
        && table.rva(RVA_MANA_PALETTE_POOL_64).is_some()
    {
        caps |= SunriseCaps::THEME_TOKENS;
    }
    if table.global(GLOBAL_ACTION_LIST_HEAD).is_some() {
        caps |= SunriseCaps::CUSTOM_ACTIONS;
    }
    if table.rva(RVA_TAFFY_NODE_STYLE).is_some()
        && table.rva(RVA_TAFFY_COMPUTE_CHILD_LAYOUT).is_some()
        && table.rva(RVA_TAFFY_MARK_DIRTY).is_some()
    {
        caps |= SunriseCaps::TAFFY_LAYOUT;
    }
    if table.rva(RVA_ELEM_ID_PUSH).is_some()
        && table.rva(RVA_ELEM_ID_AS_SLICE).is_some()
        && table.rva(RVA_ELEM_ID_GUARD_DROP).is_some()
        && table.offset(OFF_WINDOW_ELEM_ID_STACK).is_some()
    {
        caps |= SunriseCaps::ELEMENT_ID_STACK;
    }
    if table.style_map.validate_bounds()
        && !table.style_map.fields.is_empty()
        && table.style_map.interactivity_style_ptr_offset != 0
    {
        caps |= SunriseCaps::GPUI_STYLE_PATCH;
    }
    if caps.contains(SunriseCaps::TRACKING_ALLOC)
        && caps.contains(SunriseCaps::GPUI_STYLE_PATCH)
        && table.rva(RVA_GPUI_DIV_NEW).is_some()
        && table.rva(RVA_GPUI_DIV_INTO_ANY).is_some()
        && table.rva(RVA_GPUI_STYLE_DEFAULT).is_some()
        && table.rva(RVA_DIV_SET_ID_STR).is_some()
        && table.rva(RVA_DIV_SET_TEXT).is_some()
        && table.offset(OFF_DIV_SIZE).is_some_and(|s| (64..=512).contains(&s))
        && table.offset(OFF_INTERACTIVITY_SIZE).is_some_and(|s| s > table.style_map.interactivity_style_ptr_offset)
        && table.offset(OFF_DIV_CHILDREN).is_some()
    {
        caps |= SunriseCaps::NATIVE_DIV_SPLICE;
    }
    if table.rva(RVA_LEYLINE_MENU_COPY).is_some() {
        caps |= SunriseCaps::LEYLINE_MENUS;
    }
    if table.rva(RVA_LEYLINE_TEXT_INPUT_COPY).is_some() {
        caps |= SunriseCaps::LEYLINE_MODALS;
    }
    if caps.contains(SunriseCaps::NATIVE_DIV_SPLICE)
        && table.rva(RVA_SETTINGS_SIDEBAR).is_some()
        && table.rva(RVA_US_RENDER_NAV_ITEM).is_some()
        && table.rva(RVA_US_SIDEBAR_ROW_WRAP).is_some()
        && table.rva(RVA_US_ITEM_CLICK).is_some()
        && (table.rva(RVA_US_CONTENT).is_some() || table.rva(RVA_US_PANE_DISPATCH).is_some())
    {
        caps |= SunriseCaps::SETTINGS_PAGE;
    }
    if caps.contains(SunriseCaps::ELEMENT_ID_STACK) && caps.contains(SunriseCaps::TAFFY_LAYOUT) {
        caps |= SunriseCaps::MESSAGE_SLOTS | SunriseCaps::SHELL_SLOTS;
    }
    caps |= SunriseCaps::WEB_STUDIO;

    if table.rva(RVA_TEXT_STYLE_DEBUG_FMT).is_some()
        && table.style_map.validate_text_bounds()
        && !table.style_map.text_fields.is_empty()
    {
        caps |= SunriseCaps::GPUI_TEXT_STYLE;
    }
    if table.rva(RVA_MANA_PALETTE_GET_TOKEN).is_some()
        && table.offset(OFF_MANA_PALETTE_SIZE).is_some_and(|s| (2048..=8192).contains(&s))
    {
        caps |= SunriseCaps::MANA_PALETTE_TOKENS;
    }
    if table.rva(RVA_ANY_ELEMENT_DROP).is_some() {
        caps |= SunriseCaps::ANY_ELEMENT_DROP;
    }
    if table.rva(RVA_WINDOW_REFRESH).is_some()
        && table.rva(RVA_WINDOW_NOTIFY_NEXT_FRAME).is_some()
        && table.offset(OFF_WINDOW_INVALIDATOR).is_some()
        && table.offset(OFF_INVALIDATOR_DIRTY).is_some()
        && table.offset(OFF_WINDOW_VIEW_STACK_LEN).is_some()
        && table.offset(OFF_APP_WINDOWS).is_some()
    {
        caps |= SunriseCaps::INVALIDATOR_PACING;
    }
    if table.rva(RVA_MANA_SWITCH).is_some()
        && table.offset(OFF_MANA_SWITCH_DESC_SIZE) == Some(48)
    {
        caps |= SunriseCaps::MANA_SWITCH;
    }
    if table.rva(RVA_MANA_CHECKBOX).is_some()
        && table.offset(OFF_MANA_CHECKBOX_DESC_SIZE) == Some(48)
    {
        caps |= SunriseCaps::MANA_CHECKBOX;
    }
    if table.rva(RVA_MANA_RADIO).is_some()
        && table.offset(OFF_MANA_RADIO_DESC_SIZE) == Some(88)
    {
        caps |= SunriseCaps::MANA_RADIO;
    }
    if table.rva(RVA_LEY_PROGRESS_BAR).is_some()
        && table.offset(OFF_LEY_PROGRESS_BAR_DESC_SIZE) == Some(192)
    {
        caps |= SunriseCaps::LEY_PROGRESS_BAR;
    }
    if table.rva(RVA_LEY_SPINNER).is_some()
        && table.offset(OFF_LEY_SPINNER_DESC_SIZE) == Some(144)
    {
        caps |= SunriseCaps::LEY_SPINNER;
    }
    if table.rva(RVA_DIV_SET_TOOLTIP).is_some()
        && table.offset(OFF_TOOLTIP_OPTIONS_SIZE) == Some(264)
    {
        caps |= SunriseCaps::LEY_TOOLTIP;
    }
    if table.rva(RVA_MANA_ICON).is_some() || table.rva(RVA_MANA_ICON_INTO_ANY).is_some() {
        caps |= SunriseCaps::MANA_ICON;
    }
    if [
        RVA_CHAT_SUBMIT,
        RVA_CHAT_PLAN,
        RVA_CHAT_PLAN_DROP,
        RVA_CHAT_ENTER,
        RVA_APP_ENTITY,
        RVA_APP_FINISH_UPDATE,
        RVA_APP_BORROW_DROP,
    ]
    .iter()
    .all(|key| table.rva(key).is_some())
        && [
            OFF_APP_ENTITIES,
            OFF_CHAT_BOX,
            OFF_CHAT_BOX_TEXT,
            OFF_CHAT_ENTER_PICKS,
            OFF_CHAT_LIST_ROW,
        ]
        .iter()
        .all(|key| table.offset(key).is_some())
        && table.offset(OFF_APP_PENDING_UPDATES).is_some()
        && caps.contains(SunriseCaps::INVALIDATOR_PACING)
    {
        caps |= SunriseCaps::CHAT_COMMANDS;
        if table.rva(RVA_COMMAND_LIST).is_some() {
            caps |= SunriseCaps::COMMAND_LIST;
        }
    }
    if [
        RVA_WINDOW_DISPATCH_ACTION,
        RVA_EDIT_LAST_ACTION,
        RVA_CHAT_EDIT_LAST,
        RVA_LAYER_OPEN,
        RVA_MESSAGE_ACTION,
        RVA_REPLY_CANCEL,
        RVA_CHAT_IN_SLOT,
        RVA_ESCAPE_CHANNELS,
        RVA_ESCAPE_CHANNELS_ACTION,
        RVA_REPLY_JUMP,
        RVA_SCROLL_TO_MESSAGE,
        RVA_WORKSPACE_CHATS,
    ]
    .iter()
    .all(|key| table.rva(key).is_some())
        && [
            OFF_APP_PENDING_UPDATES,
            OFF_CHAT_FOCUS_MESSAGE,
            OFF_CHAT_ITEMS,
            OFF_ITEM_LIST,
            OFF_ITEM_ID,
            OFF_ITEM_MESSAGE,
            OFF_CHAT_STATE,
            OFF_CHAT_STATE_REPLY,
            OFF_MESSAGE_TYPE,
            OFF_MESSAGE_FLAGS,
        ]
        .iter()
        .all(|key| table.offset(key).is_some())
        && caps.contains(SunriseCaps::INVALIDATOR_PACING)
    {
        caps |= SunriseCaps::CHAT_REPLY;
    }
    if table.rva(sunrise_abi::RVA_MESSAGE_FROM_JSON).is_some() {
        caps |= SunriseCaps::LOADED_MESSAGES;
    }
    if [RVA_EDIT_SAVE, RVA_EDIT_PLAN, RVA_EDIT_HAS_BLANK]
        .iter()
        .all(|key| table.rva(key).is_some())
        && table.offset(OFF_CHAT_STATE_EDIT).is_some()
        && caps.contains(SunriseCaps::CHAT_COMMANDS)
    {
        caps |= SunriseCaps::CHAT_EDITS;
    }
    if table.rva(RVA_TITLE_BAR).is_some() && caps.contains(SunriseCaps::NATIVE_DIV_SPLICE) {
        caps |= SunriseCaps::TITLE_BAR_UPDATE;
    }
    caps |= account_actions::resolved_caps(table, caps);
    if table.rva(sunrise_abi::RVA_GATEWAY_READY).is_some()
        && caps.contains(SunriseCaps::GATEWAY_DISPATCH)
    {
        caps |= SunriseCaps::GATEWAY_LOGIN;
    }
    caps |= read_all::resolved_caps(table, caps);
    if resolves_node_render(table) && caps.contains(SunriseCaps::NATIVE_DIV_SPLICE) {
        caps |= SunriseCaps::NODE_RENDER;
    }
    caps |= voice_volume::resolved_caps(table, caps);
    caps
}

#[inline]
fn bloom_hash(val: u32) -> usize {
    let mixed = val.wrapping_mul(0x9E37_79B1);
    ((mixed ^ (mixed >> 16)) as usize) & BLOOM_MASK
}

#[inline]
fn bloom_insert(bloom: &mut [u64; BLOOM_WORDS], val: u32) {
    let h = bloom_hash(val);
    bloom[h >> 6] |= 1u64 << (h & 63);
}

#[inline]
fn bloom_contains(bloom: &[u64; BLOOM_WORDS], val: u32) -> bool {
    let h = bloom_hash(val);
    (bloom[h >> 6] & (1u64 << (h & 63))) != 0
}

static RDATA_ANCHOR_SCAN_PASSES: AtomicUsize = AtomicUsize::new(0);
static TEXT_XREF_SCAN_PASSES: AtomicUsize = AtomicUsize::new(0);
static PDATA_SWEEP_PASSES: AtomicUsize = AtomicUsize::new(0);
static LAST_STAGE34_TEXT_SCANS: AtomicUsize = AtomicUsize::new(0);
static LAST_STAGE34_RDATA_SCANS: AtomicUsize = AtomicUsize::new(0);

pub(crate) struct SectionIndex<'a> {
    pub(crate) relocs: &'a RdataRelocIndex,
    pub(crate) rdata: &'a RdataAnchorIndex,
    pub(crate) text: &'a TextXrefIndex,
}

#[derive(Debug, Default)]
pub(crate) struct RdataAnchorIndex {
    anchors: FxHashMap<&'static [u8], Vec<u32>>,
    picture_tables: Vec<u32>,
}

impl RdataAnchorIndex {
    pub(crate) fn rvas(&self, needle: &[u8]) -> &[u32] {
        self.anchors.get(needle).map_or(&[], Vec::as_slice)
    }

    pub(crate) fn picture_tables(&self) -> &[u32] {
        &self.picture_tables
    }

    pub(crate) fn functions_with(
        &self,
        pe: &PeImage,
        xref_index: &TextXrefIndex,
        needle: &[u8],
    ) -> FxHashSet<u32> {
        lea_sites(xref_index, self.rvas(needle).iter().copied())
            .into_iter()
            .filter_map(|(site, _)| Some(pe.find_function(site)?.begin_rva))
            .collect()
    }

    pub(crate) fn functions_with_texts<const N: usize>(
        &self,
        pe: &PeImage,
        xref_index: &TextXrefIndex,
        needles: [&[u8]; N],
    ) -> [FxHashSet<u32>; N] {
        let mut places: FxHashMap<u32, Vec<usize>> = FxHashMap::default();
        for (which, needle) in needles.iter().enumerate() {
            for &rva in self.rvas(needle) {
                places.entry(rva).or_default().push(which);
            }
        }
        let mut functions = [(); N].map(|_| FxHashSet::default());
        for (site, target) in lea_sites(xref_index, places.keys().copied()) {
            if let Some(f) = pe.find_function(site) {
                if let Some(indices) = places.get(&target) {
                    for &which in indices {
                        functions[which].insert(f.begin_rva);
                    }
                }
            }
        }
        functions
    }
}

fn all_static_rdata_anchors() -> Vec<&'static [u8]> {
    let mut anchors: Vec<&'static [u8]> = Vec::new();
    let mut seen: FxHashSet<&'static [u8]> = FxHashSet::default();
    let mut push = |needle: &'static [u8]| {
        if !needle.is_empty() && seen.insert(needle) {
            anchors.push(needle);
        }
    };
    for &s in STR_ANCHORS {
        push(s);
    }
    for &s in crate::account_actions::RDATA_ANCHORS {
        push(s);
    }
    for &s in crate::share_activity::RDATA_ANCHORS {
        push(s);
    }
    for &s in crate::cached_servers::RDATA_ANCHORS {
        push(s);
    }
    for &s in crate::chat_commands::RDATA_ANCHORS {
        push(s);
    }
    for &s in crate::chat_reply::RDATA_ANCHORS {
        push(s);
    }
    for &s in crate::expressions::RDATA_ANCHORS {
        push(s);
    }
    for &s in crate::gateway_login::RDATA_ANCHORS {
        push(s);
    }
    for &s in crate::image_element::RDATA_ANCHORS {
        push(s);
    }
    for &s in crate::loaded_messages::RDATA_ANCHORS {
        push(s);
    }
    for &s in crate::menu_translate::RDATA_ANCHORS {
        push(s);
    }
    for s in crate::node_render::rdata_anchors() {
        push(s);
    }
    for &s in crate::read_all::RDATA_ANCHORS {
        push(s);
    }
    for &s in crate::scale_fade::RDATA_ANCHORS {
        push(s);
    }
    for &s in crate::sidebar::RDATA_ANCHORS {
        push(s);
    }
    for &s in crate::voice_volume::RDATA_ANCHORS {
        push(s);
    }
    anchors
}

fn harvest_rdata_anchors(pe: &PeImage) -> RdataAnchorIndex {
    RDATA_ANCHOR_SCAN_PASSES.fetch_add(1, Ordering::Relaxed);
    let anchors = all_static_rdata_anchors();
    let rdata = pe.rdata_bytes();
    let rdata_va = pe.rdata.virtual_address;
    if rdata.is_empty() {
        return RdataAnchorIndex::default();
    }

    const RDATA_CHUNK_SIZE: usize = 256 * 1024;
    let finders: Vec<memmem::Finder<'static>> =
        anchors.iter().map(|&n| memmem::Finder::new(n)).collect();
    let num_chunks = rdata.len().div_ceil(RDATA_CHUNK_SIZE);

    let partials: Vec<(Vec<(usize, u32)>, Vec<u32>)> = (0..num_chunks)
        .into_par_iter()
        .map(|cidx| {
            let start = cidx * RDATA_CHUNK_SIZE;
            let valid_end = (start + RDATA_CHUNK_SIZE).min(rdata.len());
            let valid_limit = valid_end - start;
            let mut local_hits = Vec::new();
            for (idx, (&needle, finder)) in anchors.iter().zip(&finders).enumerate() {
                let end = (valid_end + needle.len().saturating_sub(1)).min(rdata.len());
                for rel in finder.find_iter(&rdata[start..end]) {
                    if rel < valid_limit {
                        local_hits.push((idx, rdata_va + (start + rel) as u32));
                    }
                }
            }
            let mut local_tables = Vec::new();
            crate::avatars::picture_tables_in_rdata_range(
                pe,
                rdata,
                start,
                valid_end,
                &mut local_tables,
            );
            (local_hits, local_tables)
        })
        .collect();

    let mut per_anchor: Vec<Vec<u32>> = vec![Vec::new(); anchors.len()];
    let mut picture_tables = Vec::new();
    for (hits, tables) in partials {
        for (idx, rva) in hits {
            per_anchor[idx].push(rva);
        }
        picture_tables.extend_from_slice(&tables);
    }
    picture_tables.sort_unstable();
    picture_tables.dedup();

    let mut map: FxHashMap<&'static [u8], Vec<u32>> =
        FxHashMap::with_capacity_and_hasher(anchors.len(), Default::default());
    for (needle, mut rvas) in anchors.into_iter().zip(per_anchor) {
        if !rvas.is_empty() {
            rvas.sort_unstable();
            rvas.dedup();
            map.insert(needle, rvas);
        }
    }

    RdataAnchorIndex {
        anchors: map,
        picture_tables,
    }
}

#[derive(Debug, Default)]
struct TextPatternIndex {
    mana_icon_into_any_sites: Vec<u32>,
    app_finish_update_sites: Vec<u32>,
    app_borrow_drop_sites: Vec<u32>,
    account_id_sites: Vec<u32>,
    zoom_sites: Vec<u32>,
    chosen_copy_link_sites: Vec<u32>,
    box_emoji_sites: Vec<u32>,
    send_in_threads_sites: Vec<u32>,
    remove_message_sites: Vec<u32>,
    /// Sorted by `(enum_number, site_rva)`.
    voice_enum_sites: Vec<(u16, u32)>,
    movsd_curve_sites: Vec<u32>,
    movsd_inv_curve_sites: Vec<u32>,
    /// `(target_rva_in_rdata, site_rva)`
    pcmpeqb_rdata_sites: Vec<(u32, u32)>,
    /// `(target_rva_in_rdata, site_rva)`
    movups_rdata_sites: Vec<(u32, u32)>,
    window_content_mask_offs: Vec<usize>,
    scroll_clamp_hits: Vec<(usize, usize)>,
    /// Sorted by `(disp32, site_rva)` for `cmp byte [reg+disp32], 1`.
    cmp_byte_disp32_1: Vec<(u32, u32)>,
    /// Sorted by `(disp32, site_rva)` for `cmp byte [reg+disp32], 66`.
    cmp_byte_disp32_66: Vec<(u32, u32)>,
    /// Sorted by `(disp32, site_rva)` for `mov byte [reg+..], 1; lea r64, [reg+disp32]`.
    apply_lea_sites: Vec<(u32, u32)>,
    /// Sorted by `(loaded_disp32, site_rva)` for `cmp qword [reg+..], -1; jne; movzx/cmp [reg+loaded]`.
    session_check_sites: Vec<(u32, u32)>,
    chat_scroll_sites: Vec<u32>,
    layer_open_sites: Vec<u32>,
}

#[derive(Debug, Default)]
pub(crate) struct TextXrefIndex {
    /// Sorted by `(target_rva, site_rva)` and deduplicated.
    leas: Vec<(u32, u32)>,
    /// Sorted by `(target_rva, site_rva)` and deduplicated.
    calls: Vec<(u32, u32)>,
    patterns: TextPatternIndex,
}

impl TextXrefIndex {
    #[inline]
    fn range_for(entries: &[(u32, u32)], target_rva: u32) -> &[(u32, u32)] {
        let start = entries.partition_point(|&(t, _)| t < target_rva);
        if start == entries.len() || entries[start].0 != target_rva {
            return &[];
        }
        let rest = &entries[start..];
        let len = rest.partition_point(|&(t, _)| t == target_rva);
        &rest[..len]
    }

    #[inline]
    fn range_for_u16(entries: &[(u16, u32)], key: u16) -> &[(u16, u32)] {
        let start = entries.partition_point(|&(k, _)| k < key);
        if start == entries.len() || entries[start].0 != key {
            return &[];
        }
        let rest = &entries[start..];
        let len = rest.partition_point(|&(k, _)| k == key);
        &rest[..len]
    }

    pub(crate) fn mana_icon_into_any_sites(&self) -> &[u32] {
        &self.patterns.mana_icon_into_any_sites
    }

    pub(crate) fn app_finish_update_sites(&self) -> &[u32] {
        &self.patterns.app_finish_update_sites
    }

    pub(crate) fn app_borrow_drop_sites(&self) -> &[u32] {
        &self.patterns.app_borrow_drop_sites
    }

    pub(crate) fn account_id_sites(&self) -> &[u32] {
        &self.patterns.account_id_sites
    }

    pub(crate) fn zoom_sites(&self) -> &[u32] {
        &self.patterns.zoom_sites
    }

    pub(crate) fn chosen_copy_link_sites(&self) -> &[u32] {
        &self.patterns.chosen_copy_link_sites
    }

    pub(crate) fn box_emoji_sites(&self) -> &[u32] {
        &self.patterns.box_emoji_sites
    }

    pub(crate) fn send_in_threads_sites(&self) -> &[u32] {
        &self.patterns.send_in_threads_sites
    }

    pub(crate) fn remove_message_sites(&self) -> &[u32] {
        &self.patterns.remove_message_sites
    }

    pub(crate) fn voice_enum_sites(&self, number: u64) -> Vec<u32> {
        let Ok(key) = u16::try_from(number) else {
            return Vec::new();
        };
        Self::range_for_u16(&self.patterns.voice_enum_sites, key)
            .iter()
            .map(|&(_, site)| site)
            .collect()
    }

    pub(crate) fn movsd_curve_sites(&self) -> &[u32] {
        &self.patterns.movsd_curve_sites
    }

    pub(crate) fn movsd_inv_curve_sites(&self) -> &[u32] {
        &self.patterns.movsd_inv_curve_sites
    }

    pub(crate) fn pcmpeqb_sites_matching(&self, pe: &PeImage, wanted: &[u8]) -> Vec<u32> {
        self.patterns
            .pcmpeqb_rdata_sites
            .iter()
            .filter_map(|&(target, site)| {
                (pe.slice_rva(target, wanted.len()) == Some(wanted)).then_some(site)
            })
            .collect()
    }

    pub(crate) fn movups_sites_matching(&self, pe: &PeImage, wanted: &[u8]) -> Vec<u32> {
        self.patterns
            .movups_rdata_sites
            .iter()
            .filter_map(|&(target, site)| {
                (pe.slice_rva(target, wanted.len()) == Some(wanted)).then_some(site)
            })
            .collect()
    }

    pub(crate) fn window_content_mask_offs(&self) -> &[usize] {
        &self.patterns.window_content_mask_offs
    }

    pub(crate) fn scroll_clamp_hits(&self) -> &[(usize, usize)] {
        &self.patterns.scroll_clamp_hits
    }

    pub(crate) fn cmp_byte_disp32_1_sites(&self, disp: u32) -> Vec<u32> {
        Self::range_for(&self.patterns.cmp_byte_disp32_1, disp)
            .iter()
            .map(|&(_, site)| site)
            .collect()
    }

    pub(crate) fn cmp_byte_disp32_66_sites(&self, disp: u32) -> Vec<u32> {
        Self::range_for(&self.patterns.cmp_byte_disp32_66, disp)
            .iter()
            .map(|&(_, site)| site)
            .collect()
    }

    pub(crate) fn apply_lea_sites(&self, disp: u32) -> Vec<u32> {
        Self::range_for(&self.patterns.apply_lea_sites, disp)
            .iter()
            .map(|&(_, site)| site)
            .collect()
    }

    pub(crate) fn session_check_sites(&self, loaded_disp: u32) -> Vec<u32> {
        Self::range_for(&self.patterns.session_check_sites, loaded_disp)
            .iter()
            .map(|&(_, site)| site)
            .collect()
    }

    pub(crate) fn chat_scroll_sites(&self) -> &[u32] {
        &self.patterns.chat_scroll_sites
    }

    pub(crate) fn layer_open_sites(&self) -> &[u32] {
        &self.patterns.layer_open_sites
    }

    pub(crate) fn lea_sites_for_target(&self, target_rva: u32) -> Vec<u32> {
        Self::range_for(&self.leas, target_rva)
            .iter()
            .map(|&(_, site)| site)
            .collect()
    }

    pub(crate) fn lea_sites_for_targets(
        &self,
        targets: impl IntoIterator<Item = u32>,
    ) -> Vec<(u32, u32)> {
        let mut unique: Vec<u32> = targets.into_iter().collect();
        unique.sort_unstable();
        unique.dedup();
        let mut out = Vec::new();
        for target in unique {
            for &(_, site) in Self::range_for(&self.leas, target) {
                out.push((site, target));
            }
        }
        out.sort_unstable_by_key(|&(site, target)| (site, target));
        out
    }

    pub(crate) fn direct_callers_batch(
        &self,
        pe: &PeImage,
        targets: &[u32],
    ) -> FxHashMap<u32, Vec<u32>> {
        let mut result: FxHashMap<u32, Vec<u32>> = FxHashMap::default();
        if targets.is_empty() {
            return result;
        }
        let mut unique: Vec<u32> = targets.to_vec();
        unique.sort_unstable();
        unique.dedup();

        for target in unique {
            let hits = Self::range_for(&self.calls, target);
            if hits.is_empty() {
                continue;
            }
            let mut callers = Vec::new();
            for &(_, site) in hits {
                if let Some(f) = pe.find_function(site) {
                    callers.push(f.begin_rva);
                }
            }
            if !callers.is_empty() {
                callers.sort_unstable();
                callers.dedup();
                result.insert(target, callers);
            }
        }
        result
    }
}

#[inline]
fn in_valid_section(rva: u32, min_va: u32, max_va: u32, ranges: &[(u32, u32)]) -> bool {
    if rva < min_va || rva >= max_va {
        return false;
    }
    ranges.iter().any(|&(start, end)| rva >= start && rva < end)
}

fn match_session_check_at(text: &[u8], text_va: u32, abs_pos: usize) -> Option<u32> {
    if abs_pos == 0 || !matches!(text[abs_pos - 1], 0x48..=0x4F) {
        return None;
    }
    let modrm = *text.get(abs_pos + 1)?;
    if (modrm >> 3) & 7 != 7 {
        return None;
    }
    let m = modrm >> 6;
    if m == 3 {
        return None;
    }
    let rm = modrm & 7;
    let mut off = abs_pos + 2;
    if rm == 4 {
        off += 1; // SIB byte
    }
    match m {
        0 if rm == 5 => off += 4,
        0 => {}
        1 => off += 1,
        2 => off += 4,
        _ => return None,
    }
    if *text.get(off)? != 0xFF {
        return None;
    }
    let jump_pos = off + 1;
    let after_jump = match text.get(jump_pos..jump_pos + 2) {
        Some([0x75, _]) => jump_pos + 2,
        Some([0x0F, 0x85]) => jump_pos + 6,
        _ => return None,
    };
    let tail = text.get(after_jump..(after_jump + 15).min(text.len()))?;
    let mut dec = Decoder::with_ip(64, tail, u64::from(text_va + after_jump as u32), DecoderOptions::NONE);
    let instr = dec.decode();
    if matches!(instr.mnemonic(), Mnemonic::Movzx | Mnemonic::Cmp)
        && (0..instr.op_count()).any(|i| instr.op_kind(i) == OpKind::Memory)
    {
        u32::try_from(instr.memory_displacement64()).ok()
    } else {
        None
    }
}

fn match_layer_open_call_at(text: &[u8], text_va: u32, abs_pos: usize) -> bool {
    let mut after = abs_pos + 5;
    while text.get(after) == Some(&0x90) {
        after += 1;
    }
    if text.get(after..after + 2) != Some(&[0x84, 0xC0]) {
        return false;
    }
    let jne_pos = after + 2;
    let leave_rva = match text.get(jne_pos..jne_pos + 6) {
        Some([0x75, rel, ..]) => {
            (text_va + jne_pos as u32 + 2).wrapping_add_signed(i32::from(*rel as i8))
        }
        Some([0x0F, 0x85, a, b, c, d]) => {
            (text_va + jne_pos as u32 + 6).wrapping_add_signed(i32::from_le_bytes([*a, *b, *c, *d]))
        }
        _ => match text.get(jne_pos..jne_pos + 2) {
            Some([0x75, rel]) => {
                (text_va + jne_pos as u32 + 2).wrapping_add_signed(i32::from(*rel as i8))
            }
            _ => return false,
        },
    };
    let look_start = abs_pos.saturating_sub(64);
    for p in look_start..abs_pos {
        if text[p] == 0x75 && p >= 2 && text[p - 2] == 0x84 && (text[p - 1] & 0xC0) == 0xC0 {
            if let Some(&rel) = text.get(p + 1) {
                let target = (text_va + p as u32 + 2).wrapping_add_signed(i32::from(rel as i8));
                if target == leave_rva {
                    return true;
                }
            }
        } else if text[p] == 0x0F
            && text.get(p + 1) == Some(&0x85)
            && p >= 2
            && text[p - 2] == 0x84
            && (text[p - 1] & 0xC0) == 0xC0
        {
            if let Some(disp) = text.get(p + 2..p + 6) {
                let target = (text_va + p as u32 + 6)
                    .wrapping_add_signed(i32::from_le_bytes(disp.try_into().unwrap()));
                if target == leave_rva {
                    return true;
                }
            }
        }
    }
    false
}

fn harvest_text_xrefs(
    pe: &PeImage,
    target_rdata: &FxHashMap<u32, Vec<u16>>,
    bloom: &[u64; BLOOM_WORDS],
) -> (FxHashMap<u16, Vec<RdataXref>>, TextXrefIndex) {
    TEXT_XREF_SCAN_PASSES.fetch_add(1, Ordering::Relaxed);

    const MANA_ICON_PAT: &[u8] = &[0x49, 0xBB, 0x28, 0x00, 0x00, 0x00, 0x10, 0x14, 0x04, 0x00];
    const APP_FINISH_PAT: &[u8] = &[
        0x56, 0x48, 0x83, 0xEC, 0x20, 0x48, 0x89, 0xCE, 0x48, 0x8B, 0x81,
    ];
    const APP_BORROW_PAT: &[u8] = &[
        0x55, 0x48, 0x83, 0xEC, 0x30, 0x48, 0x8D, 0x6C, 0x24, 0x30, 0x48, 0xC7, 0x45, 0xF8, 0xFE,
        0xFF, 0xFF, 0xFF, 0x48, 0x89, 0x4D, 0xF0, 0xE8,
    ];
    const ACCOUNT_ID_PAT: &[u8] = &[0x56, 0x48, 0x83, 0xEC, 0x20, 0x48, 0x8B, 0x71];
    const ZOOM_PAT: &[u8] = &[0x0F, 0xB6, 0xC1, 0xF3, 0x0F, 0x2A, 0xC0, 0x8B, 0x05];
    const CHOSEN_COPY_PAT: &[u8] = b"copy-ima";
    const BOX_EMOJI_PAT: &[u8] = &[
        0x4C, 0x89, 0x00, 0x48, 0x89, 0x48, 0x08, 0x48, 0x89, 0x50, 0x10, 0xC6, 0x80,
    ];
    const SEND_IN_THREADS_PAT: [u8; 8] = 0x40_0000_0800u64.to_le_bytes();
    const ENUM_NICHE_SUFFIX: &[u8] = &[0, 0, 0, 0, 0, 0x80];
    const PCMPEQB_PAT: &[u8] = &[0x66, 0x0F, 0x74, 0x05];
    const MOVUPS_PAT: &[u8] = &[0x0F, 0x10, 0x05];
    const MOVSD_XMM1_PAT: &[u8] = &[0xF2, 0x0F, 0x10, 0x0D];

    let f_mana_icon = memmem::Finder::new(MANA_ICON_PAT);
    let f_app_finish = memmem::Finder::new(APP_FINISH_PAT);
    let f_app_borrow = memmem::Finder::new(APP_BORROW_PAT);
    let f_account_id = memmem::Finder::new(ACCOUNT_ID_PAT);
    let f_zoom = memmem::Finder::new(ZOOM_PAT);
    let f_chosen_copy = memmem::Finder::new(CHOSEN_COPY_PAT);
    let f_box_emoji = memmem::Finder::new(BOX_EMOJI_PAT);
    let f_send_threads = memmem::Finder::new(&SEND_IN_THREADS_PAT);
    let f_enum_suffix = memmem::Finder::new(ENUM_NICHE_SUFFIX);
    let f_pcmpeqb = memmem::Finder::new(PCMPEQB_PAT);
    let f_movups = memmem::Finder::new(MOVUPS_PAT);
    let f_movsd_xmm1 = memmem::Finder::new(MOVSD_XMM1_PAT);

    let curve_bytes = crate::voice_volume::CURVE.to_le_bytes();
    let inv_curve_bytes = (1.0 / crate::voice_volume::CURVE).to_le_bytes();

    let text = pe.text_bytes();
    let text_va = pe.text.virtual_address;
    let rdata_start = pe.rdata.virtual_address;
    let rdata_end = rdata_start.saturating_add(pe.rdata.virtual_size);
    let section_ranges: Vec<(u32, u32)> = pe
        .sections
        .iter()
        .map(|s| {
            let start = s.virtual_address;
            let end = start.saturating_add(s.virtual_size.max(s.raw_size));
            (start, end)
        })
        .collect();
    let min_sec_va = section_ranges.iter().map(|&(s, _)| s).min().unwrap_or(0);
    let max_sec_va = section_ranges.iter().map(|&(_, e)| e).max().unwrap_or(0);

    let chunk_size = 4 * 1024 * 1024;
    let num_chunks = text.len().div_ceil(chunk_size);

    let partials: Vec<(Vec<RdataXref>, Vec<(u32, u32)>, Vec<(u32, u32)>, TextPatternIndex)> = (0..num_chunks)
        .into_par_iter()
        .map(|cidx| {
            let start = cidx * chunk_size;
            let valid_end = (start + chunk_size).min(text.len());
            let valid_limit = valid_end - start;
            let end = (valid_end + 16).min(text.len());
            let slice = &text[start..end];
            let mut local_xrefs = Vec::new();
            let mut local_leas = Vec::with_capacity(valid_limit / 256);
            let mut local_calls = Vec::with_capacity(valid_limit / 128);
            let mut pat = TextPatternIndex::default();

            for pos in memchr::memchr2_iter(0x8D, 0xE8, slice) {
                if pos >= valid_limit {
                    break;
                }
                let abs_pos = start + pos;
                if slice[pos] == 0x8D {
                    if abs_pos == 0 || abs_pos + 6 > text.len() {
                        continue;
                    }
                    let rex = text[abs_pos - 1];
                    if (0x48..=0x4F).contains(&rex)
                        && abs_pos >= 2
                        && text[abs_pos - 2] == 0x01
                    {
                        let disp = u32::from_le_bytes([
                            text[abs_pos + 2],
                            text[abs_pos + 3],
                            text[abs_pos + 4],
                            text[abs_pos + 5],
                        ]);
                        pat.apply_lea_sites
                            .push((disp, text_va + (abs_pos + 2) as u32));
                    }
                    if rex != 0x48 && rex != 0x4C {
                        continue;
                    }
                    if (text[abs_pos + 1] & 0xC7) != 0x05 {
                        continue;
                    }
                    let disp = i32::from_le_bytes([
                        text[abs_pos + 2],
                        text[abs_pos + 3],
                        text[abs_pos + 4],
                        text[abs_pos + 5],
                    ]);
                    let site_rva = text_va + (abs_pos - 1) as u32;
                    let target_rva = (site_rva + 7).wrapping_add(disp as u32);
                    if in_valid_section(target_rva, min_sec_va, max_sec_va, &section_ranges) {
                        local_leas.push((target_rva, site_rva));
                    }
                    if target_rva < rdata_start || target_rva >= rdata_end {
                        continue;
                    }
                    if !bloom_contains(bloom, target_rva) {
                        continue;
                    }
                    if let Some(tags) = target_rdata.get(&target_rva) {
                        let fat_len = extract_adjacent_fat_len(text, abs_pos + 6);
                        for &tag in tags {
                            local_xrefs.push(RdataXref {
                                site_rva,
                                tag,
                                fat_len,
                            });
                        }
                    }
                } else {
                    if abs_pos + 5 > text.len() {
                        continue;
                    }
                    let disp = i32::from_le_bytes([
                        text[abs_pos + 1],
                        text[abs_pos + 2],
                        text[abs_pos + 3],
                        text[abs_pos + 4],
                    ]);
                    let site_rva = text_va + abs_pos as u32;
                    let target_rva = (site_rva + 5).wrapping_add(disp as u32);
                    if in_valid_section(target_rva, min_sec_va, max_sec_va, &section_ranges) {
                        local_calls.push((target_rva, site_rva));
                    }
                    if match_layer_open_call_at(text, text_va, abs_pos) {
                        pat.layer_open_sites.push(site_rva);
                    }
                }
            }

            // Single-byte opcode scan for 0xC1 (content mask), 0x83 (scroll clamp, chat scroll, session), 0x80 (cmp byte disp32).
            for pos in memchr::memchr3_iter(0xC1, 0x83, 0x80, &text[start..valid_end]) {
                let abs_pos = start + pos;
                match text[abs_pos] {
                    0xC1 => {
                        if let Some(len_off) = match_window_content_mask_at(text, abs_pos) {
                            pat.window_content_mask_offs.push(len_off);
                        }
                    }
                    0x83 => {
                        if let Some(hit) = match_scroll_clamp_at(text, abs_pos) {
                            pat.scroll_clamp_hits.push(hit);
                        }
                        if let Some(&modrm) = text.get(abs_pos + 1) {
                            if (0x38..=0x3F).contains(&modrm) {
                                let is_cmp_zero_1 = if modrm == 0x3C {
                                    text.get(abs_pos + 2..abs_pos + 4) == Some(&[0x24, 0x01])
                                } else {
                                    text.get(abs_pos + 2) == Some(&0x01)
                                };
                                if is_cmp_zero_1
                                    && text[abs_pos.saturating_sub(12)..abs_pos].contains(&0x01)
                                {
                                    pat.chat_scroll_sites.push(text_va + abs_pos as u32);
                                }
                            }
                        }
                        if let Some(loaded_disp) = match_session_check_at(text, text_va, abs_pos) {
                            pat.session_check_sites
                                .push((loaded_disp, text_va + abs_pos as u32));
                        }
                    }
                    0x80 => {
                        if abs_pos + 7 <= text.len() && (0xB8..=0xBF).contains(&text[abs_pos + 1]) {
                            let imm = text[abs_pos + 6];
                            if imm == 1 || imm == 66 {
                                let disp = u32::from_le_bytes([
                                    text[abs_pos + 2],
                                    text[abs_pos + 3],
                                    text[abs_pos + 4],
                                    text[abs_pos + 5],
                                ]);
                                let site = text_va + (abs_pos + 2) as u32;
                                if imm == 1 {
                                    pat.cmp_byte_disp32_1.push((disp, site));
                                } else {
                                    pat.cmp_byte_disp32_66.push((disp, site));
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }

            // Boundary-safe fixed multi-byte pattern scans over the current 4 MiB chunk.
            let scan_pat = |finder: &memmem::Finder<'_>, pat_len: usize, out: &mut Vec<u32>| {
                let pend = (valid_end + pat_len.saturating_sub(1)).min(text.len());
                for rel in finder.find_iter(&text[start..pend]) {
                    if rel < valid_limit {
                        out.push(text_va + (start + rel) as u32);
                    }
                }
            };

            scan_pat(&f_mana_icon, MANA_ICON_PAT.len(), &mut pat.mana_icon_into_any_sites);
            scan_pat(&f_app_finish, APP_FINISH_PAT.len(), &mut pat.app_finish_update_sites);
            scan_pat(&f_app_borrow, APP_BORROW_PAT.len(), &mut pat.app_borrow_drop_sites);
            scan_pat(&f_account_id, ACCOUNT_ID_PAT.len(), &mut pat.account_id_sites);
            scan_pat(&f_zoom, ZOOM_PAT.len(), &mut pat.zoom_sites);
            scan_pat(&f_chosen_copy, CHOSEN_COPY_PAT.len(), &mut pat.chosen_copy_link_sites);
            scan_pat(&f_box_emoji, BOX_EMOJI_PAT.len(), &mut pat.box_emoji_sites);
            scan_pat(&f_send_threads, SEND_IN_THREADS_PAT.len(), &mut pat.send_in_threads_sites);

            {
                let pend = (valid_end + ENUM_NICHE_SUFFIX.len() - 1).min(text.len());
                for rel in f_enum_suffix.find_iter(&text[start..pend]) {
                    if rel >= valid_limit {
                        break;
                    }
                    let abs_pos = start + rel;
                    if abs_pos >= 4
                        && text[abs_pos - 1] == 0
                        && (text[abs_pos - 4] & 0xFE) == 0x48
                        && (text[abs_pos - 3] & 0xF8) == 0xB8
                    {
                        pat.remove_message_sites
                            .push(text_va + (abs_pos - 1) as u32);
                    }
                    if abs_pos >= 2 {
                        let num = u16::from_le_bytes([text[abs_pos - 2], text[abs_pos - 1]]);
                        if u64::from(num) < crate::voice_volume::MAX_REQUESTS {
                            pat.voice_enum_sites
                                .push((num, text_va + (abs_pos - 2) as u32));
                        }
                    }
                }
            }

            {
                let pend = (valid_end + PCMPEQB_PAT.len() - 1).min(text.len());
                for rel in f_pcmpeqb.find_iter(&text[start..pend]) {
                    if rel >= valid_limit {
                        break;
                    }
                    let abs_pos = start + rel;
                    if abs_pos + 8 <= text.len() {
                        let site = text_va + abs_pos as u32;
                        let disp = u32::from_le_bytes([
                            text[abs_pos + 4],
                            text[abs_pos + 5],
                            text[abs_pos + 6],
                            text[abs_pos + 7],
                        ]);
                        let target = (site + 8).wrapping_add(disp);
                        if pe.rdata.contains_rva(target) {
                            pat.pcmpeqb_rdata_sites.push((target, site));
                        }
                    }
                }
            }

            {
                let pend = (valid_end + MOVUPS_PAT.len() - 1).min(text.len());
                for rel in f_movups.find_iter(&text[start..pend]) {
                    if rel >= valid_limit {
                        break;
                    }
                    let abs_pos = start + rel;
                    if abs_pos + 7 <= text.len() {
                        let site = text_va + abs_pos as u32;
                        let disp = u32::from_le_bytes([
                            text[abs_pos + 3],
                            text[abs_pos + 4],
                            text[abs_pos + 5],
                            text[abs_pos + 6],
                        ]);
                        let target = (site + 7).wrapping_add(disp);
                        if pe.rdata.contains_rva(target) {
                            pat.movups_rdata_sites.push((target, site));
                        }
                    }
                }
            }

            {
                let pend = (valid_end + MOVSD_XMM1_PAT.len() - 1).min(text.len());
                for rel in f_movsd_xmm1.find_iter(&text[start..pend]) {
                    if rel >= valid_limit {
                        break;
                    }
                    let abs_pos = start + rel;
                    if abs_pos + 8 <= text.len() {
                        let site = text_va + abs_pos as u32;
                        let disp = u32::from_le_bytes([
                            text[abs_pos + 4],
                            text[abs_pos + 5],
                            text[abs_pos + 6],
                            text[abs_pos + 7],
                        ]);
                        let target = (site + 8).wrapping_add(disp);
                        if pe.rdata.contains_rva(target) {
                            if let Some(val) = pe.slice_rva(target, 8) {
                                if val == curve_bytes {
                                    pat.movsd_curve_sites.push(site);
                                } else if val == inv_curve_bytes {
                                    pat.movsd_inv_curve_sites.push(site);
                                }
                            }
                        }
                    }
                }
            }

            (local_xrefs, local_leas, local_calls, pat)
        })
        .collect();

    let total_leas: usize = partials.iter().map(|(_, leas, _, _)| leas.len()).sum();
    let total_calls: usize = partials.iter().map(|(_, _, calls, _)| calls.len()).sum();
    let mut by_tag: FxHashMap<u16, Vec<RdataXref>> = FxHashMap::default();
    let mut leas = Vec::with_capacity(total_leas);
    let mut calls = Vec::with_capacity(total_calls);
    let mut patterns = TextPatternIndex::default();

    for (chunk_xrefs, chunk_leas, chunk_calls, chunk_pat) in partials {
        for xref in chunk_xrefs {
            by_tag.entry(xref.tag).or_default().push(xref);
        }
        leas.extend_from_slice(&chunk_leas);
        calls.extend_from_slice(&chunk_calls);
        patterns
            .mana_icon_into_any_sites
            .extend_from_slice(&chunk_pat.mana_icon_into_any_sites);
        patterns
            .app_finish_update_sites
            .extend_from_slice(&chunk_pat.app_finish_update_sites);
        patterns
            .app_borrow_drop_sites
            .extend_from_slice(&chunk_pat.app_borrow_drop_sites);
        patterns
            .account_id_sites
            .extend_from_slice(&chunk_pat.account_id_sites);
        patterns.zoom_sites.extend_from_slice(&chunk_pat.zoom_sites);
        patterns
            .chosen_copy_link_sites
            .extend_from_slice(&chunk_pat.chosen_copy_link_sites);
        patterns
            .box_emoji_sites
            .extend_from_slice(&chunk_pat.box_emoji_sites);
        patterns
            .send_in_threads_sites
            .extend_from_slice(&chunk_pat.send_in_threads_sites);
        patterns
            .remove_message_sites
            .extend_from_slice(&chunk_pat.remove_message_sites);
        patterns
            .voice_enum_sites
            .extend_from_slice(&chunk_pat.voice_enum_sites);
        patterns
            .movsd_curve_sites
            .extend_from_slice(&chunk_pat.movsd_curve_sites);
        patterns
            .movsd_inv_curve_sites
            .extend_from_slice(&chunk_pat.movsd_inv_curve_sites);
        patterns
            .pcmpeqb_rdata_sites
            .extend_from_slice(&chunk_pat.pcmpeqb_rdata_sites);
        patterns
            .movups_rdata_sites
            .extend_from_slice(&chunk_pat.movups_rdata_sites);
        patterns
            .window_content_mask_offs
            .extend_from_slice(&chunk_pat.window_content_mask_offs);
        patterns
            .scroll_clamp_hits
            .extend_from_slice(&chunk_pat.scroll_clamp_hits);
        patterns
            .cmp_byte_disp32_1
            .extend_from_slice(&chunk_pat.cmp_byte_disp32_1);
        patterns
            .cmp_byte_disp32_66
            .extend_from_slice(&chunk_pat.cmp_byte_disp32_66);
        patterns
            .apply_lea_sites
            .extend_from_slice(&chunk_pat.apply_lea_sites);
        patterns
            .session_check_sites
            .extend_from_slice(&chunk_pat.session_check_sites);
        patterns
            .chat_scroll_sites
            .extend_from_slice(&chunk_pat.chat_scroll_sites);
        patterns
            .layer_open_sites
            .extend_from_slice(&chunk_pat.layer_open_sites);
    }

    rayon::join(
        || {
            leas.par_sort_unstable();
            leas.dedup();
        },
        || {
            calls.par_sort_unstable();
            calls.dedup();
        },
    );
    patterns.voice_enum_sites.sort_unstable();
    patterns.voice_enum_sites.dedup();
    patterns.cmp_byte_disp32_1.sort_unstable();
    patterns.cmp_byte_disp32_1.dedup();
    patterns.cmp_byte_disp32_66.sort_unstable();
    patterns.cmp_byte_disp32_66.dedup();
    patterns.apply_lea_sites.sort_unstable();
    patterns.apply_lea_sites.dedup();
    patterns.session_check_sites.sort_unstable();
    patterns.session_check_sites.dedup();

    (
        by_tag,
        TextXrefIndex {
            leas,
            calls,
            patterns,
        },
    )
}

fn extract_adjacent_fat_len(slice: &[u8], after_lea: usize) -> Option<u32> {
    let win_end = (after_lea + 24).min(slice.len());
    let win = &slice[after_lea..win_end];
    let mut i = 0;
    while i + 5 <= win.len() {
        let b = win[i];
        if (0xB8..=0xBF).contains(&b) {
            let imm = u32::from_le_bytes([win[i + 1], win[i + 2], win[i + 3], win[i + 4]]);
            if imm > 0 && imm <= 512 {
                return Some(imm);
            }
        }
        if b == 0x41 && i + 6 <= win.len() && (0xB8..=0xBF).contains(&win[i + 1]) {
            let imm = u32::from_le_bytes([win[i + 2], win[i + 3], win[i + 4], win[i + 5]]);
            if imm > 0 && imm <= 512 {
                return Some(imm);
            }
        }
        i += 1;
    }
    None
}

fn heavy_hitters_from_index(xref_index: &TextXrefIndex) -> Vec<(u32, u32)> {
    let mut ranked: Vec<(u32, u32)> = Vec::new();
    let calls = &xref_index.calls;
    let mut i = 0;
    while i < calls.len() {
        let target = calls[i].0;
        let start = i;
        while i < calls.len() && calls[i].0 == target {
            i += 1;
        }
        let count = (i - start) as u32;
        if (target & 0xF) == 0 && count >= 20 {
            ranked.push((target, count));
        }
    }
    ranked.sort_unstable_by(|a, b| b.1.cmp(&a.1));
    ranked.truncate(96);
    ranked
}

pub(crate) fn find_direct_callers_batch(
    pe: &PeImage,
    xref_index: &TextXrefIndex,
    targets: &[u32],
) -> FxHashMap<u32, Vec<u32>> {
    xref_index.direct_callers_batch(pe, targets)
}

/// Where `lea reg, [rip+target]` takes the address of something in `.rdata`.
pub(crate) fn rdata_lea_sites(xref_index: &TextXrefIndex, target_rdata_rva: u32) -> Vec<u32> {
    xref_index.lea_sites_for_target(target_rdata_rva)
}

pub(crate) fn lea_sites(
    xref_index: &TextXrefIndex,
    targets: impl IntoIterator<Item = u32>,
) -> Vec<(u32, u32)> {
    xref_index.lea_sites_for_targets(targets)
}

fn find_single_rdata_lea_func(
    pe: &PeImage,
    xref_index: &TextXrefIndex,
    target_rdata_rva: u32,
) -> Option<u32> {
    for site in rdata_lea_sites(xref_index, target_rdata_rva) {
        if let Some(f) = pe.find_function(site) {
            if f.len() <= 256 {
                return Some(f.begin_rva);
            }
        }
    }
    None
}

fn funcs_for_tag(pe: &PeImage, xrefs: &FxHashMap<u16, Vec<RdataXref>>, tag: u16) -> Vec<u32> {
    let Some(list) = xrefs.get(&tag) else {
        return Vec::new();
    };
    let mut set = FxHashSet::default();
    for x in list {
        if let Some(f) = pe.find_function(x.site_rva) {
            set.insert(f.begin_rva);
        }
    }
    let mut v: Vec<u32> = set.into_iter().collect();
    v.sort_unstable();
    v
}

fn funcs_for_whole_text(
    pe: &PeImage,
    xrefs: &FxHashMap<u16, Vec<RdataXref>>,
    tag: u16,
) -> Vec<u32> {
    let len = STR_ANCHORS[(tag - TAG_STR_BASE) as usize].len() as u32;
    let mut functions: Vec<u32> = xrefs
        .get(&tag)
        .into_iter()
        .flatten()
        .filter(|xref| xref.fat_len == Some(len))
        .filter_map(|xref| Some(pe.find_function(xref.site_rva)?.begin_rva))
        .collect();
    functions.sort_unstable();
    functions.dedup();
    functions
}

fn func_tag_counts(pe: &PeImage, xrefs: &FxHashMap<u16, Vec<RdataXref>>, tag: u16) -> FxHashMap<u32, usize> {
    let mut counts = FxHashMap::default();
    if let Some(list) = xrefs.get(&tag) {
        for x in list {
            if let Some(f) = pe.find_function(x.site_rva) {
                *counts.entry(f.begin_rva).or_insert(0) += 1;
            }
        }
    }
    counts
}

fn intersect_funcs(a: &[u32], b: &[u32]) -> Vec<u32> {
    let bset: FxHashSet<u32> = b.iter().copied().collect();
    a.iter().copied().filter(|x| bset.contains(x)).collect()
}

fn direct_callees(pe: &PeImage, func: RuntimeFunction) -> Vec<u32> {
    let Some(code) = pe.function_bytes(func) else {
        return Vec::new();
    };
    let text_start = pe.text.virtual_address;
    let text_end = text_start.saturating_add(pe.text.virtual_size);
    let mut dec = Decoder::with_ip(64, code, func.begin_rva as u64, DecoderOptions::NONE);
    let mut out = Vec::new();
    while dec.can_decode() {
        let instr = dec.decode();
        if instr.mnemonic() == Mnemonic::Call && instr.op0_kind() == OpKind::NearBranch64 {
            let t = instr.near_branch64() as u32;
            if t >= text_start && t < text_end {
                out.push(t);
            }
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

fn data_rip_refs(pe: &PeImage, func: RuntimeFunction) -> Vec<u32> {
    let Some(code) = pe.function_bytes(func) else {
        return Vec::new();
    };
    let data_start = pe.data.virtual_address;
    let data_end = data_start.saturating_add(pe.data.virtual_size);
    let mut dec = Decoder::with_ip(64, code, func.begin_rva as u64, DecoderOptions::NONE);
    let mut out = Vec::new();
    while dec.can_decode() {
        let instr = dec.decode();
        if instr.is_ip_rel_memory_operand() {
            let t = instr.ip_rel_memory_address() as u32;
            if t >= data_start && t < data_end {
                out.push(t);
            }
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

fn solve_tracking_allocator(
    pe: &PeImage,
    heavy: &[(u32, u32)],
) -> (Option<u32>, Option<u32>, Option<u32>) {
    let data_start = pe.data.virtual_address;
    let data_end = data_start.saturating_add(pe.data.virtual_size);
    let mut dealloc_rva = None;
    let mut live_bytes_rva = None;
    let mut dealloc_state_globals: Vec<u32> = Vec::new();

    for &(cand_rva, _) in heavy {
        let Some(f) = pe.find_function(cand_rva) else {
            continue;
        };
        if f.begin_rva != cand_rva || !(32..=180).contains(&f.len()) {
            continue;
        }
        let Some(code) = pe.function_bytes(f) else {
            continue;
        };
        let mut dec = Decoder::with_ip(64, code, f.begin_rva as u64, DecoderOptions::NONE);
        let mut lock_sub_target = None;
        let mut lea_globals = Vec::new();
        while dec.can_decode() {
            let instr = dec.decode();
            if instr.has_lock_prefix()
                && instr.mnemonic() == Mnemonic::Sub
                && instr.is_ip_rel_memory_operand()
            {
                let t = instr.ip_rel_memory_address() as u32;
                if t >= data_start && t < data_end {
                    lock_sub_target = Some(t);
                }
            }
            if instr.mnemonic() == Mnemonic::Lea && instr.is_ip_rel_memory_operand() {
                let t = instr.ip_rel_memory_address() as u32;
                if t >= data_start && t < data_end {
                    lea_globals.push(t);
                }
            }
        }
        if let Some(live) = lock_sub_target {
            if !lea_globals.is_empty() {
                dealloc_rva = Some(cand_rva);
                live_bytes_rva = Some(live);
                dealloc_state_globals = lea_globals;
                break;
            }
        }
    }

    let mut alloc_rva = None;
    if let (Some(dealloc), Some(live)) = (dealloc_rva, live_bytes_rva) {
        let state_set: FxHashSet<u32> = dealloc_state_globals.into_iter().collect();
        for &(cand_rva, _) in heavy {
            if cand_rva == dealloc {
                continue;
            }
            let Some(f) = pe.find_function(cand_rva) else {
                continue;
            };
            if f.begin_rva != cand_rva || !(48..=256).contains(&f.len()) {
                continue;
            }
            let refs = data_rip_refs(pe, f);
            let shares_state = refs.iter().any(|r| state_set.contains(r));
            let touches_tracker = refs
                .iter()
                .any(|&r| r == live || r.abs_diff(live) <= 16);
            if shares_state && touches_tracker {
                alloc_rva = Some(cand_rva);
                break;
            }
        }
    }

    (alloc_rva, dealloc_rva, live_bytes_rva)
}

fn solve_gateway_registry_builder(pe: &PeImage, xrefs: &FxHashMap<u16, Vec<RdataXref>>) -> Option<u32> {
    let by_str = funcs_for_tag(pe, xrefs, STR_NO_DOMAINS);
    let by_loc = funcs_for_tag(pe, xrefs, TAG_LOC_BASE + RS_DOMAINS_MOD as u16);
    let both = intersect_funcs(&by_str, &by_loc);
    if both.len() == 1 {
        return Some(both[0]);
    }
    by_str.first().copied()
}

fn find_gateway_lazylock_vtable(
    pe: &PeImage,
    builder_rva: u32,
    text_ptr_relocs: &FxHashMap<u32, Vec<u32>>,
) -> Option<u32> {
    let ptrs = text_ptr_relocs.get(&builder_rva)?;
    for &slot_rva in ptrs {
        if slot_rva >= 0x20 {
            let cand_vtable = slot_rva - 0x20;
            let drop_ptr = pe.read_u64_rva(cand_vtable)?;
            let size_val = pe.read_u64_rva(cand_vtable + 8)?;
            let align_val = pe.read_u64_rva(cand_vtable + 16)?;
            if drop_ptr == 0 && size_val == 8 && align_val == 8 {
                return Some(cand_vtable);
            }
        }
    }
    None
}

fn solve_gateway_lookup_and_hashmap(pe: &PeImage, force_callers: &[u32]) -> Option<(Option<u32>, Option<u32>)> {
    for &caller in force_callers {
        let Some(f) = pe.find_function(caller) else {
            continue;
        };
        if !(150..=1000).contains(&f.len()) {
            continue;
        }
        let drefs = data_rip_refs(pe, f);
        if let Some(&map_rva) = drefs.first() {
            return Some((Some(caller), Some(map_rva)));
        }
    }
    None
}

fn solve_gateway_dispatch_single(
    pe: &PeImage,
    lookup_rva: u32,
    lookup_callers: &[u32],
    tracking_alloc: Option<u32>,
    tracking_dealloc: Option<u32>,
) -> Option<u32> {
    let mut callee_counts: FxHashMap<u32, usize> = FxHashMap::default();
    for &caller in lookup_callers {
        let Some(f) = pe.find_function(caller) else {
            continue;
        };
        for callee in direct_callees(pe, f) {
            if callee == lookup_rva
                || Some(callee) == tracking_alloc
                || Some(callee) == tracking_dealloc
            {
                continue;
            }
            let Some(cf) = pe.find_function(callee) else {
                continue;
            };
            if !(250..=1500).contains(&cf.len()) {
                continue;
            }
            let sub_callees = direct_callees(pe, cf);
            if (2..=8).contains(&sub_callees.len()) {
                *callee_counts.entry(callee).or_insert(0) += 1;
            }
        }
    }
    callee_counts
        .into_iter()
        .max_by_key(|&(_, cnt)| cnt)
        .filter(|&(_, cnt)| cnt >= 2)
        .map(|(rva, _)| rva)
}

fn solve_http_client_poll(pe: &PeImage, xrefs: &FxHashMap<u16, Vec<RdataXref>>) -> Option<u32> {
    let by_client = funcs_for_tag(pe, xrefs, TAG_LOC_BASE + RS_HTTP_CLIENT as u16);
    let by_webauthn = funcs_for_tag(pe, xrefs, STR_WEBAUTHN_CREDS);
    let both = intersect_funcs(&by_client, &by_webauthn);
    if both.len() == 1 {
        return Some(both[0]);
    }
    let by_challenge = funcs_for_tag(pe, xrefs, TAG_LOC_BASE + RS_CLIENT_CHALLENGE as u16);
    let both2 = intersect_funcs(&by_client, &by_challenge);
    if both2.len() == 1 {
        return Some(both2[0]);
    }
    both.first().copied().or_else(|| both2.first().copied())
}

fn solve_http_response_poll(pe: &PeImage, http_client_poll_rva: u32) -> Option<u32> {
    let func = pe.find_function(http_client_poll_rva)?;
    let cf_dispatch = pe.guard_cf.map(|g| g.cf_dispatch_rva).unwrap_or(0);
    for callee in direct_callees(pe, func) {
        let Some(cf) = pe.find_function(callee) else {
            continue;
        };
        if !(50..=200).contains(&cf.len()) {
            continue;
        }
        let Some(code) = pe.function_bytes(cf) else {
            continue;
        };
        let mut dec = Decoder::with_ip(64, code, cf.begin_rva as u64, DecoderOptions::NONE);
        let mut calls_cfg = false;
        let mut direct_calls = 0usize;
        while dec.can_decode() {
            let instr = dec.decode();
            if instr.mnemonic() == Mnemonic::Call {
                if instr.op0_kind() == OpKind::NearBranch64 {
                    direct_calls += 1;
                } else if instr.is_ip_rel_memory_operand()
                    && cf_dispatch != 0
                    && (instr.ip_rel_memory_address() as u32) == cf_dispatch
                {
                    calls_cfg = true;
                }
            }
        }
        if calls_cfg && (1..=3).contains(&direct_calls) {
            return Some(callee);
        }
    }
    None
}

fn solve_taffy_node_and_mark_dirty(
    pe: &PeImage,
    xrefs: &FxHashMap<u16, Vec<RdataXref>>,
) -> (Option<u32>, Option<u32>) {
    let by_err = funcs_for_tag(pe, xrefs, STR_TAFFY_ERR);
    let by_sec = funcs_for_tag(pe, xrefs, STR_SECONDARY_MAP);
    let by_slot = funcs_for_tag(pe, xrefs, STR_SLOT_MAP);
    let by_taffy = funcs_for_tag(pe, xrefs, TAG_LOC_BASE + RS_GPUI_TAFFY as u16);
    let node_candidates = intersect_funcs(&intersect_funcs(&by_err, &by_sec), &by_slot);
    let node_with_taffy = intersect_funcs(&node_candidates, &by_taffy);
    let taffy_node_style = if !node_with_taffy.is_empty() {
        node_with_taffy
    } else {
        node_candidates
    }
    .into_iter()
    .max_by_key(|&rva| pe.find_function(rva).map(|f| f.len()).unwrap_or(0));

    let node_callees: FxHashSet<u32> = taffy_node_style
        .and_then(|rva| pe.find_function(rva))
        .map(|f| direct_callees(pe, f).into_iter().collect())
        .unwrap_or_default();

    let mut wrapper_set: FxHashSet<u32> = by_err.into_iter().collect();
    for r in by_taffy {
        wrapper_set.insert(r);
    }

    let mut wrapper_callees: FxHashMap<u32, usize> = FxHashMap::default();
    for w in wrapper_set {
        if Some(w) == taffy_node_style {
            continue;
        }
        if let Some(wf) = pe.find_function(w) {
            for c in direct_callees(pe, wf) {
                *wrapper_callees.entry(c).or_insert(0) += 1;
            }
        }
    }

    let mut mark_dirty = None;
    let mut best_cnt = 0usize;
    for (callee, cnt) in wrapper_callees {
        if cnt < 3 || Some(callee) == taffy_node_style {
            continue;
        }
        let Some(cf) = pe.find_function(callee) else {
            continue;
        };
        if !(24..=160).contains(&cf.len()) {
            continue;
        }
        let sub = direct_callees(pe, cf);
        if (1..=3).contains(&sub.len())
            && sub.iter().any(|c| node_callees.contains(c))
            && cnt > best_cnt
        {
            best_cnt = cnt;
            mark_dirty = Some(callee);
        }
    }

    (taffy_node_style, mark_dirty)
}

fn solve_taffy_compute_child_layout(
    pe: &PeImage,
    xrefs: &FxHashMap<u16, Vec<RdataXref>>,
) -> Option<u32> {
    let by_tree = funcs_for_tag(pe, xrefs, TAG_LOC_BASE + RS_TAFFY_TREE as u16);
    let by_slot = funcs_for_tag(pe, xrefs, STR_SLOT_MAP);
    let cands = intersect_funcs(&by_tree, &by_slot);

    for rva in cands {
        let Some(f) = pe.find_function(rva) else {
            continue;
        };
        if !(500..=3000).contains(&f.len()) {
            continue;
        }
        let Some(code) = pe.function_bytes(f) else {
            continue;
        };
        let has_stride = memmem::find(code, &0x478u32.to_le_bytes()).is_some();
        let has_display = memmem::find(code, &0x223u32.to_le_bytes()).is_some();
        if has_stride && has_display {
            let calls_layout_solver = direct_callees(pe, f).iter().any(|&c| {
                pe.find_function(c)
                    .map(|cf| cf.len() >= 10_000)
                    .unwrap_or(false)
            });
            if calls_layout_solver {
                return Some(rva);
            }
        }
    }
    None
}

fn solve_taffy_cache_store(
    pe: &PeImage,
    xrefs: &FxHashMap<u16, Vec<RdataXref>>,
    tracking_dealloc: Option<u32>,
) -> Option<u32> {
    let cands = funcs_for_tag(pe, xrefs, TAG_LOC_BASE + RS_TAFFY_CACHE as u16);
    if cands.len() == 1 {
        return Some(cands[0]);
    }
    for &rva in &cands {
        let Some(f) = pe.find_function(rva) else {
            continue;
        };
        if let Some(dealloc) = tracking_dealloc {
            if direct_callees(pe, f).contains(&dealloc) && (800..=5000).contains(&f.len()) {
                return Some(rva);
            }
        }
    }
    cands
        .into_iter()
        .max_by_key(|&rva| pe.find_function(rva).map(|f| f.len()).unwrap_or(0))
}

fn solve_gpui_style_debug_fmt(pe: &PeImage, xrefs: &FxHashMap<u16, Vec<RdataXref>>) -> Option<u32> {
    let a = funcs_for_tag(pe, xrefs, STR_STYLE_REFINEMENT);
    let b = funcs_for_tag(pe, xrefs, STR_ALLOW_CONCURRENT_SCROLL);
    let both = intersect_funcs(&a, &b);
    both.first().copied().or_else(|| b.first().copied())
}

fn solve_gpui_style_default(
    pe: &PeImage,
    xrefs: &FxHashMap<u16, Vec<RdataXref>>,
    tracking_alloc: Option<u32>,
) -> (Option<u32>, Option<usize>) {
    let alloc_rva = match tracking_alloc {
        Some(r) => r,
        None => return (None, None),
    };
    let el_funcs = funcs_for_tag(pe, xrefs, TAG_LOC_BASE + RS_LEYLINE_EL as u16);
    for rva in el_funcs {
        let Some(f) = pe.find_function(rva) else {
            continue;
        };
        if !(200..=1500).contains(&f.len()) {
            continue;
        }
        let Some(alloc_sz) = extract_alloc_size_in_fn(pe, rva, alloc_rva) else {
            continue;
        };
        if !(512..=1024).contains(&alloc_sz) {
            continue;
        }
        for callee in direct_callees(pe, f) {
            if pe.find_function(callee).is_some() {
                continue;
            }
            if let Some(leaf) = pe.slice_rva(callee, 256) {
                let sentinels = memmem::find_iter(leaf, &0xFFFF_FFFEu32.to_le_bytes()).count();
                if sentinels >= 6 {
                    return (Some(callee), Some(alloc_sz));
                }
            }
        }
    }
    (None, None)
}

fn solve_gpui_div_request_layout(
    pe: &PeImage,
    xrefs: &FxHashMap<u16, Vec<RdataXref>>,
) -> Option<u32> {
    let counts = func_tag_counts(pe, xrefs, TAG_LOC_BASE + RS_A11Y_DEBUG as u16);
    counts
        .into_iter()
        .filter(|&(rva, cnt)| {
            cnt >= 8
                && pe
                    .find_function(rva)
                    .map(|f| f.len() >= 4000)
                    .unwrap_or(false)
        })
        .max_by_key(|&(_, cnt)| cnt)
        .map(|(rva, _)| rva)
}

fn find_div_new_candidates(
    pe: &PeImage,
    xrefs: &FxHashMap<u16, Vec<RdataXref>>,
    tracking_alloc: Option<u32>,
) -> Vec<u32> {
    let Some(alloc_rva) = tracking_alloc else {
        return Vec::new();
    };
    let by_cb = funcs_for_tag(pe, xrefs, STR_ARENA_CB);
    let by_win = funcs_for_tag(pe, xrefs, TAG_LOC_BASE + RS_GPUI_WINDOW as u16);
    let cands = intersect_funcs(&by_cb, &by_win);
    let mut out = Vec::new();
    for rva in cands {
        let Some(f) = pe.find_function(rva) else {
            continue;
        };
        if !(200..=700).contains(&f.len()) {
            continue;
        }
        if let Some(sz) = extract_alloc_size_in_fn(pe, rva, alloc_rva) {
            if (1100..=1600).contains(&sz) {
                out.push(rva);
            }
        }
    }
    out
}

fn find_gpui_div_into_any_candidates(
    pe: &PeImage,
    xrefs: &FxHashMap<u16, Vec<RdataXref>>,
    div_new_candidates: &[u32],
    tracking_alloc: Option<u32>,
    tracking_dealloc: Option<u32>,
) -> Vec<u32> {
    let expected_interactivity = div_new_candidates
        .first()
        .and_then(|&dn| tracking_alloc.and_then(|al| extract_alloc_size_in_fn(pe, dn, al)));
    let by_cb = funcs_for_tag(pe, xrefs, STR_ARENA_CB);
    let by_deref = funcs_for_tag(pe, xrefs, STR_ARENA_DEREF);
    let by_arena = funcs_for_tag(pe, xrefs, TAG_LOC_BASE + RS_GPUI_ARENA as u16);
    let cands = intersect_funcs(&intersect_funcs(&by_cb, &by_deref), &by_arena);

    let mut matched = Vec::new();
    for &rva in &cands {
        let Some(f) = pe.find_function(rva) else {
            continue;
        };
        if !(250..=800).contains(&f.len()) {
            continue;
        }
        if let (Some(inter_sz), Some(dealloc)) = (expected_interactivity, tracking_dealloc) {
            for callee in direct_callees(pe, f) {
                if let Some((_, _, dealloc_sz, _)) = inspect_div_drop_callee(pe, callee, dealloc) {
                    if dealloc_sz == inter_sz {
                        matched.push(rva);
                        break;
                    }
                }
            }
        }
    }
    if matched.is_empty() { cands } else { matched }
}

fn solve_div_styled_setter(pe: &PeImage, xrefs: &FxHashMap<u16, Vec<RdataXref>>) -> Option<u32> {
    let arena_funcs = funcs_for_tag(pe, xrefs, TAG_LOC_BASE + RS_GPUI_ARENA as u16);
    for rva in arena_funcs {
        let Some(f) = pe.find_function(rva) else {
            continue;
        };
        if !(45..=140).contains(&f.len()) {
            continue;
        }
        let Some(code) = pe.function_bytes(f) else {
            continue;
        };
        let mut dec = Decoder::with_ip(64, code, f.begin_rva as u64, DecoderOptions::NONE);
        let mut saw_8 = false;
        let mut saw_style_ptr = false;
        let mut calls = 0usize;
        while dec.can_decode() {
            let instr = dec.decode();
            if instr.mnemonic() == Mnemonic::Call {
                calls += 1;
            }
            if instr.mnemonic() == Mnemonic::Mov
                && instr.op0_kind() == OpKind::Register
                && instr.op1_kind() == OpKind::Memory
            {
                let disp = instr.memory_displacement64() as usize;
                if disp == 8 {
                    saw_8 = true;
                } else if saw_8 && (0x300..0x500).contains(&disp) && (disp % 8 == 0) {
                    saw_style_ptr = true;
                }
            }
        }
        if saw_style_ptr && calls <= 2 {
            return Some(rva);
        }
    }
    None
}

fn solve_elem_id_family(
    pe: &PeImage,
    xrefs: &FxHashMap<u16, Vec<RdataXref>>,
    tracking_alloc: Option<u32>,
) -> (
    Option<u32>,
    Option<u32>,
    Option<u32>,
    Option<usize>,
    Option<usize>,
) {
    let win_funcs = funcs_for_tag(pe, xrefs, TAG_LOC_BASE + RS_GPUI_WINDOW as u16);
    for rva in win_funcs {
        let Some(f) = pe.find_function(rva) else {
            continue;
        };
        if !(500..=3000).contains(&f.len()) {
            continue;
        }
        let callees = direct_callees(pe, f);
        if let Some(al) = tracking_alloc {
            if !callees.contains(&al) {
                continue;
            }
        }

        let mut as_slice = None;
        let mut push = None;
        let mut guard_drop = None;
        let mut stack_off = None;
        let mut hash_off = None;

        for &callee in &callees {
            if as_slice.is_none() && pe.find_function(callee).is_none() {
                if let Some(bytes) = pe.slice_rva(callee, 32) {
                    if is_elem_id_as_slice_leaf(callee, bytes) {
                        as_slice = Some(callee);
                    }
                }
            }
            if let Some(cf) = pe.find_function(callee) {
                if push.is_none() && (200..=800).contains(&cf.len()) && is_elem_id_push(pe, cf) {
                    push = Some(callee);
                }
                if guard_drop.is_none() && (80..=300).contains(&cf.len()) {
                    if let Some((so, ho)) = inspect_elem_id_guard_drop(pe, cf) {
                        guard_drop = Some(callee);
                        stack_off = Some(so);
                        hash_off = Some(ho);
                    }
                }
            }
        }

        if as_slice.is_some() && push.is_some() && guard_drop.is_some() {
            return (as_slice, push, guard_drop, stack_off, hash_off);
        }
    }
    (None, None, None, None, None)
}

fn is_elem_id_as_slice_leaf(rva: u32, bytes: &[u8]) -> bool {
    let mut dec = Decoder::with_ip(64, bytes, rva as u64, DecoderOptions::NONE);
    let mut saw_500 = false;
    let mut saw_cmp_21 = false;
    let mut instr_count = 0usize;
    while dec.can_decode() && instr_count < 12 {
        let instr = dec.decode();
        instr_count += 1;
        if (instr.mnemonic() == Mnemonic::Mov || instr.mnemonic() == Mnemonic::Cmp)
            && instr.memory_displacement64() == 0x500
        {
            saw_500 = true;
        }
        if instr.mnemonic() == Mnemonic::Cmp
            && matches!(instr.op1_kind(), OpKind::Immediate8 | OpKind::Immediate8to64)
            && instr.immediate(1) == 0x21
        {
            saw_cmp_21 = true;
        }
        if instr.mnemonic() == Mnemonic::Ret {
            return saw_500 && saw_cmp_21;
        }
    }
    false
}

fn is_elem_id_push(pe: &PeImage, func: RuntimeFunction) -> bool {
    let Some(code) = pe.function_bytes(func) else {
        return false;
    };
    let mut dec = Decoder::with_ip(64, code, func.begin_rva as u64, DecoderOptions::NONE);
    let mut saw_508 = false;
    let mut saw_rol_26 = false;
    while dec.can_decode() {
        let instr = dec.decode();
        if instr.mnemonic() == Mnemonic::Lea
            && instr.op1_kind() == OpKind::Memory
            && instr.memory_displacement64() == 0x508
        {
            saw_508 = true;
        }
        if instr.mnemonic() == Mnemonic::Rol
            && instr.op1_kind() == OpKind::Immediate8
            && instr.immediate(1) == 26
        {
            saw_rol_26 = true;
        }
    }
    saw_508 && saw_rol_26
}

fn inspect_elem_id_guard_drop(pe: &PeImage, func: RuntimeFunction) -> Option<(usize, usize)> {
    let code = pe.function_bytes(func)?;
    let mut dec = Decoder::with_ip(64, code, func.begin_rva as u64, DecoderOptions::NONE);
    let mut len_off: Option<usize> = None;
    let mut hash_len_off: Option<usize> = None;
    while dec.can_decode() {
        let instr = dec.decode();
        if instr.mnemonic() == Mnemonic::Cmp
            && instr.op0_kind() == OpKind::Memory
            && matches!(instr.op1_kind(), OpKind::Immediate8 | OpKind::Immediate8to64)
            && instr.immediate(1) == 0x21
        {
            let disp = instr.memory_displacement64() as usize;
            if disp > 0x1000 && disp < 0x10000 {
                if len_off.is_none() {
                    len_off = Some(disp);
                } else if Some(disp) != len_off {
                    hash_len_off = Some(disp);
                }
            }
        }
    }
    let elem_len = len_off?;
    let hash_len = hash_len_off?;
    let elem_stack = elem_len.checked_sub(0x500)?;
    let hash_stack = hash_len.checked_sub(0x100)?;
    if hash_stack == elem_len + 8 {
        Some((elem_stack, hash_stack))
    } else {
        None
    }
}

fn solve_window_layout_frame_stack(
    pe: &PeImage,
    xrefs: &FxHashMap<u16, Vec<RdataXref>>,
    elem_id_push_rva: u32,
    window_elem_id_stack: usize,
) -> Option<usize> {
    let elem_funcs = funcs_for_tag(pe, xrefs, TAG_LOC_BASE + RS_GPUI_ELEMENT as u16);
    for rva in elem_funcs {
        let Some(f) = pe.find_function(rva) else {
            continue;
        };
        if !(300..=2000).contains(&f.len()) {
            continue;
        }
        let Some(code) = pe.function_bytes(f) else {
            continue;
        };
        let mut dec = Decoder::with_ip(64, code, f.begin_rva as u64, DecoderOptions::NONE);
        let mut window_reg: Option<Register> = None;
        let mut saw_push_call = false;
        let mut after_push_steps = 0usize;
        while dec.can_decode() {
            let instr = dec.decode();
            if instr.mnemonic() == Mnemonic::Lea
                && instr.op1_kind() == OpKind::Memory
                && (instr.memory_displacement64() as usize) == window_elem_id_stack
                && instr.memory_base() != Register::RIP
                && instr.memory_base() != Register::RSP
                && instr.memory_base() != Register::RBP
            {
                window_reg = Some(instr.memory_base());
            } else if instr.mnemonic() == Mnemonic::Call
                && instr.op0_kind() == OpKind::NearBranch64
                && (instr.near_branch64() as u32) == elem_id_push_rva
            {
                saw_push_call = true;
                after_push_steps = 0;
            } else if saw_push_call {
                after_push_steps += 1;
                if after_push_steps > 25 {
                    break;
                }
                if instr.mnemonic() == Mnemonic::Lea
                    && instr.op1_kind() == OpKind::Memory
                    && Some(instr.memory_base()) == window_reg
                {
                    let disp = instr.memory_displacement64() as usize;
                    if disp >= 0x400 && disp < window_elem_id_stack && (disp % 8 == 0) {
                        return Some(disp);
                    }
                }
            }
        }
    }
    None
}

fn solve_mana_palette_pools(
    pe: &PeImage,
    xrefs: &FxHashMap<u16, Vec<RdataXref>>,
    tracking_alloc: Option<u32>,
) -> (Option<u32>, Option<u32>) {
    let cands = funcs_for_tag(pe, xrefs, TAG_LOC_BASE + RS_MANA_PALETTE as u16);
    let mut pool_80 = None;
    let mut pool_64 = None;

    for rva in cands {
        let Some(f) = pe.find_function(rva) else {
            continue;
        };
        let Some(code) = pe.function_bytes(f) else {
            continue;
        };
        let mut dec = Decoder::with_ip(64, code, f.begin_rva as u64, DecoderOptions::NONE);
        let mut has_add_80 = false;
        let mut has_add_64 = false;
        let mut has_shl_6 = false;
        while dec.can_decode() {
            let instr = dec.decode();
            if instr.mnemonic() == Mnemonic::Add
                && matches!(instr.op1_kind(), OpKind::Immediate8to64 | OpKind::Immediate8)
            {
                match instr.immediate(1) {
                    0x50 => has_add_80 = true,
                    0x40 => has_add_64 = true,
                    _ => {}
                }
            }
            if instr.mnemonic() == Mnemonic::Shl
                && instr.op1_kind() == OpKind::Immediate8
                && instr.immediate(1) == 6
            {
                has_shl_6 = true;
            }
        }

        let allocs_palette = tracking_alloc
            .and_then(|al| extract_alloc_size_in_fn(pe, rva, al))
            .map(|sz| (2800..=3600).contains(&sz))
            .unwrap_or(false);

        if has_add_80 && allocs_palette && pool_80.is_none() {
            pool_80 = Some(rva);
        } else if has_add_64 && has_shl_6 && !allocs_palette && pool_64.is_none() {
            pool_64 = Some(rva);
        }
    }
    (pool_80, pool_64)
}

fn solve_mana_theme_update(pe: &PeImage, theme_funcs: &[u32]) -> Option<u32> {
    theme_funcs
        .iter()
        .copied()
        .filter_map(|rva| {
            let f = pe.find_function(rva)?;
            if !(1500..=5000).contains(&f.len()) {
                return None;
            }
            let callees = direct_callees(pe, f);
            if callees.len() >= 10 {
                Some((rva, callees.len(), f.len()))
            } else {
                None
            }
        })
        .max_by_key(|&(_, cnt, len)| (cnt, len))
        .map(|(rva, _, _)| rva)
}

fn solve_discord_cached_views(
    pe: &PeImage,
    xrefs: &FxHashMap<u16, Vec<RdataXref>>,
) -> (Option<u32>, Option<u32>) {
    let by_file = funcs_for_tag(pe, xrefs, TAG_LOC_BASE + RS_CACHED_VIEWS as u16);
    let by_body = funcs_for_tag(pe, xrefs, STR_BODY_RAN);
    let by_no_entry = funcs_for_tag(pe, xrefs, STR_NO_ENTRY);
    let a = intersect_funcs(&by_file, &by_body).into_iter().next();
    let b = intersect_funcs(&by_file, &by_no_entry).into_iter().next();
    (a, b)
}

fn solve_discord_damage_diff(pe: &PeImage, xrefs: &FxHashMap<u16, Vec<RdataXref>>) -> Option<u32> {
    let counts = func_tag_counts(pe, xrefs, TAG_LOC_BASE + RS_DAMAGE_DIFF as u16);
    counts
        .into_iter()
        .filter(|&(rva, _)| {
            pe.find_function(rva)
                .map(|f| (500..=3000).contains(&f.len()))
                .unwrap_or(false)
        })
        .max_by_key(|&(rva, cnt)| (cnt, pe.find_function(rva).map(|f| f.len()).unwrap_or(0)))
        .map(|(rva, _)| rva)
}

fn solve_discord_bounds_tree(pe: &PeImage, xrefs: &FxHashMap<u16, Vec<RdataXref>>) -> Option<u32> {
    let cands = funcs_for_tag(pe, xrefs, TAG_LOC_BASE + RS_BOUNDS_TREE as u16);
    for &rva in &cands {
        let Some(f) = pe.find_function(rva) else {
            continue;
        };
        if (900..=2500).contains(&f.len()) {
            let has_grid_helper = direct_callees(pe, f).iter().any(|&c| {
                pe.find_function(c)
                    .map(|cf| (300..=700).contains(&cf.len()))
                    .unwrap_or(false)
            });
            if has_grid_helper {
                return Some(rva);
            }
        }
    }
    cands
        .into_iter()
        .max_by_key(|&rva| pe.find_function(rva).map(|f| f.len()).unwrap_or(0))
}

fn solve_a11y_tree_snapshot(pe: &PeImage, xrefs: &FxHashMap<u16, Vec<RdataXref>>) -> Option<u32> {
    let by_snap = funcs_for_tag(pe, xrefs, TAG_LOC_BASE + RS_A11Y_SNAPSHOT as u16);
    let by_multi = funcs_for_tag(pe, xrefs, STR_MULTISELECTABLE);
    let both = intersect_funcs(&by_snap, &by_multi);
    if !both.is_empty() {
        return both
            .into_iter()
            .max_by_key(|&rva| pe.find_function(rva).map(|f| f.len()).unwrap_or(0));
    }
    let counts = func_tag_counts(pe, xrefs, TAG_LOC_BASE + RS_A11Y_SNAPSHOT as u16);
    counts
        .into_iter()
        .filter(|&(rva, _)| {
            pe.find_function(rva)
                .map(|f| (2000..=8000).contains(&f.len()))
                .unwrap_or(false)
        })
        .max_by_key(|&(rva, cnt)| (cnt, pe.find_function(rva).map(|f| f.len()).unwrap_or(0)))
        .map(|(rva, _)| rva)
}

fn find_leyline_copy_candidates(
    pe: &PeImage,
    xrefs: &FxHashMap<u16, Vec<RdataXref>>,
    str_tag: u16,
) -> Vec<u32> {
    let expected_len = STR_ANCHORS[(str_tag - TAG_STR_BASE) as usize].len() as u32;
    let Some(list) = xrefs.get(&str_tag) else {
        return Vec::new();
    };
    let mut exact = FxHashSet::default();
    let mut all = FxHashSet::default();
    for x in list {
        if let Some(f) = pe.find_function(x.site_rva) {
            if (80..=300).contains(&f.len()) && (1..=4).contains(&direct_callees(pe, f).len()) {
                all.insert(f.begin_rva);
                if x.fat_len == Some(expected_len) {
                    exact.insert(f.begin_rva);
                }
            }
        }
    }
    let chosen = if !exact.is_empty() { exact } else { all };
    let mut v: Vec<u32> = chosen.into_iter().collect();
    v.sort_unstable();
    v
}

fn solve_settings_sidebar(pe: &PeImage, xrefs: &FxHashMap<u16, Vec<RdataXref>>) -> Option<u32> {
    let a = funcs_for_tag(pe, xrefs, STR_LOGOUT_SIDEBAR);
    let b = funcs_for_tag(pe, xrefs, STR_US_SIDEBAR_FIXED);
    let both = intersect_funcs(&a, &b);
    both.into_iter()
        .max_by_key(|&rva| pe.find_function(rva).map(|f| f.len()).unwrap_or(0))
        .or_else(|| {
            a.into_iter()
                .max_by_key(|&rva| pe.find_function(rva).map(|f| f.len()).unwrap_or(0))
        })
}

fn solve_settings_sidebar_helpers(pe: &PeImage, sidebar_rva: u32) -> (Option<u32>, Option<u32>) {
    let Some(sb_func) = pe.find_function(sidebar_rva) else {
        return (None, None);
    };
    let callees = direct_callees(pe, sb_func);
    let mut grow_rva: Option<u32> = None;
    let mut commit_rva: Option<u32> = None;

    for &callee in &callees {
        let Some(cf) = pe.find_function(callee) else {
            continue;
        };
        let flen = cf.len();
        let Some(code) = pe.function_bytes(cf) else {
            continue;
        };

        if grow_rva.is_none() && (32..=128).contains(&flen) && is_sidebar_vec168_grow(callee, code) {
            grow_rva = Some(callee);
        }
        if commit_rva.is_none()
            && (120..=512).contains(&flen)
            && is_sidebar_commit_helper(callee, code)
        {
            commit_rva = Some(callee);
        }
        if grow_rva.is_some() && commit_rva.is_some() {
            break;
        }
    }
    (commit_rva, grow_rva)
}

fn is_sidebar_vec168_grow(rva: u32, code: &[u8]) -> bool {
    let mut dec = Decoder::with_ip(64, code, rva as u64, DecoderOptions::NONE);
    let mut saw_size_168 = false;
    let mut saw_add_one = false;
    let mut saw_align_8 = false;
    let mut direct_calls = 0usize;
    while dec.can_decode() {
        let instr = dec.decode();
        match instr.mnemonic() {
            Mnemonic::Mov => {
                if instr.op0_kind() == OpKind::Memory
                    && instr.memory_base() == Register::RSP
                    && matches!(
                        instr.op1_kind(),
                        OpKind::Immediate32to64 | OpKind::Immediate32 | OpKind::Immediate8to64
                    )
                    && instr.immediate(1) == 0xA8
                {
                    saw_size_168 = true;
                }
                if instr.op0_kind() == OpKind::Register
                    && matches!(
                        instr.op1_kind(),
                        OpKind::Immediate32 | OpKind::Immediate32to64 | OpKind::Immediate8to64
                    )
                {
                    let reg = instr.op0_register();
                    let imm = instr.immediate(1);
                    if matches!(reg, Register::R8D | Register::R8) && imm == 1 {
                        saw_add_one = true;
                    }
                    if matches!(reg, Register::R9D | Register::R9) && imm == 8 {
                        saw_align_8 = true;
                    }
                }
            }
            Mnemonic::Call => {
                if instr.op0_kind() == OpKind::NearBranch64 {
                    direct_calls += 1;
                }
            }
            _ => {}
        }
    }
    saw_size_168 && saw_add_one && saw_align_8 && (1..=3).contains(&direct_calls)
}

fn is_sidebar_commit_helper(rva: u32, code: &[u8]) -> bool {
    let mut dec = Decoder::with_ip(64, code, rva as u64, DecoderOptions::NONE);
    let mut saw_vtable_118 = false;
    let mut xmm_moves = 0usize;
    let mut indirect_calls = 0usize;
    let mut direct_calls = 0usize;
    while dec.can_decode() {
        let instr = dec.decode();
        match instr.mnemonic() {
            Mnemonic::Mov => {
                if instr.op0_kind() == OpKind::Register
                    && instr.op1_kind() == OpKind::Memory
                    && instr.memory_displacement64() == 0x118
                {
                    saw_vtable_118 = true;
                }
            }
            Mnemonic::Movups | Mnemonic::Movaps | Mnemonic::Movdqu | Mnemonic::Movdqa => {
                xmm_moves += 1;
            }
            Mnemonic::Call => {
                if instr.op0_kind() == OpKind::NearBranch64 {
                    direct_calls += 1;
                } else {
                    indirect_calls += 1;
                }
            }
            _ => {}
        }
    }
    saw_vtable_118 && xmm_moves >= 4 && indirect_calls >= 1 && direct_calls >= 1
}

fn solve_action_list_head(pe: &PeImage, xrefs: &FxHashMap<u16, Vec<RdataXref>>) -> Option<u32> {
    let cands = funcs_for_tag(pe, xrefs, TAG_LOC_BASE + RS_GPUI_ACTION as u16);
    for rva in cands {
        let Some(f) = pe.find_function(rva) else {
            continue;
        };
        if !(1000..=4000).contains(&f.len()) {
            continue;
        }
        let Some(code) = pe.function_bytes(f) else {
            continue;
        };
        let mut dec = Decoder::with_ip(64, code, f.begin_rva as u64, DecoderOptions::NONE);
        let data_start = pe.data.virtual_address;
        let data_end = data_start.saturating_add(pe.data.virtual_size);
        let mut data_loads = Vec::new();
        while dec.can_decode() {
            let instr = dec.decode();
            if instr.mnemonic() == Mnemonic::Mov
                && instr.op0_kind() == OpKind::Register
                && instr.is_ip_rel_memory_operand()
            {
                let t = instr.ip_rel_memory_address() as u32;
                if t >= data_start && t < data_end {
                    data_loads.push(t);
                }
            }
        }
        if data_loads.len() == 1 {
            return Some(data_loads[0]);
        }
    }
    None
}

fn solve_dcomp_sdr_swapchain(pe: &PeImage, xrefs: &FxHashMap<u16, Vec<RdataXref>>) -> Option<u32> {
    let a = funcs_for_tag(pe, xrefs, STR_FRAME_LATENCY);
    let b = funcs_for_tag(pe, xrefs, TAG_LOC_BASE + RS_FRAME_LATENCY as u16);
    let both = intersect_funcs(&a, &b);
    both.first().copied().or_else(|| a.first().copied())
}

fn solve_dcomp_hdr_swapchain(pe: &PeImage, xrefs: &FxHashMap<u16, Vec<RdataXref>>) -> Option<u32> {
    let a = funcs_for_tag(pe, xrefs, STR_DXGI_SWAPCHAIN3);
    let b = funcs_for_tag(pe, xrefs, STR_SET_COLOR_SPACE1);
    let c = funcs_for_tag(pe, xrefs, STR_DEVICES_MISSING);
    let all = intersect_funcs(&intersect_funcs(&a, &b), &c);
    all.first()
        .copied()
        .or_else(|| intersect_funcs(&a, &b).into_iter().next())
}

fn solve_dwrite_init(pe: &PeImage, xrefs: &FxHashMap<u16, Vec<RdataXref>>) -> Option<u32> {
    let dwrite_iat = pe.find_import_iat_rva("dwrite.dll", "DWriteCreateFactory");
    let cands = funcs_for_tag(pe, xrefs, TAG_LOC_BASE + RS_DIRECT_WRITE as u16);
    if let Some(iat_rva) = dwrite_iat {
        for &rva in &cands {
            let Some(f) = pe.find_function(rva) else {
                continue;
            };
            let Some(code) = pe.function_bytes(f) else {
                continue;
            };
            let mut dec = Decoder::with_ip(64, code, f.begin_rva as u64, DecoderOptions::NONE);
            while dec.can_decode() {
                let instr = dec.decode();
                if instr.mnemonic() == Mnemonic::Call
                    && instr.is_ip_rel_memory_operand()
                    && (instr.ip_rel_memory_address() as u32) == iat_rva
                {
                    return Some(rva);
                }
            }
        }
    }
    cands.first().copied()
}

fn pick_highest_caller(
    candidates: &[u32],
    batch_callers: &FxHashMap<u32, Vec<u32>>,
) -> Option<u32> {
    candidates
        .iter()
        .copied()
        .max_by_key(|rva| batch_callers.get(rva).map(|v| v.len()).unwrap_or(0))
}

fn direct_callees_ordered(pe: &PeImage, func: RuntimeFunction) -> Vec<u32> {
    let Some(code) = pe.function_bytes(func) else {
        return Vec::new();
    };
    let text_start = pe.text.virtual_address;
    let text_end = text_start.saturating_add(pe.text.virtual_size);
    let mut dec = Decoder::with_ip(64, code, func.begin_rva as u64, DecoderOptions::NONE);
    let mut out = Vec::new();
    while dec.can_decode() {
        let instr = dec.decode();
        if instr.mnemonic() == Mnemonic::Call && instr.op0_kind() == OpKind::NearBranch64 {
            let t = instr.near_branch64() as u32;
            if t >= text_start && t < text_end {
                out.push(t);
            }
        }
    }
    out
}

fn fn_rdata_starts_with(pe: &PeImage, func: RuntimeFunction, needle: &[u8]) -> bool {
    let Some(code) = pe.function_bytes(func) else {
        return false;
    };
    let rdata_start = pe.rdata.virtual_address;
    let rdata_end = rdata_start.saturating_add(pe.rdata.virtual_size);
    let mut dec = Decoder::with_ip(64, code, func.begin_rva as u64, DecoderOptions::NONE);
    while dec.can_decode() {
        let instr = dec.decode();
        if instr.mnemonic() == Mnemonic::Lea && instr.is_ip_rel_memory_operand() {
            let t = instr.ip_rel_memory_address() as u32;
            if t >= rdata_start && t < rdata_end {
                if let Some(slice) = pe.slice_rva(t, needle.len()) {
                    if slice == needle {
                        return true;
                    }
                }
            }
        }
    }
    false
}

fn solve_asset_source_load(
    pe: &PeImage,
    cat_illocon_funcs: &[u32],
    batch_callers: &FxHashMap<u32, Vec<u32>>,
    text_ptr_relocs: &FxHashMap<u32, Vec<u32>>,
) -> Option<u32> {
    for &assets_fn in cat_illocon_funcs {
        let Some(callers) = batch_callers.get(&assets_fn) else {
            continue;
        };
        for &caller in callers {
            let Some(cf) = pe.find_function(caller) else {
                continue;
            };
            if !(250..=1200).contains(&cf.len()) {
                continue;
            }
            if let Some(slots) = text_ptr_relocs.get(&caller) {
                for &slot_rva in slots {
                    if slot_rva >= 0x18 {
                        let size_val = pe.read_u64_rva(slot_rva - 0x10).unwrap_or(0);
                        let align_val = pe.read_u64_rva(slot_rva - 0x08).unwrap_or(0);
                        if size_val == 0x10 && align_val == 8 {
                            return Some(caller);
                        }
                    }
                }
            }
        }
    }
    None
}

fn solve_us_content(pe: &PeImage, xrefs: &FxHashMap<u16, Vec<RdataXref>>) -> Option<u32> {
    let by_anchor = funcs_for_tag(pe, xrefs, STR_US_CONTENT_ANCHOR);
    let by_bottom = funcs_for_tag(pe, xrefs, STR_US_PANEL_BOTTOM);
    let both = intersect_funcs(&by_anchor, &by_bottom);
    for &rva in &both {
        if let Some(f) = pe.find_function(rva) {
            if (400..=1800).contains(&f.len()) && fn_rdata_starts_with(pe, f, b"us-panel-room") {
                return Some(rva);
            }
        }
    }
    both.into_iter().next()
}

fn solve_us_item_click(
    pe: &PeImage,
    us_content_rva: u32,
    batch_callers: &FxHashMap<u32, Vec<u32>>,
) -> Option<u32> {
    let callers = batch_callers.get(&us_content_rva)?;
    if callers.len() == 1 {
        return Some(callers[0]);
    }
    callers
        .iter()
        .copied()
        .find(|&rva| {
            pe.find_function(rva)
                .map(|f| (200..=1000).contains(&f.len()) && fn_rdata_starts_with(pe, f, b"us-page"))
                .unwrap_or(false)
        })
        .or_else(|| callers.first().copied())
}

fn solve_us_frame_and_pane_dispatch(
    pe: &PeImage,
    frame_candidates: &[u32],
    us_item_click: Option<u32>,
    batch_callers: &FxHashMap<u32, Vec<u32>>,
) -> (Option<u32>, Option<u32>) {
    let click_callees: FxHashSet<u32> = us_item_click
        .and_then(|r| pe.find_function(r))
        .map(|f| direct_callees(pe, f).into_iter().collect())
        .unwrap_or_default();

    let mut best: Option<(usize, u32, u32)> = None;
    for &frame_rva in frame_candidates {
        let Some(callers) = batch_callers.get(&frame_rva) else {
            continue;
        };
        for &caller in callers {
            let Some(cf) = pe.find_function(caller) else {
                continue;
            };
            if !(100..=800).contains(&cf.len()) {
                continue;
            }
            let shared = direct_callees(pe, cf)
                .into_iter()
                .filter(|c| click_callees.contains(c))
                .count();
            if shared >= 2 {
                if best.map(|(s, _, _)| shared > s).unwrap_or(true) {
                    best = Some((shared, frame_rva, caller));
                }
            }
        }
    }
    if let Some((_, frame_rva, dispatch_rva)) = best {
        return (Some(frame_rva), Some(dispatch_rva));
    }
    (frame_candidates.first().copied(), None)
}

fn solve_node_v_flex(
    pe: &PeImage,
    us_content_hdr: Option<u32>,
    us_frame: Option<u32>,
    phoenix_page: Option<u32>,
    tracking_alloc: Option<u32>,
) -> Option<u32> {
    let alloc_rva = tracking_alloc?;
    let mut lists: Vec<Vec<u32>> = Vec::new();
    for opt in [us_content_hdr, us_frame, phoenix_page] {
        if let Some(rva) = opt {
            if let Some(f) = pe.find_function(rva) {
                lists.push(direct_callees(pe, f));
            }
        }
    }
    let mut shared = lists.first()?.clone();
    for list in lists.iter().skip(1) {
        shared = intersect_funcs(&shared, list);
    }
    for rva in shared {
        let Some(f) = pe.find_function(rva) else {
            continue;
        };
        if (140..=450).contains(&f.len()) && direct_callees(pe, f).contains(&alloc_rva) {
            return Some(rva);
        }
    }
    None
}

fn solve_us_render_nav_and_h_flex(
    pe: &PeImage,
    xrefs: &FxHashMap<u16, Vec<RdataXref>>,
    node_v_flex: Option<u32>,
) -> (Option<u32>, Option<u32>, Option<u32>, Option<u32>) {
    let Some(v_flex) = node_v_flex else {
        return (None, None, None, None);
    };
    let Some(us_sections_rva) = funcs_for_tag(pe, xrefs, STR_US_SECTIONS).into_iter().next() else {
        return (None, None, None, None);
    };
    let Some(us_sections_fn) = pe.find_function(us_sections_rva) else {
        return (None, None, None, None);
    };

    let mut sidebar_nav = None;
    for c1 in direct_callees(pe, us_sections_fn) {
        let Some(f1) = pe.find_function(c1) else {
            continue;
        };
        if !(150..=700).contains(&f1.len()) {
            continue;
        }
        for c2 in direct_callees(pe, f1) {
            let Some(f2) = pe.find_function(c2) else {
                continue;
            };
            if (600..=2000).contains(&f2.len())
                && fn_rdata_starts_with(pe, f2, b"heading")
                && fn_rdata_starts_with(pe, f2, b"separator")
            {
                sidebar_nav = Some(f2);
                break;
            }
        }
        if sidebar_nav.is_some() {
            break;
        }
    }

    let Some(nav_fn) = sidebar_nav else {
        return (None, None, None, None);
    };

    for wrap_rva in direct_callees(pe, nav_fn) {
        let Some(wrap_fn) = pe.find_function(wrap_rva) else {
            continue;
        };
        if !(220..=800).contains(&wrap_fn.len()) {
            continue;
        }
        let wrap_callees = direct_callees(pe, wrap_fn);
        if !wrap_callees.contains(&v_flex) {
            continue;
        }
        for item_rva in wrap_callees {
            let Some(item_fn) = pe.find_function(item_rva) else {
                continue;
            };
            if !(750..=2200).contains(&item_fn.len()) {
                continue;
            }
            let item_callees = direct_callees(pe, item_fn);
            if !item_callees.contains(&v_flex) {
                continue;
            }
            for &h_cand in &item_callees {
                let Some(hf) = pe.find_function(h_cand) else {
                    continue;
                };
                if !(60..=180).contains(&hf.len()) {
                    continue;
                }
                let h_callees = direct_callees(pe, hf);
                if h_callees.len() == 2 && h_callees.contains(&v_flex) {
                    let rc_mut = h_callees.into_iter().find(|&c| c != v_flex);
                    return (Some(wrap_rva), Some(item_rva), Some(h_cand), rc_mut);
                }
            }
        }
    }

    (None, None, None, None)
}

fn solve_us_nav_item_on_click(
    pe: &PeImage,
    xrefs: &FxHashMap<u16, Vec<RdataXref>>,
    text_ptr_relocs: &FxHashMap<u32, Vec<u32>>,
) -> Option<u32> {
    let counts = func_tag_counts(pe, xrefs, STR_US_HOST_STATE);
    let mut exact_60: Vec<(u32, usize)> = Vec::new();
    let mut fallback: Vec<(u32, usize)> = Vec::new();

    for (rva, cnt) in counts {
        let Some(f) = pe.find_function(rva) else {
            continue;
        };
        if !(700..=2600).contains(&f.len()) || !fn_rdata_starts_with(pe, f, b"entity released") {
            continue;
        }
        let Some(slots) = text_ptr_relocs.get(&rva) else {
            continue;
        };
        let self_va = pe.image_base + rva as u64;
        for &slot_rva in slots {
            if slot_rva < 0x20 {
                continue;
            }
            let next_va = pe.read_u64_rva(slot_rva + 8).unwrap_or(0);
            if next_va != self_va {
                continue;
            }
            let size_val = pe.read_u64_rva(slot_rva - 0x18).unwrap_or(0);
            let align_val = pe.read_u64_rva(slot_rva - 0x10).unwrap_or(0);
            if align_val != 8 {
                continue;
            }
            if size_val == 0x60 {
                exact_60.push((rva, cnt));
            } else if (0x40..=0x100).contains(&size_val) {
                fallback.push((rva, cnt));
            }
        }
    }

    exact_60
        .into_iter()
        .max_by_key(|&(_, cnt)| cnt)
        .or_else(|| fallback.into_iter().max_by_key(|&(_, cnt)| cnt))
        .map(|(rva, _)| rva)
}

#[derive(Default)]
struct PhoenixPageComponents {
    row_build: Option<u32>,
    row_wrap: Option<u32>,
    page_title: Option<u32>,
    page_desc: Option<u32>,
    page_section: Option<u32>,
    section_append: Option<u32>,
    btn_a: Option<u32>,
    btn_b: Option<u32>,
    badge_a: Option<u32>,
    badge_b: Option<u32>,
    smallvec_push: Option<u32>,
}

fn solve_phoenix_page_components(
    pe: &PeImage,
    phoenix_page_rva: u32,
    node_v_flex: u32,
) -> PhoenixPageComponents {
    let mut out = PhoenixPageComponents::default();
    let Some(pp_fn) = pe.find_function(phoenix_page_rva) else {
        return out;
    };
    let ordered = direct_callees_ordered(pe, pp_fn);
    let mut unique: Vec<u32> = ordered.clone();
    unique.sort_unstable();
    unique.dedup();

    for &c in &unique {
        let Some(cf) = pe.find_function(c) else {
            continue;
        };
        if !direct_callees(pe, cf).contains(&node_v_flex) {
            continue;
        }
        if out.row_build.is_none() && fn_rdata_starts_with(pe, cf, b"button-row") {
            out.row_build = Some(c);
        } else if out.row_wrap.is_none() && fn_rdata_starts_with(pe, cf, b"control") {
            out.row_wrap = Some(c);
        } else if out.page_section.is_none() && fn_rdata_starts_with(pe, cf, b"settings") {
            out.page_section = Some(c);
        }
    }

    if let (Some(rb), Some(rw)) = (out.row_build, out.row_wrap) {
        if let (Some(rbf), Some(rwf)) = (pe.find_function(rb), pe.find_function(rw)) {
            let shared_rb_rw = intersect_funcs(&direct_callees(pe, rbf), &direct_callees(pe, rwf));
            let shared_all = intersect_funcs(&shared_rb_rw, &unique);
            for c in shared_all {
                let Some(cf) = pe.find_function(c) else {
                    continue;
                };
                if (65..=160).contains(&cf.len()) && direct_callees(pe, cf).len() == 2 {
                    out.section_append = Some(c);
                    break;
                }
            }
        }
    }

    let mut rc_wrap = None;
    if let Some(sec_app) = out.section_append {
        if let Some(sf) = pe.find_function(sec_app) {
            let sc = direct_callees_ordered(pe, sf);
            if sc.len() >= 2 {
                rc_wrap = Some(sc[0]);
                out.smallvec_push = Some(sc[1]);
            }
        }
    }

    if let (Some(rc_w), Some(sv_p)) = (rc_wrap, out.smallvec_push) {
        for &c in &unique {
            if Some(c) == out.section_append {
                continue;
            }
            let Some(cf) = pe.find_function(c) else {
                continue;
            };
            if !(110..=260).contains(&cf.len()) {
                continue;
            }
            let cs = direct_callees(pe, cf);
            if (3..=6).contains(&cs.len()) && cs.contains(&rc_w) && cs.contains(&sv_p) {
                out.btn_b = Some(c);
                break;
            }
        }
    }

    if let Some(btn_b) = out.btn_b {
        for w in ordered.windows(2) {
            if w[1] == btn_b {
                if let Some(af) = pe.find_function(w[0]) {
                    if (140..=400).contains(&af.len()) && (2..=6).contains(&direct_callees(pe, af).len()) {
                        out.btn_a = Some(w[0]);
                        break;
                    }
                }
            }
        }
        for &c in &unique {
            let Some(cf) = pe.find_function(c) else {
                continue;
            };
            if (100..=320).contains(&cf.len()) {
                let cs = direct_callees(pe, cf);
                if cs.contains(&node_v_flex) && cs.contains(&btn_b) {
                    out.badge_b = Some(c);
                    break;
                }
            }
        }
    }

    if let Some(badge_b) = out.badge_b {
        for w in ordered.windows(2) {
            if w[1] == badge_b {
                if let Some(af) = pe.find_function(w[0]) {
                    if (70..=240).contains(&af.len()) && (1..=4).contains(&direct_callees(pe, af).len()) {
                        out.badge_a = Some(w[0]);
                        break;
                    }
                }
            }
        }
    }

    let mut text_builders: Vec<(u32, usize)> = Vec::new();
    for &c in &unique {
        if Some(c) == out.row_build
            || Some(c) == out.row_wrap
            || Some(c) == out.page_section
            || Some(c) == out.badge_b
        {
            continue;
        }
        let Some(cf) = pe.find_function(c) else {
            continue;
        };
        if !(60..=300).contains(&cf.len()) {
            continue;
        }
        let cs = direct_callees(pe, cf);
        if cs.contains(&node_v_flex) {
            text_builders.push((c, cs.len()));
        }
    }
    text_builders.sort_unstable_by(|a, b| b.1.cmp(&a.1));
    if text_builders.len() >= 2 {
        out.page_title = Some(text_builders[0].0);
        out.page_desc = Some(text_builders[1].0);
    }

    out
}

fn solve_node_set_id(pe: &PeImage, us_content_rva: u32, rc_make_mut: u32) -> Option<u32> {
    let f = pe.find_function(us_content_rva)?;
    for c in direct_callees_ordered(pe, f) {
        let Some(cf) = pe.find_function(c) else {
            continue;
        };
        if !(120..=260).contains(&cf.len()) {
            continue;
        }
        let ordered = direct_callees_ordered(pe, cf);
        let unique = direct_callees(pe, cf);
        if (2..=4).contains(&unique.len())
            && ordered.first().copied() != Some(rc_make_mut)
            && unique.contains(&rc_make_mut)
        {
            return Some(c);
        }
    }
    None
}

fn solve_node_push_any(
    pe: &PeImage,
    us_item_click: u32,
    us_pane_dispatch: u32,
    rc_make_mut: u32,
    smallvec_push: u32,
) -> Option<u32> {
    let f1 = pe.find_function(us_item_click)?;
    let f2 = pe.find_function(us_pane_dispatch)?;
    let shared = intersect_funcs(&direct_callees(pe, f1), &direct_callees(pe, f2));
    for c in shared {
        let Some(cf) = pe.find_function(c) else {
            continue;
        };
        if !(70..=200).contains(&cf.len()) {
            continue;
        }
        let cs = direct_callees(pe, cf);
        if cs.len() == 2 && cs.contains(&rc_make_mut) && cs.contains(&smallvec_push) {
            return Some(c);
        }
    }
    None
}

fn resolve_vtable_slot_target(pe: &PeImage, slot_va: u64) -> Option<u32> {
    if slot_va <= pe.image_base {
        return None;
    }
    let text_start = pe.text.virtual_address;
    let text_end = text_start.saturating_add(pe.text.virtual_size);
    let thunk_rva = (slot_va - pe.image_base) as u32;
    if thunk_rva < text_start || thunk_rva >= text_end {
        return None;
    }
    if let Some(tb) = pe.slice_rva(thunk_rva, 5) {
        if tb[0] == 0xE9 {
            let disp = i32::from_le_bytes([tb[1], tb[2], tb[3], tb[4]]);
            let target = (thunk_rva + 5).wrapping_add(disp as u32);
            if target >= text_start && target < text_end {
                return Some(target);
            }
        }
    }
    if let Some(tf) = pe.find_function(thunk_rva) {
        if tf.len() <= 200 {
            for callee in direct_callees_ordered(pe, tf) {
                if let Some(cf) = pe.find_function(callee) {
                    if cf.len() >= 300 {
                        return Some(callee);
                    }
                }
            }
        }
    }
    Some(thunk_rva)
}

fn is_div_layout_core_fn(pe: &PeImage, rva: u32) -> bool {
    let Some(f) = pe.find_function(rva) else {
        return false;
    };
    if !(250..=900).contains(&f.len()) {
        return false;
    }
    let Some(code) = pe.function_bytes(f) else {
        return false;
    };
    let mut dec = Decoder::with_ip(64, code, f.begin_rva as u64, DecoderOptions::NONE);
    let mut saw_rdx_zero_cmp = false;
    let mut saw_large_window_disp = false;
    while dec.can_decode() {
        let instr = dec.decode();
        if instr.mnemonic() == Mnemonic::Cmp
            && instr.op0_kind() == OpKind::Memory
            && instr.memory_base() == Register::RDX
            && instr.memory_displacement64() == 0
            && matches!(instr.op1_kind(), OpKind::Immediate8 | OpKind::Immediate8to32 | OpKind::Immediate32)
            && instr.immediate(1) == 0
        {
            saw_rdx_zero_cmp = true;
        }
        if (instr.mnemonic() == Mnemonic::Mov || instr.mnemonic() == Mnemonic::Cmp)
            && (instr.op0_kind() == OpKind::Memory || instr.op1_kind() == OpKind::Memory)
            && instr.memory_base() != Register::RIP
            && instr.memory_base() != Register::RSP
            && instr.memory_base() != Register::RBP
        {
            let disp = instr.memory_displacement64();
            if (0x1000..0x10000).contains(&disp) {
                saw_large_window_disp = true;
            }
        }
    }
    saw_rdx_zero_cmp && saw_large_window_disp
}

fn solve_any_div_layout_and_prepaint(
    pe: &PeImage,
    gpui_div_into_any: u32,
) -> (Option<u32>, Option<u32>, Option<u32>) {
    let Some(f) = pe.find_function(gpui_div_into_any) else {
        return (None, None, None);
    };
    let Some(code) = pe.function_bytes(f) else {
        return (None, None, None);
    };
    let rdata_start = pe.rdata.virtual_address;
    let rdata_end = rdata_start.saturating_add(pe.rdata.virtual_size);

    let mut dec = Decoder::with_ip(64, code, f.begin_rva as u64, DecoderOptions::NONE);
    while dec.can_decode() {
        let instr = dec.decode();
        if instr.mnemonic() == Mnemonic::Lea && instr.is_ip_rel_memory_operand() {
            let vt = instr.ip_rel_memory_address() as u32;
            if vt < rdata_start || vt >= rdata_end {
                continue;
            }
            let Some(size_val) = pe.read_u64_rva(vt + 0x08) else {
                continue;
            };
            let Some(align_val) = pe.read_u64_rva(vt + 0x10) else {
                continue;
            };
            if (240..=512).contains(&size_val) && align_val == 8 {
                let slot4_req_layout = pe
                    .read_u64_rva(vt + 0x20)
                    .and_then(|va| resolve_vtable_slot_target(pe, va));
                let req_layout = pe
                    .read_u64_rva(vt + 0x28)
                    .and_then(|va| resolve_vtable_slot_target(pe, va));
                let prepaint = pe
                    .read_u64_rva(vt + 0x30)
                    .and_then(|va| resolve_vtable_slot_target(pe, va));
                let req_callees: FxHashSet<u32> = req_layout
                    .and_then(|r| pe.find_function(r))
                    .map(|rf| direct_callees(pe, rf).into_iter().collect())
                    .unwrap_or_default();
                let layout_core = slot4_req_layout
                    .and_then(|r| pe.find_function(r))
                    .and_then(|sf| {
                        direct_callees(pe, sf)
                            .into_iter()
                            .find(|&c| !req_callees.contains(&c) && is_div_layout_core_fn(pe, c))
                    });
                if req_layout.is_some() || prepaint.is_some() || layout_core.is_some() {
                    return (req_layout, prepaint, layout_core);
                }
            }
        }
    }
    (None, None, None)
}

fn solve_any_stateful_div_paint(
    pe: &PeImage,
    xrefs: &FxHashMap<u16, Vec<RdataXref>>,
) -> Option<u32> {
    let cands = funcs_for_tag(pe, xrefs, STR_STATEFUL_DIV);
    for rva in &cands {
        let Some(f) = pe.find_function(*rva) else {
            continue;
        };
        if !(600..=1500).contains(&f.len()) {
            continue;
        }
        if fn_rdata_starts_with(pe, f, b"*must call prepaint before paint") {
            return Some(*rva);
        }
    }
    cands
        .into_iter()
        .find(|&rva| {
            pe.find_function(rva)
                .map(|f| (700..=1100).contains(&f.len()))
                .unwrap_or(false)
        })
}

fn solve_shared_string_into_any(
    pe: &PeImage,
    xrefs: &FxHashMap<u16, Vec<RdataXref>>,
) -> Option<u32> {
    let by_cb = funcs_for_tag(pe, xrefs, STR_ARENA_CB);
    let by_deref = funcs_for_tag(pe, xrefs, STR_ARENA_DEREF);
    let by_arena = funcs_for_tag(pe, xrefs, TAG_LOC_BASE + RS_GPUI_ARENA as u16);
    let cands = intersect_funcs(&intersect_funcs(&by_cb, &by_deref), &by_arena);
    let rdata_start = pe.rdata.virtual_address;
    let rdata_end = rdata_start.saturating_add(pe.rdata.virtual_size);

    for rva in cands {
        let Some(f) = pe.find_function(rva) else {
            continue;
        };
        if !(200..=800).contains(&f.len()) {
            continue;
        }
        let Some(code) = pe.function_bytes(f) else {
            continue;
        };
        let mut dec = Decoder::with_ip(64, code, f.begin_rva as u64, DecoderOptions::NONE);
        while dec.can_decode() {
            let instr = dec.decode();
            if instr.mnemonic() == Mnemonic::Lea && instr.is_ip_rel_memory_operand() {
                let vt = instr.ip_rel_memory_address() as u32;
                if vt < rdata_start || vt >= rdata_end {
                    continue;
                }
                let Some(size_val) = pe.read_u64_rva(vt + 0x08) else {
                    continue;
                };
                let Some(align_val) = pe.read_u64_rva(vt + 0x10) else {
                    continue;
                };
                if (0x40..=0x80).contains(&size_val) && align_val == 8 {
                    let Some(req_va) = pe.read_u64_rva(vt + 0x28) else {
                        continue;
                    };
                    let Some(req_rva) = resolve_vtable_slot_target(pe, req_va) else {
                        continue;
                    };
                    if let Some(req_fn) = pe.find_function(req_rva) {
                        if fn_rdata_starts_with(pe, req_fn, b"gpui_shared_string::SharedString") {
                            return Some(rva);
                        }
                    }
                }
            }
        }
    }
    None
}

fn solve_mana_switch(
    pe: &PeImage,
    xrefs: &FxHashMap<u16, Vec<RdataXref>>,
    div_new: u32,
    div_into_any: u32,
    mana_cx_theme: u32,
) -> Option<u32> {
    let cands = funcs_for_tag(pe, xrefs, STR_OPACITY_SCALE);
    for rva in cands {
        let Some(f) = pe.find_function(rva) else {
            continue;
        };
        if !(3000..=12000).contains(&f.len()) {
            continue;
        }
        let cs = direct_callees(pe, f);
        if cs.contains(&div_new) && cs.contains(&div_into_any) && cs.contains(&mana_cx_theme) {
            return Some(rva);
        }
    }
    None
}

fn is_div_set_id_str_fn(pe: &PeImage, rva: u32) -> bool {
    let Some(f) = pe.find_function(rva) else {
        return false;
    };
    if !(80..=240).contains(&f.len()) {
        return false;
    }
    let Some(code) = pe.function_bytes(f) else {
        return false;
    };
    let mut dec = Decoder::with_ip(64, code, f.begin_rva as u64, DecoderOptions::NONE);
    let mut saw_div_copy_88 = false;
    let mut saw_tag_18 = false;
    let mut saw_none_ff_at_elem_id = false;
    while dec.can_decode() {
        let instr = dec.decode();
        if instr.mnemonic() == Mnemonic::Mov
            && instr.op0_kind() == OpKind::Register
            && matches!(instr.op0_register(), Register::R8D | Register::R8)
            && matches!(
                instr.op1_kind(),
                OpKind::Immediate32 | OpKind::Immediate32to64 | OpKind::Immediate8to64
            )
            && instr.immediate(1) == 0x88
        {
            saw_div_copy_88 = true;
        }
        if instr.mnemonic() == Mnemonic::Mov
            && instr.op0_kind() == OpKind::Memory
            && instr.op1_kind() == OpKind::Immediate8
            && instr.immediate(1) == 0x18
        {
            saw_tag_18 = true;
        }
        if instr.mnemonic() == Mnemonic::Cmp
            && instr.op0_kind() == OpKind::Memory
            && instr.op1_kind() == OpKind::Immediate8
            && instr.immediate(1) == 0xFF
        {
            let disp = instr.memory_displacement64();
            if (0x300..=0x480).contains(&disp) {
                saw_none_ff_at_elem_id = true;
            }
        }
    }
    saw_div_copy_88 && saw_tag_18 && saw_none_ff_at_elem_id
}

fn is_div_set_text_fn(pe: &PeImage, rva: u32) -> bool {
    let Some(f) = pe.find_function(rva) else {
        return false;
    };
    if !(80..=260).contains(&f.len()) {
        return false;
    }
    let Some(code) = pe.function_bytes(f) else {
        return false;
    };
    let mut dec = Decoder::with_ip(64, code, f.begin_rva as u64, DecoderOptions::NONE);
    let mut saw_div_copy_88 = false;
    let mut saw_cmp_ff = false;
    let mut saw_cmp_19 = false;
    let mut saw_lock_dec = false;
    let mut saw_off_130 = false;
    while dec.can_decode() {
        let instr = dec.decode();
        if instr.mnemonic() == Mnemonic::Mov
            && instr.op0_kind() == OpKind::Register
            && matches!(instr.op0_register(), Register::R8D | Register::R8)
            && matches!(
                instr.op1_kind(),
                OpKind::Immediate32 | OpKind::Immediate32to64 | OpKind::Immediate8to64
            )
            && instr.immediate(1) == 0x88
        {
            saw_div_copy_88 = true;
        }
        if instr.mnemonic() == Mnemonic::Cmp && instr.op1_kind() == OpKind::Immediate8 {
            match instr.immediate(1) {
                0xFF => saw_cmp_ff = true,
                0x19 => saw_cmp_19 = true,
                _ => {}
            }
        }
        if instr.has_lock_prefix() && instr.mnemonic() == Mnemonic::Dec {
            saw_lock_dec = true;
        }
        if instr.mnemonic() == Mnemonic::Lea
            && instr.op1_kind() == OpKind::Memory
            && instr.memory_displacement64() == 0x130
        {
            saw_off_130 = true;
        }
    }
    saw_div_copy_88 && saw_cmp_ff && saw_cmp_19 && saw_lock_dec && saw_off_130
}

fn solve_mana_text_and_div_setters(
    pe: &PeImage,
    xrefs: &FxHashMap<u16, Vec<RdataXref>>,
    div_new: u32,
) -> (Option<u32>, Option<u32>, Option<u32>) {
    let bounty_funcs = funcs_for_tag(pe, xrefs, STR_QUEST_BAR_BOUNTY_SHADOW);
    for bounty_rva in bounty_funcs {
        let Some(bf) = pe.find_function(bounty_rva) else {
            continue;
        };
        for cand in direct_callees(pe, bf) {
            let Some(cf) = pe.find_function(cand) else {
                continue;
            };
            if !(200..=750).contains(&cf.len()) {
                continue;
            }
            let cs = direct_callees(pe, cf);
            if !cs.contains(&div_new) {
                continue;
            }
            let set_id = cs.iter().copied().find(|&c| is_div_set_id_str_fn(pe, c));
            let set_txt = cs.iter().copied().find(|&c| is_div_set_text_fn(pe, c));
            if set_id.is_some() && set_txt.is_some() {
                return (Some(cand), set_id, set_txt);
            }
        }
    }
    (None, None, None)
}

fn solve_composer_sticker(
    pe: &PeImage,
    xrefs: &FxHashMap<u16, Vec<RdataXref>>,
    composer_apps: Option<u32>,
) -> Option<u32> {
    let cands = funcs_for_tag(pe, xrefs, STR_STICKER_BUTTON_LABEL);
    if cands.len() == 1 {
        return Some(cands[0]);
    }
    let apps_callees: FxHashSet<u32> = composer_apps
        .and_then(|r| pe.find_function(r))
        .map(|f| direct_callees(pe, f).into_iter().collect())
        .unwrap_or_default();

    cands
        .into_iter()
        .filter(|&rva| {
            pe.find_function(rva)
                .map(|f| !fn_rdata_starts_with(pe, f, b"expression-picker"))
                .unwrap_or(true)
        })
        .max_by_key(|&rva| {
            pe.find_function(rva)
                .map(|f| {
                    direct_callees(pe, f)
                        .into_iter()
                        .filter(|c| apps_callees.contains(c))
                        .count()
                })
                .unwrap_or(0)
        })
}

fn solve_composer_gift_mount_render(
    pe: &PeImage,
    xrefs: &FxHashMap<u16, Vec<RdataXref>>,
) -> Option<u32> {
    let by_mount = funcs_for_tag(pe, xrefs, STR_GIFT_BUTTON_MOUNT);
    let by_wrap = funcs_for_tag(pe, xrefs, STR_GIFT_BUTTON_WRAP);
    let both = intersect_funcs(&by_mount, &by_wrap);
    both.into_iter()
        .next()
        .or_else(|| by_mount.into_iter().next())
        .or_else(|| by_wrap.into_iter().next())
}

fn solve_mana_icon_into_any(
    pe: &PeImage,
    xref_index: &TextXrefIndex,
    mana_cx_theme: Option<u32>,
) -> Option<u32> {
    for &site_rva in xref_index.mana_icon_into_any_sites() {
        let Some(f) = pe.find_function(site_rva) else {
            continue;
        };
        if !(80..=256).contains(&f.len()) {
            continue;
        }
        let ordered = direct_callees_ordered(pe, f);
        if let (Some(cx_theme), Some(&first_callee)) = (mana_cx_theme, ordered.first()) {
            if let Some(cf) = pe.find_function(first_callee) {
                if direct_callees(pe, cf).contains(&cx_theme) {
                    return Some(f.begin_rva);
                }
            }
        } else {
            return Some(f.begin_rva);
        }
    }
    None
}

fn solve_http_typing_poll(pe: &PeImage, xrefs: &FxHashMap<u16, Vec<RdataXref>>) -> Option<u32> {
    let by_route = funcs_for_tag(pe, xrefs, STR_TYPING_ROUTE);
    let by_failed = funcs_for_tag(pe, xrefs, STR_TYPING_FAILED);
    let both = intersect_funcs(&by_route, &by_failed);
    both.into_iter()
        .next()
        .or_else(|| by_route.into_iter().next())
        .or_else(|| by_failed.into_iter().next())
}

fn is_gpui_app_refresh_windows_fn(pe: &PeImage, rva: u32) -> bool {
    let Some(f) = pe.find_function(rva) else {
        return false;
    };
    if !(80..=320).contains(&f.len()) {
        return false;
    }
    let Some(code) = pe.function_bytes(f) else {
        return false;
    };
    let mut dec = Decoder::with_ip(64, code, f.begin_rva as u64, DecoderOptions::NONE);
    let mut saw_effect_tag_2 = false;
    let mut saw_off_120 = false;
    let mut saw_off_138 = false;
    while dec.can_decode() {
        let instr = dec.decode();
        if instr.mnemonic() == Mnemonic::Mov
            && instr.op0_kind() == OpKind::Memory
            && instr.op1_kind() == OpKind::Immediate16
            && instr.immediate(1) == 2
        {
            saw_effect_tag_2 = true;
        }
        if instr.mnemonic() == Mnemonic::Mov
            && instr.op0_kind() == OpKind::Register
            && instr.op1_kind() == OpKind::Memory
        {
            match instr.memory_displacement64() {
                0x120 => saw_off_120 = true,
                0x138 => saw_off_138 = true,
                _ => {}
            }
        }
    }
    saw_effect_tag_2 && saw_off_120 && saw_off_138
}

fn solve_gpui_app_refresh_windows(pe: &PeImage, mana_theme_update: u32) -> Option<u32> {
    let theme_fn = pe.find_function(mana_theme_update)?;
    for c1 in direct_callees(pe, theme_fn) {
        if is_gpui_app_refresh_windows_fn(pe, c1) {
            return Some(c1);
        }
        let Some(f1) = pe.find_function(c1) else {
            continue;
        };
        if !(150..=1200).contains(&f1.len()) {
            continue;
        }
        for c2 in direct_callees(pe, f1) {
            if is_gpui_app_refresh_windows_fn(pe, c2) {
                return Some(c2);
            }
        }
    }
    None
}

fn is_gpui_svg_new_fn(pe: &PeImage, rva: u32) -> bool {
    let Some(f) = pe.find_function(rva) else {
        return false;
    };
    if !(40..=160).contains(&f.len()) {
        return false;
    }
    let Some(code) = pe.function_bytes(f) else {
        return false;
    };
    let mut dec = Decoder::with_ip(64, code, f.begin_rva as u64, DecoderOptions::NONE);
    let mut saw_500_neg1 = false;
    let mut ff_disps = 0usize;
    while dec.can_decode() {
        let instr = dec.decode();
        if instr.mnemonic() == Mnemonic::Mov && instr.op0_kind() == OpKind::Memory {
            let disp = instr.memory_displacement64();
            if disp == 0x500
                && matches!(instr.op1_kind(), OpKind::Immediate32 | OpKind::Immediate32to64)
                && (instr.immediate(1) as u32) == 0xFFFF_FFFF
            {
                saw_500_neg1 = true;
            }
            if (0x540..=0x5A0).contains(&disp)
                && instr.op1_kind() == OpKind::Immediate8
                && instr.immediate(1) == 0xFF
            {
                ff_disps += 1;
            }
        }
    }
    saw_500_neg1 && ff_disps >= 3
}

fn is_gpui_svg_into_any_fn(pe: &PeImage, rva: u32) -> bool {
    let Some(f) = pe.find_function(rva) else {
        return false;
    };
    if !(35..=140).contains(&f.len()) {
        return false;
    }
    let Some(code) = pe.function_bytes(f) else {
        return false;
    };
    let mut dec = Decoder::with_ip(64, code, f.begin_rva as u64, DecoderOptions::NONE);
    let mut saw_svg_size_5a8 = false;
    let mut calls = 0usize;
    while dec.can_decode() {
        let instr = dec.decode();
        if instr.mnemonic() == Mnemonic::Call {
            calls += 1;
        }
        if instr.mnemonic() == Mnemonic::Mov
            && instr.op0_kind() == OpKind::Register
            && matches!(instr.op0_register(), Register::R8D | Register::R8)
            && matches!(
                instr.op1_kind(),
                OpKind::Immediate32 | OpKind::Immediate32to64
            )
            && instr.immediate(1) == 0x5A8
        {
            saw_svg_size_5a8 = true;
        }
    }
    saw_svg_size_5a8 && (1..=3).contains(&calls)
}

fn solve_gpui_svg_helpers(
    pe: &PeImage,
    xrefs: &FxHashMap<u16, Vec<RdataXref>>,
    div_new: u32,
    div_set_id_str: Option<u32>,
) -> (Option<u32>, Option<u32>) {
    let cands = funcs_for_tag(pe, xrefs, STR_SEND_MESSAGE);
    for rva in cands {
        let Some(f) = pe.find_function(rva) else {
            continue;
        };
        if !(500..=2500).contains(&f.len()) {
            continue;
        }
        let cs = direct_callees(pe, f);
        if !cs.contains(&div_new) {
            continue;
        }
        if let Some(set_id) = div_set_id_str {
            if !cs.contains(&set_id) {
                continue;
            }
        }
        let svg_new = cs.iter().copied().find(|&c| is_gpui_svg_new_fn(pe, c));
        let mut svg_into_any = None;
        for &c in &cs {
            if is_gpui_svg_into_any_fn(pe, c) {
                svg_into_any = Some(c);
                break;
            }
            if let Some(cf) = pe.find_function(c) {
                if (60..=200).contains(&cf.len()) {
                    if let Some(&first) = direct_callees_ordered(pe, cf).first() {
                        if is_gpui_svg_into_any_fn(pe, first) {
                            svg_into_any = Some(first);
                            break;
                        }
                    }
                }
            }
        }
        if svg_new.is_some() && svg_into_any.is_some() {
            return (svg_new, svg_into_any);
        }
    }
    (None, None)
}

fn solve_text_style_debug_fmt(pe: &PeImage, xrefs: &FxHashMap<u16, Vec<RdataXref>>) -> Option<u32> {
    for rva in funcs_for_tag(pe, xrefs, STR_TEXT_STYLE_REFINEMENT) {
        let Some(f) = pe.find_function(rva) else {
            continue;
        };
        if (500..=2500).contains(&f.len()) && fn_rdata_starts_with(pe, f, b"TextStyleRefinement") {
            return Some(rva);
        }
    }
    None
}

fn find_mana_palette_get_token_candidates(
    pe: &PeImage,
    xrefs: &FxHashMap<u16, Vec<RdataXref>>,
) -> Vec<u32> {
    let a = funcs_for_tag(pe, xrefs, STR_PALETTE_TIMEBAR_BG);
    let b = funcs_for_tag(pe, xrefs, STR_PALETTE_LAUNCHER_CARD);
    intersect_funcs(&a, &b)
        .into_iter()
        .filter(|&rva| {
            pe.find_function(rva)
                .map(|f| f.len() >= 10_000 && direct_callees(pe, f).len() <= 3)
                .unwrap_or(false)
        })
        .collect()
}

fn resolve_mana_palette_token_and_size(
    pe: &PeImage,
    candidates: &[u32],
    batch_callers: &FxHashMap<u32, Vec<u32>>,
) -> Option<(u32, usize)> {
    for &cand_rva in candidates {
        let Some(callers) = batch_callers.get(&cand_rva) else {
            continue;
        };
        for &caller in callers {
            let Some(f) = pe.find_function(caller) else {
                continue;
            };
            if !(100..=260).contains(&f.len()) || direct_callees(pe, f).len() > 5 {
                continue;
            }
            let Some(code) = pe.function_bytes(f) else {
                continue;
            };
            let mut dec = Decoder::with_ip(64, code, f.begin_rva as u64, DecoderOptions::NONE);
            let mut r8_imm = None;
            while dec.can_decode() {
                let instr = dec.decode();
                if instr.mnemonic() == Mnemonic::Mov
                    && instr.op0_kind() == OpKind::Register
                    && matches!(instr.op0_register(), Register::R8D | Register::R8)
                    && matches!(
                        instr.op1_kind(),
                        OpKind::Immediate32 | OpKind::Immediate32to64 | OpKind::Immediate8to64
                    )
                {
                    let v = instr.immediate(1) as usize;
                    if (2048..=8192).contains(&v) {
                        r8_imm = Some(v);
                    }
                } else if instr.mnemonic() == Mnemonic::Call {
                    if let Some(sz) = r8_imm {
                        if instr.near_branch64() as u32 != cand_rva {
                            return Some((cand_rva, sz));
                        }
                    }
                }
            }
        }
    }
    None
}

fn extract_interactivity_elem_id_offset(pe: &PeImage, div_set_id_str_rva: u32) -> Option<usize> {
    let f = pe.find_function(div_set_id_str_rva)?;
    let code = pe.function_bytes(f)?;
    let mut dec = Decoder::with_ip(64, code, f.begin_rva as u64, DecoderOptions::NONE);
    while dec.can_decode() {
        let instr = dec.decode();
        if instr.mnemonic() == Mnemonic::Cmp
            && instr.op0_kind() == OpKind::Memory
            && instr.op1_kind() == OpKind::Immediate8
            && instr.immediate(1) == 0xFF
        {
            let disp = instr.memory_displacement64() as usize;
            if (0x300..=0x480).contains(&disp) {
                return Some(disp);
            }
        }
    }
    None
}

fn extract_nonstack_lea_disp(pe: &PeImage, fn_rva: u32, min_d: usize, max_d: usize) -> Option<usize> {
    let f = pe.find_function(fn_rva)?;
    let code = pe.function_bytes(f)?;
    let mut dec = Decoder::with_ip(64, code, f.begin_rva as u64, DecoderOptions::NONE);
    while dec.can_decode() {
        let instr = dec.decode();
        if instr.mnemonic() == Mnemonic::Lea
            && instr.op1_kind() == OpKind::Memory
            && !matches!(instr.memory_base(), Register::RSP | Register::RBP | Register::RIP)
        {
            let disp = instr.memory_displacement64() as usize;
            if (min_d..=max_d).contains(&disp) {
                return Some(disp);
            }
        }
    }
    None
}

fn solve_div_set_tooltip(
    pe: &PeImage,
    tooltip_hover_fns: &[u32],
    batch_callers: &FxHashMap<u32, Vec<u32>>,
) -> Option<(u32, usize)> {
    let mut found = tooltip_hover_fns
        .iter()
        .filter_map(|hover| batch_callers.get(hover))
        .flatten()
        .filter_map(|&rva| {
            let callees = direct_callees_ordered(pe, pe.find_function(rva)?);
            let &[_, read_options, hover] = callees.as_slice() else {
                return None;
            };
            let is_tooltip = tooltip_hover_fns.contains(&hover);
            is_tooltip.then_some((rva, read_options))
        });
    let (set_tooltip, read_options) = found.next()?;
    if found.next().is_some() {
        return None;
    }
    Some((set_tooltip, r8_struct_size(pe, read_options)?))
}

fn r8_struct_size(pe: &PeImage, rva: u32) -> Option<usize> {
    let code = pe.function_bytes(pe.find_function(rva)?)?;
    let mut dec = Decoder::with_ip(64, code, rva as u64, DecoderOptions::NONE);
    let mut end = 0;
    while dec.can_decode() {
        let instr = dec.decode();
        if instr.memory_base() == Register::R8 {
            let disp = instr.memory_displacement64() as usize;
            end = end.max(disp + instr.memory_size().size());
        }
    }
    (end > 0).then_some(end.next_multiple_of(8))
}

fn solve_div_set_label(
    pe: &PeImage,
    mana_text_rva: u32,
    div_set_text_rva: u32,
) -> Option<u32> {
    let f = pe.find_function(mana_text_rva)?;
    let text_disp = extract_nonstack_lea_disp(pe, div_set_text_rva, 0x80, 0x300);
    for callee in direct_callees(pe, f) {
        if callee == div_set_text_rva {
            continue;
        }
        let Some(cf) = pe.find_function(callee) else {
            continue;
        };
        if !(130..=190).contains(&cf.len()) || !is_div_set_text_like(pe, cf) {
            continue;
        }
        let label_disp = extract_nonstack_lea_disp(pe, callee, 0x80, 0x200);
        if label_disp.is_some() && label_disp != text_disp {
            return Some(callee);
        }
    }
    None
}

fn is_div_set_text_like(pe: &PeImage, f: RuntimeFunction) -> bool {
    let Some(code) = pe.function_bytes(f) else {
        return false;
    };
    let mut dec = Decoder::with_ip(64, code, f.begin_rva as u64, DecoderOptions::NONE);
    let mut saw_div_88 = false;
    let mut saw_ff = false;
    let mut saw_19 = false;
    while dec.can_decode() {
        let instr = dec.decode();
        if instr.mnemonic() == Mnemonic::Mov
            && instr.op0_kind() == OpKind::Register
            && matches!(instr.op0_register(), Register::R8D | Register::R8)
            && matches!(
                instr.op1_kind(),
                OpKind::Immediate32 | OpKind::Immediate32to64 | OpKind::Immediate8to64
            )
            && (64..=512).contains(&instr.immediate(1))
        {
            saw_div_88 = true;
        }
        if instr.mnemonic() == Mnemonic::Cmp && instr.op1_kind() == OpKind::Immediate8 {
            match instr.immediate(1) {
                0xFF => saw_ff = true,
                0x19 => saw_19 = true,
                _ => {}
            }
        }
    }
    saw_div_88 && saw_ff && saw_19
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct WindowRedrawFns {
    refresh: u32,
    notify_next_frame: u32,
    invalidator_off: usize,
    dirty_off: usize,
    view_stack_len_off: usize,
    app_windows_off: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct WindowRefreshMatch {
    rva: u32,
    set_dirty: u32,
    invalidator_off: usize,
    refreshing_off: usize,
    dirty_off: usize,
}

fn is_window_field_offset(disp: usize) -> bool {
    (0x2000..=0x5800).contains(&disp)
}

fn leaving_jump_target(instr: &iced_x86::Instruction, f: RuntimeFunction) -> Option<u32> {
    if instr.mnemonic() != Mnemonic::Jmp || instr.op0_kind() != OpKind::NearBranch64 {
        return None;
    }
    let target = instr.near_branch64() as u32;
    (target < f.begin_rva || target >= f.end_rva).then_some(target)
}

fn invalidator_dirty_byte_offset(pe: &PeImage, rva: u32) -> Option<usize> {
    let f = pe.find_function(rva)?;
    if f.begin_rva != rva || !(200..=480).contains(&f.len()) {
        return None;
    }
    let code = pe.function_bytes(f)?;
    let mut dec = Decoder::with_ip(64, code, f.begin_rva as u64, DecoderOptions::NONE);
    let mut set = Vec::new();
    let mut cleared = Vec::new();
    while dec.can_decode() {
        let instr = dec.decode();
        if instr.mnemonic() != Mnemonic::Mov
            || instr.op0_kind() != OpKind::Memory
            || instr.op1_kind() != OpKind::Immediate8
            || matches!(instr.memory_base(), Register::RSP | Register::RBP)
        {
            continue;
        }
        let disp = instr.memory_displacement64() as usize;
        match instr.immediate(1) {
            1 if disp < 0x100 => set.push(disp),
            0 if disp < 0x100 => cleared.push(disp),
            _ => {}
        }
    }
    set.into_iter().find(|d| cleared.contains(d))
}

fn match_window_refresh(pe: &PeImage, f: RuntimeFunction) -> Option<WindowRefreshMatch> {
    if !(56..=120).contains(&f.len()) {
        return None;
    }
    let code = pe.function_bytes(f)?;
    memmem::find(code, &0x7FFF_FFFF_FFFF_FFFFu64.to_le_bytes())?;
    let mut dec = Decoder::with_ip(64, code, f.begin_rva as u64, DecoderOptions::NONE);
    let mut invalidator_off = None;
    let mut refreshing_off = None;
    while dec.can_decode() {
        let instr = dec.decode();
        if let Some(target) = leaving_jump_target(&instr, f) {
            return Some(WindowRefreshMatch {
                rva: f.begin_rva,
                set_dirty: target,
                invalidator_off: invalidator_off?,
                refreshing_off: refreshing_off?,
                dirty_off: invalidator_dirty_byte_offset(pe, target)?,
            });
        }
        let disp = instr.memory_displacement64() as usize;
        let touches_window = (0..instr.op_count())
            .any(|i| instr.op_kind(i) == OpKind::Memory)
            && !instr.is_ip_rel_memory_operand()
            && is_window_field_offset(disp);
        if !touches_window {
            continue;
        }
        let is_mov = instr.mnemonic() == Mnemonic::Mov;
        if is_mov
            && invalidator_off.is_none()
            && instr.op0_kind() == OpKind::Register
            && instr.memory_base() == Register::RCX
        {
            invalidator_off = Some(disp);
        } else if is_mov
            && refreshing_off.is_none()
            && instr.op1_kind() == OpKind::Immediate8
            && instr.immediate(1) == 1
        {
            refreshing_off = Some(disp);
        } else {
            return None;
        }
    }
    None
}

fn queues_next_frame_callback(pe: &PeImage, rva: u32, invalidator_off: usize) -> bool {
    let Some(f) = pe.find_function(rva) else {
        return false;
    };
    if f.begin_rva != rva || !(200..=800).contains(&f.len()) {
        return false;
    }
    let Some(code) = pe.function_bytes(f) else {
        return false;
    };
    let mut dec = Decoder::with_ip(64, code, f.begin_rva as u64, DecoderOptions::NONE);
    let mut wakes_platform = false;
    let mut takes_invalidator = false;
    while dec.can_decode() {
        let instr = dec.decode();
        let has_mem = (0..instr.op_count()).any(|i| instr.op_kind(i) == OpKind::Memory);
        if has_mem && instr.memory_displacement64() == 0x210 {
            wakes_platform = true;
        }
        if (instr.mnemonic() == Mnemonic::Lea
            && instr.memory_displacement64() as usize == invalidator_off)
            || (instr.mnemonic() == Mnemonic::Add
                && matches!(
                    instr.op1_kind(),
                    OpKind::Immediate32 | OpKind::Immediate32to64
                )
                && instr.immediate(1) as usize == invalidator_off)
        {
            takes_invalidator = true;
        }
    }
    wakes_platform && takes_invalidator
}

fn extract_window_request_frame_candidate(
    pe: &PeImage,
    f: RuntimeFunction,
) -> Option<(u32, usize)> {
    if !(40..=80).contains(&f.len()) {
        return None;
    }
    let code = pe.function_bytes(f)?;
    let mut dec = Decoder::with_ip(64, code, f.begin_rva as u64, DecoderOptions::NONE);
    let mut len_off = None;
    let mut loads_base = false;
    while dec.can_decode() {
        let instr = dec.decode();
        if instr.mnemonic() == Mnemonic::Mov
            && instr.op0_kind() == OpKind::Register
            && instr.op1_kind() == OpKind::Memory
            && instr.memory_base() == Register::RCX
        {
            let disp = instr.memory_displacement64() as usize;
            match len_off {
                None if is_window_field_offset(disp) => len_off = Some(disp),
                Some(len) if len.checked_sub(8) == Some(disp) => loads_base = true,
                _ => {}
            }
        } else if let Some(target) = leaving_jump_target(&instr, f) {
            let len = len_off.filter(|_| loads_base)?;
            return Some((target, len));
        }
    }
    None
}

fn match_app_window_list(
    pe: &PeImage,
    f: RuntimeFunction,
    refresh: &WindowRefreshMatch,
) -> Option<usize> {
    let code = pe.function_bytes(f)?;
    let mut flag_store = (refresh.refreshing_off as u32).to_le_bytes().to_vec();
    flag_store.push(1);
    memmem::find(code, &flag_store)?;
    let mut dec = Decoder::with_ip(64, code, f.begin_rva as u64, DecoderOptions::NONE);
    let mut recent: Vec<iced_x86::Instruction> = Vec::new();
    let mut flagged = false;
    while dec.can_decode() {
        let instr = dec.decode();
        if instr.mnemonic() == Mnemonic::Mov
            && instr.op0_kind() == OpKind::Memory
            && instr.op1_kind() == OpKind::Immediate8
            && instr.immediate(1) == 1
            && instr.memory_displacement64() as usize == refresh.refreshing_off
        {
            flagged = true;
        } else if instr.mnemonic() == Mnemonic::Call
            && instr.op0_kind() == OpKind::NearBranch64
            && flagged
        {
            flagged = false;
            if instr.near_branch64() as u32 == refresh.set_dirty {
                if let Some(off) = window_list_walk_offset(&recent) {
                    return Some(off);
                }
            }
        }
        recent.push(instr);
        if recent.len() > 48 {
            recent.remove(0);
        }
    }
    None
}

fn window_list_walk_offset(recent: &[iced_x86::Instruction]) -> Option<usize> {
    let shift = recent.iter().rposition(|i| {
        i.mnemonic() == Mnemonic::Shl
            && i.op1_kind() == OpKind::Immediate8
            && i.immediate(1) == 4
    })?;
    let loads: Vec<(Register, usize)> = recent[shift.saturating_sub(12)..recent.len()]
        .iter()
        .filter(|i| {
            i.mnemonic() == Mnemonic::Mov
                && i.op0_kind() == OpKind::Register
                && i.op1_kind() == OpKind::Memory
                && !matches!(i.memory_base(), Register::RSP | Register::RBP | Register::RIP)
        })
        .map(|i| (i.memory_base(), i.memory_displacement64() as usize))
        .filter(|&(_, disp)| (0x40..0x1000).contains(&disp))
        .collect();
    loads
        .windows(2)
        .find(|w| w[0].0 == w[1].0 && w[1].1 == w[0].1 + 8)
        .map(|w| w[0].1)
}

fn solve_window_redraw(pe: &PeImage, xref_index: &TextXrefIndex) -> Option<WindowRedrawFns> {
    PDATA_SWEEP_PASSES.fetch_add(1, Ordering::Relaxed);
    let (refreshes, request_candidates): (Vec<WindowRefreshMatch>, Vec<(u32, usize)>) = (0..pe
        .pdata_count())
        .into_par_iter()
        .fold(
            || (Vec::new(), Vec::new()),
            |(mut refs, mut reqs), i| {
                if let Some(f) = pe.pdata_entry(i) {
                    if f.end_rva > f.begin_rva {
                        let len = f.len();
                        if (56..=120).contains(&len) {
                            if let Some(m) = match_window_refresh(pe, f) {
                                refs.push(m);
                            }
                        }
                        if (40..=80).contains(&len) {
                            if let Some(cand) = extract_window_request_frame_candidate(pe, f) {
                                reqs.push(cand);
                            }
                        }
                    }
                }
                (refs, reqs)
            },
        )
        .reduce(
            || (Vec::new(), Vec::new()),
            |(mut refs_a, mut reqs_a), (refs_b, reqs_b)| {
                refs_a.extend(refs_b);
                reqs_a.extend(reqs_b);
                (refs_a, reqs_a)
            },
        );

    let [refresh] = refreshes.as_slice() else {
        return None;
    };

    let mut requests: Vec<(u32, usize)> = request_candidates
        .into_iter()
        .filter(|&(target, _)| queues_next_frame_callback(pe, target, refresh.invalidator_off))
        .collect();
    requests.sort_unstable();
    requests.dedup();
    let &[(notify_next_frame, view_stack_len_off)] = requests.as_slice() else {
        return None;
    };

    let callers = find_direct_callers_batch(pe, xref_index, &[refresh.set_dirty]);
    let mut window_lists: Vec<usize> = callers
        .get(&refresh.set_dirty)
        .map_or(&[][..], Vec::as_slice)
        .par_iter()
        .filter_map(|&rva| pe.find_function(rva))
        .filter(|f| f.len() >= 200)
        .filter_map(|f| match_app_window_list(pe, f, refresh))
        .collect();
    window_lists.sort_unstable();
    window_lists.dedup();
    let &[app_windows_off] = window_lists.as_slice() else {
        return None;
    };

    Some(WindowRedrawFns {
        refresh: refresh.rva,
        notify_next_frame,
        invalidator_off: refresh.invalidator_off,
        dirty_off: refresh.dirty_off,
        view_stack_len_off,
        app_windows_off,
    })
}

fn match_window_content_mask_at(text: &[u8], shift: usize) -> Option<usize> {
    const SEARCH_AFTER: usize = 64;
    // `shl r64, 4`
    let is_shift = shift >= 24
        && matches!(text[shift - 1], 0x48 | 0x49)
        && text.get(shift + 1).is_some_and(|m| (0xE0..=0xE7).contains(m))
        && text.get(shift + 2) == Some(&4);
    if !is_shift {
        return None;
    }
    let ptr_off = window_field(&text[shift - 8..shift - 1], 0x8B)?;
    // `jz` is two bytes long, or six if the other branch is far away.
    let jump = if text[shift - 10] == 0x74 {
        shift - 10
    } else if text[shift - 14..shift - 12] == [0x0F, 0x84] {
        shift - 14
    } else {
        return None;
    };
    let is_test = matches!(text[jump - 3], 0x48..=0x4D) && text[jump - 2] == 0x85;
    if !is_test {
        return None;
    }
    let len_off = window_field(&text[jump - 10..jump - 3], 0x8B)?;
    if ptr_off + 8 != len_off {
        return None;
    }
    let after = &text[shift..text.len().min(shift + SEARCH_AFTER)];
    let fields: Vec<usize> = after
        .windows(7)
        .filter_map(|code| window_field(code, 0x8D))
        .collect();
    fields.iter().any(|f| fields.contains(&(f + 4))).then_some(len_off)
}

fn solve_window_content_mask_indexed(xref_index: &TextXrefIndex) -> Option<usize> {
    let mut found = None;
    for &len_off in xref_index.window_content_mask_offs() {
        if *found.get_or_insert(len_off) != len_off {
            return None;
        }
    }
    found
}

/// Where a window keeps the length of its stack of clip rectangles. Everything that paints asks
/// for the last of them, or takes the whole viewport if there is none:
///
/// ```text
/// mov  len, [window+LEN]
/// test len, len
/// jz   viewport
/// mov  ptr, [window+LEN-8]
/// shl  len, 4
/// ...
/// viewport:
/// lea  a, [window+VIEWPORT]
/// lea  b, [window+VIEWPORT+4]
/// ```
#[cfg(test)]
fn solve_window_content_mask(text: &[u8]) -> Option<usize> {
    let mut found = None;
    for shift in memchr::memchr_iter(0xC1, text) {
        let Some(len_off) = match_window_content_mask_at(text, shift) else {
            continue;
        };
        if *found.get_or_insert(len_off) != len_off {
            return None;
        }
    }
    found
}

const CLICKABLE_TYPE: &[u8] = b"mana_gpui::components::clickable::Clickable";
const MAX_CLICKABLE_SIZE: usize = 0x800;

struct TitleBarLocators {
    render: u32,
    button: u32,
    update_state: u32,
    occlude: u32,
    into_any: u32,
    push_child: u32,
    clickable_size: usize,
    on_click_off: usize,
    no_drag_off: usize,
    update_icon: usize,
}

fn solve_title_bar(
    pe: &PeImage,
    xrefs: &FxHashMap<u16, Vec<RdataXref>>,
) -> Option<TitleBarLocators> {
    let render = funcs_for_tag(pe, xrefs, STR_UPDATE_BOUNCE);
    let &[render] = render.as_slice() else {
        return None;
    };
    let f = pe.find_function(render)?;
    let site_in = |tag: u16| {
        let sites = xrefs.get(&tag)?.iter().map(|xref| xref.site_rva);
        sites.filter(|site| (f.begin_rva..f.end_rva).contains(site)).min()
    };
    let update_state = solve_update_state(pe, f, site_in(STR_UPDATE_BOUNCE)?)?;
    let ready = read_ready_button(pe, f, site_in(STR_UPDATE_DOWNLOADED)?)?;
    let &[button, occlude, _, .., on_click, into_any] = ready.calls.as_slice() else {
        return None;
    };
    if !fn_rdata_starts_with(pe, pe.find_function(into_any)?, CLICKABLE_TYPE) {
        return None;
    }
    let size = ready.clickable_size;
    let on_click_off = stored_pointer_pair(pe, on_click, size)?;
    let push_child = solve_clickable_push_child(pe, button, size)?;
    (ready.no_drag_off < size).then_some(TitleBarLocators {
        render,
        button,
        update_state,
        occlude,
        into_any,
        push_child,
        clickable_size: size,
        on_click_off,
        no_drag_off: ready.no_drag_off,
        update_icon: ready.icon,
    })
}

fn solve_hitbox_offset(pe: &PeImage, occlude: u32) -> Option<usize> {
    let code = pe.function_bytes(pe.find_function(occlude)?)?;
    let mut dec = Decoder::with_ip(64, code, occlude as u64, DecoderOptions::NONE);
    let mut found = None;
    while dec.can_decode() {
        let instr = dec.decode();
        if instr.mnemonic() == Mnemonic::Mov
            && instr.memory_base() == Register::RAX
            && instr.op1_kind() == OpKind::Immediate8
            && found.replace(instr.memory_displacement64() as usize).is_some()
        {
            return None;
        }
    }
    found
}

fn solve_scroll_fields(pe: &PeImage, xref_index: &TextXrefIndex) -> Option<(usize, usize)> {
    let &[(at, scroll_offset)] = xref_index.scroll_clamp_hits() else {
        return None;
    };
    let clamp = pe.find_function(pe.text.virtual_address + at as u32)?;
    let code = pe.function_bytes(clamp)?;
    let mut dec = Decoder::with_ip(64, code, clamp.begin_rva as u64, DecoderOptions::NONE);
    let mut content_size = None;
    while dec.can_decode() {
        let instr = dec.decode();
        let reads_size = instr.mnemonic() == Mnemonic::Movsd
            && instr.op1_kind() == OpKind::Memory
            && !matches!(instr.memory_base(), Register::RSP | Register::RBP | Register::RIP);
        let field = instr.memory_displacement64() as usize;
        if reads_size
            && INTERACTIVITY_FIELDS.contains(&field)
            && content_size.replace(field).is_some_and(|other| other != field)
        {
            return None;
        }
    }
    Some((scroll_offset, content_size?))
}

fn match_scroll_clamp_at(text: &[u8], cmp: usize) -> Option<(usize, usize)> {
    const MAX_GAP: usize = 12;
    let is_borrow_check = cmp > 0
        && matches!(text[cmp - 1], 0x48 | 0x49)
        && matches!(text.get(cmp + 1..cmp + 4), Some([0x78..=0x7F, 0x10, 0]));
    if !is_borrow_check {
        return None;
    }
    let (handle, _) = checked_field_before(text, cmp - 1)?;
    (0..=MAX_GAP.min(handle)).find_map(|gap| checked_field_before(text, handle - gap))
}

#[cfg(test)]
fn find_scroll_clamp(text: &[u8]) -> Option<(usize, usize)> {
    let mut found = None;
    for cmp in memchr::memchr_iter(0x83, text) {
        let Some(offset) = match_scroll_clamp_at(text, cmp) else {
            continue;
        };
        if found.replace(offset).is_some() {
            return None;
        }
    }
    found
}

fn checked_field_before(text: &[u8], end: usize) -> Option<(usize, usize)> {
    let before = text.get(..end)?;
    let code = match before {
        [code @ .., 0x74, _] | [code @ .., 0x0F, 0x84, _, _, _, _] => code,
        _ => return None,
    };
    let [.., 0x48 | 0x4C, 0x8B, modrm, a, b, c, d, 0x48 | 0x4D, 0x85, _] = code else {
        return None;
    };
    let field = u32::from_le_bytes([*a, *b, *c, *d]) as usize;
    let is_rcx_field = modrm & 0xC7 == 0x81 && INTERACTIVITY_FIELDS.contains(&field);
    is_rcx_field.then_some((code.len() - 10, field))
}

fn solve_update_state(pe: &PeImage, f: RuntimeFunction, before: u32) -> Option<u32> {
    let code = pe.slice_rva(f.begin_rva, (before - f.begin_rva) as usize)?;
    let mut dec = Decoder::with_ip(64, code, f.begin_rva as u64, DecoderOptions::NONE);
    let mut called = None;
    let mut since_call = 0;
    let mut found = None;
    while dec.can_decode() {
        let instr = dec.decode();
        since_call += 1;
        if instr.mnemonic() == Mnemonic::Call && instr.op0_kind() == OpKind::NearBranch64 {
            called = Some(instr.near_branch64() as u32);
            since_call = 0;
        } else if instr.mnemonic() == Mnemonic::Cmp
            && instr.op0_register() == Register::AL
            && instr.op1_kind() == OpKind::Immediate8
            && instr.immediate(1) == 0xFF
            && since_call <= 3
        {
            found = called;
        }
    }
    found
}

const BUTTON_ARGS_ON_STACK: &[u64] = &[0x20, 0x28, 0x30, 0x38, 0x40, 0x48, 0x58, 0x60, 0x70];
const BUTTON_FIXED_ARGS: &[(u64, u32)] = &[(0x38, 1), (0x48, 0), (0x60, 2)];

struct ReadyButton {
    calls: Vec<u32>,
    icon: usize,
    clickable_size: usize,
    no_drag_off: usize,
}

fn read_ready_button(pe: &PeImage, f: RuntimeFunction, from: u32) -> Option<ReadyButton> {
    let code = pe.slice_rva(from, (f.end_rva - from) as usize)?;
    let mut dec = Decoder::with_ip(64, code, from as u64, DecoderOptions::NONE);
    let mut calls = Vec::new();
    let mut args = Vec::new();
    let mut fixed_args = Vec::new();
    let mut icon = None;
    let mut clickable_size = None;
    let mut no_drag_off = None;
    while dec.can_decode() {
        let instr = dec.decode();
        match instr.mnemonic() {
            Mnemonic::Jmp => break,
            Mnemonic::Call if icon.is_some() => calls.push(instr.near_branch64() as u32),
            Mnemonic::Mov if instr.memory_base() == Register::RSP && calls.is_empty() => {
                args.push(instr.memory_displacement64());
                if instr.op1_kind() == OpKind::Immediate32 {
                    fixed_args.push((instr.memory_displacement64(), instr.immediate32()));
                }
            }
            Mnemonic::Mov if instr.op0_kind() == OpKind::Register => match instr.op0_register() {
                Register::R9W => icon = Some(instr.immediate(1) as usize),
                Register::R8D if calls.len() == 2 => {
                    clickable_size = Some(instr.immediate(1) as usize);
                }
                _ => {}
            },
            Mnemonic::Mov
                if calls.len() == 2
                    && instr.op1_kind() == OpKind::Register
                    && instr.op1_register().is_gpr8()
                    && !matches!(instr.memory_base(), Register::RBP | Register::RSP) =>
            {
                no_drag_off = Some(instr.memory_displacement64() as usize);
            }
            _ => {}
        }
    }
    args.sort_unstable();
    fixed_args.sort_unstable();
    if args != BUTTON_ARGS_ON_STACK || fixed_args != BUTTON_FIXED_ARGS {
        return None;
    }
    Some(ReadyButton {
        calls,
        icon: icon?,
        clickable_size: clickable_size
            .filter(|size| (0x100..=MAX_CLICKABLE_SIZE).contains(size))?,
        no_drag_off: no_drag_off?,
    })
}

fn stored_pointer_pair(pe: &PeImage, rva: u32, size: usize) -> Option<usize> {
    let code = pe.function_bytes(pe.find_function(rva)?)?;
    let mut dec = Decoder::with_ip(64, code, rva as u64, DecoderOptions::NONE);
    let mut stored = Vec::new();
    while dec.can_decode() {
        let instr = dec.decode();
        if instr.mnemonic() == Mnemonic::Mov
            && instr.op0_kind() == OpKind::Memory
            && instr.op1_kind() == OpKind::Register
            && instr.op1_register().is_gpr64()
            && !matches!(instr.memory_base(), Register::RBP | Register::RSP)
        {
            stored.push(instr.memory_displacement64() as usize);
        }
    }
    let mut pairs = stored.windows(2).filter(|pair| pair[1] == pair[0] + 8);
    let off = pairs.next()?[0];
    (pairs.next().is_none() && off + 16 <= size).then_some(off)
}

fn solve_clickable_push_child(pe: &PeImage, button: u32, size: usize) -> Option<u32> {
    let helpers = direct_callees(pe, pe.find_function(button)?);
    let mut found: Vec<u32> = helpers
        .iter()
        .filter_map(|&rva| pe.find_function(rva))
        .flat_map(|f| direct_callees(pe, f))
        .chain(helpers.iter().copied())
        .filter_map(|rva| child_push_in(pe, rva, size))
        .collect();
    found.sort_unstable();
    found.dedup();
    let &[push_child] = found.as_slice() else {
        return None;
    };
    Some(push_child)
}

fn child_push_in(pe: &PeImage, rva: u32, size: usize) -> Option<u32> {
    let f = pe
        .find_function(rva)
        .filter(|f| f.begin_rva == rva && f.len() <= 0x80)?;
    let copies_clickable = [&[0x41, 0xB8][..], &(size as u32).to_le_bytes()].concat();
    memmem::find(pe.function_bytes(f)?, &copies_clickable)?;
    let &[_, push, _] = direct_callees_ordered(pe, f).as_slice() else {
        return None;
    };
    let code = pe.slice_rva(push, 8)?;
    (code[..3] == [0x48, 0x81, 0xC1] && code[7] == 0xE9).then_some(push)
}

const TOAST_SIZE: usize = 0x80;

struct ToastLocators {
    new: u32,
    show_for: u32,
    finish_update: u32,
    borrow_drop: u32,
    pending_updates_off: usize,
    kind_off: usize,
    id_off: usize,
}

/// Discord tells you that an image was saved with a toast, and ends that function with
/// `Toast::new(message)`, setting its kind, and `show_toast(window, toast, app)`. The variant
/// that also takes how long to show it is the other small function that calls the same one.
fn solve_toast(
    pe: &PeImage,
    xref_index: &TextXrefIndex,
    xrefs: &FxHashMap<u16, Vec<RdataXref>>,
) -> Option<ToastLocators> {
    // movups xmm0, [rdx+70h]: the last 16 bytes of the 80h that both copy.
    const COPIES_TOAST: &[u8] = &[0x0F, 0x10, 0x42, 0x70];
    const STORES_THREE_SECONDS: &[u8] = &[0xA0, 0, 0, 0, 3, 0, 0, 0];
    const STORES_SECONDS_ARG: &[u8] = &[0x4C, 0x89, 0x84, 0x24, 0xA0, 0, 0, 0];
    const STORES_NANOS_ARG: &[u8] = &[0x44, 0x89, 0x8C, 0x24, 0xA8, 0, 0, 0];
    let has = |code: &[u8], needle: &[u8]| memmem::find(code, needle).is_some();

    let image_saved = funcs_for_tag(pe, xrefs, STR_TOAST_IMAGE_SAVED);
    let &[image_saved] = image_saved.as_slice() else {
        return None;
    };
    let (new, show, kind_off) = last_toast_calls(pe, pe.find_function(image_saved)?)?;

    let show_fn = pe.find_function(show).filter(|f| f.begin_rva == show)?;
    let show_code = pe.function_bytes(show_fn)?;
    if !has(show_code, COPIES_TOAST) || !has(show_code, STORES_THREE_SECONDS) {
        return None;
    }
    let core = direct_callees(pe, show_fn);
    let &[core] = core.as_slice() else {
        return None;
    };
    let show_for: Vec<u32> = find_direct_callers_batch(pe, xref_index, &[core])
        .remove(&core)?
        .into_iter()
        .filter(|&rva| {
            let code = pe.find_function(rva).and_then(|f| pe.function_bytes(f));
            code.is_some_and(|code| {
                [COPIES_TOAST, STORES_SECONDS_ARG, STORES_NANOS_ARG]
                    .iter()
                    .all(|needle| has(code, needle))
            })
        })
        .collect();
    let &[show_for] = show_for.as_slice() else {
        return None;
    };
    let (finish_update, pending_updates_off) = solve_app_finish_update(pe, xref_index)?;
    Some(ToastLocators {
        new,
        show_for,
        finish_update,
        borrow_drop: solve_app_borrow_drop(pe, xref_index)?,
        pending_updates_off,
        kind_off,
        id_off: toast_id_offset(pe.slice_rva(new, 48)?)?,
    })
}

/// `Toast::new`, `show_toast`, and where the kind is written in between.
fn last_toast_calls(pe: &PeImage, f: RuntimeFunction) -> Option<(u32, u32, usize)> {
    let code = pe.function_bytes(f)?;
    let mut dec = Decoder::with_ip(64, code, f.begin_rva as u64, DecoderOptions::NONE);
    let mut calls = Vec::new();
    let mut byte_written = None;
    while dec.can_decode() {
        let instr = dec.decode();
        if instr.mnemonic() == Mnemonic::Call && instr.op0_kind() == OpKind::NearBranch64 {
            calls.push((instr.near_branch64() as u32, byte_written.take()));
        } else if instr.mnemonic() == Mnemonic::Mov
            && instr.op0_kind() == OpKind::Memory
            && instr.op1_kind() == OpKind::Register
            && instr.op1_register().is_gpr8()
        {
            byte_written = Some(instr.memory_displacement64() as usize);
        }
    }
    let &[.., (new, _), (show, Some(kind_off))] = calls.as_slice() else {
        return None;
    };
    (kind_off < TOAST_SIZE).then_some((new, show, kind_off))
}

/// `Toast::new` starts without an icon (FFFFh) and without an id (tag FFh).
fn toast_id_offset(code: &[u8]) -> Option<usize> {
    let mut dec = Decoder::with_ip(64, code, 0, DecoderOptions::NONE);
    let mut has_icon = false;
    let mut id_off = None;
    while dec.can_decode() {
        let instr = dec.decode();
        if instr.mnemonic() == Mnemonic::Ret {
            return id_off.filter(|off| has_icon && off + 24 <= TOAST_SIZE);
        }
        if instr.mnemonic() != Mnemonic::Mov || instr.op0_kind() != OpKind::Memory {
            continue;
        }
        match instr.op1_kind() {
            OpKind::Immediate32 if instr.immediate(1) == 0xFFFF => has_icon = true,
            OpKind::Immediate8 if instr.immediate(1) == 0xFF => {
                id_off = Some(instr.memory_displacement64() as usize);
            }
            _ => {}
        }
    }
    None
}

/// Ends an update of the app. The last one to end runs everything that was queued meanwhile:
///
/// ```text
/// mov  rax, [app+PENDING]
/// cmp  rax, 1
/// jne  done
/// call flush_effects
/// mov  rax, [app+PENDING]
/// done:
/// dec  rax
/// mov  [app+PENDING], rax
/// ```
fn solve_app_finish_update(pe: &PeImage, xref_index: &TextXrefIndex) -> Option<(u32, usize)> {
    const LEN: usize = 52;
    let mut found = None;
    for &rva in xref_index.app_finish_update_sites() {
        let Some(code) = pe.slice_rva(rva, LEN) else {
            continue;
        };
        let pending: [u8; 4] = [code[11], code[12], code[13], code[14]];
        let is_match = code[15..20] == [0x48, 0x83, 0xF8, 0x01, 0x75]
            && code[21..25] == [0x48, 0x89, 0xF1, 0xE8]
            && code[29..32] == [0x48, 0x8B, 0x86]
            && code[32..36] == pending
            && code[36..42] == [0x48, 0xFF, 0xC8, 0x48, 0x89, 0x86]
            && code[42..46] == pending
            && code[46..] == [0x48, 0x83, 0xC4, 0x20, 0x5E, 0xC3];
        if is_match && found.replace((rva, pending)).is_some() {
            return None;
        }
    }
    let (rva, pending) = found?;
    let off = u32::from_le_bytes(pending) as usize;
    (off % 8 == 0 && (0x40..0x4000).contains(&off)).then_some((rva, off))
}

/// Gives the borrowed App back. First it wakes the tasks that wanted the App meanwhile:
///
/// ```text
/// call wake_waiting_tasks
/// mov  rax, [guard]
/// mov  rax, [rax+8]
/// inc  qword ptr [rax]
/// ```
fn solve_app_borrow_drop(pe: &PeImage, xref_index: &TextXrefIndex) -> Option<u32> {
    const START_LEN: usize = 23;
    const END: &[u8] = &[
        0x90, 0x48, 0x8B, 0x45, 0xF0, 0x48, 0x8B, 0x40, 0x08, 0x48, 0xFF, 0x00, 0x48, 0x83, 0xC4,
        0x30, 0x5D, 0xC3,
    ];
    let copies: Vec<(u32, u32)> = xref_index
        .app_borrow_drop_sites()
        .iter()
        .copied()
        .filter_map(|rva| {
            let tail = pe.slice_rva(rva.wrapping_add(START_LEN as u32), 4 + END.len())?;
            let (call, rest) = tail.split_first_chunk::<4>()?;
            let after_call = rva + START_LEN as u32 + 4;
            rest.starts_with(END)
                .then(|| (rva, after_call.wrapping_add_signed(i32::from_le_bytes(*call))))
        })
        .collect();
    // The compiler left the same function in there more than once.
    let &(rva, wake) = copies.first()?;
    copies.iter().all(|&(_, other)| other == wake).then_some(rva)
}

/// The offset in a `mov` or `lea` that is just a register and an offset into a window.
fn window_field(code: &[u8], opcode: u8) -> Option<usize> {
    let &[rex, op, modrm, a, b, c, d] = code else {
        return None;
    };
    let offset = u32::from_le_bytes([a, b, c, d]) as usize;
    let has_only_offset = modrm >> 6 == 2 && modrm & 7 != 4;
    (matches!(rex, 0x48..=0x4F) && op == opcode && has_only_offset && is_window_field_offset(offset))
        .then_some(offset)
}

fn measure_rdx_struct_copy_size(pe: &PeImage, wrap_rva: u32) -> Option<usize> {
    let f = pe.find_function(wrap_rva)?;
    let code = pe.function_bytes(f)?;
    let mut dec = Decoder::with_ip(64, code, f.begin_rva as u64, DecoderOptions::NONE);
    let mut max_end = 0usize;
    while dec.can_decode() {
        let instr = dec.decode();
        if instr.op1_kind() == OpKind::Memory && instr.memory_base() == Register::RDX {
            let disp = instr.memory_displacement64() as usize;
            if disp < 0x100 {
                let width = match instr.mnemonic() {
                    Mnemonic::Movups | Mnemonic::Movaps | Mnemonic::Movdqu | Mnemonic::Movdqa => 16,
                    _ => 8,
                };
                max_end = max_end.max(disp + width);
            }
        }
    }
    if max_end >= 16 { Some(max_end) } else { None }
}

fn resolve_slot_direct_target(pe: &PeImage, slot_va: u64) -> Option<u32> {
    if slot_va <= pe.image_base {
        return None;
    }
    let text_start = pe.text.virtual_address;
    let text_end = text_start.saturating_add(pe.text.virtual_size);
    let rva = (slot_va - pe.image_base) as u32;
    if rva < text_start || rva >= text_end {
        return None;
    }
    if let Some(tb) = pe.slice_rva(rva, 5) {
        if tb[0] == 0xE9 {
            let disp = i32::from_le_bytes([tb[1], tb[2], tb[3], tb[4]]);
            let target = (rva + 5).wrapping_add(disp as u32);
            if target >= text_start && target < text_end {
                return Some(target);
            }
        }
    }
    Some(rva)
}

fn solve_view_element_direct(
    pe: &PeImage,
    xrefs: &FxHashMap<u16, Vec<RdataXref>>,
    str_tag: u16,
    min_direct_len: u32,
) -> Option<(u32, usize, usize)> {
    let rdata_start = pe.rdata.virtual_address;
    let rdata_end = rdata_start.saturating_add(pe.rdata.virtual_size);

    for wrap_rva in funcs_for_tag(pe, xrefs, str_tag) {
        let Some(wf) = pe.find_function(wrap_rva) else {
            continue;
        };
        if !(110..=250).contains(&wf.len()) {
            continue;
        }
        let wrap_callees = direct_callees(pe, wf);
        if wrap_callees.len() > 3 {
            continue;
        }
        let wrap_copy_bytes = measure_rdx_struct_copy_size(pe, wrap_rva).unwrap_or(0);

        for mount_rva in wrap_callees {
            let Some(mf) = pe.find_function(mount_rva) else {
                continue;
            };
            if !(350..=600).contains(&mf.len()) {
                continue;
            }
            let Some(mcode) = pe.function_bytes(mf) else {
                continue;
            };
            let mut mdec = Decoder::with_ip(64, mcode, mf.begin_rva as u64, DecoderOptions::NONE);
            let mut vt_outer: Option<(u32, usize)> = None;
            while mdec.can_decode() {
                let instr = mdec.decode();
                if instr.mnemonic() == Mnemonic::Lea && instr.is_ip_rel_memory_operand() {
                    let vt = instr.ip_rel_memory_address() as u32;
                    if vt >= rdata_start && vt < rdata_end {
                        let sz = pe.read_u64_rva(vt + 0x08).unwrap_or(0);
                        let align = pe.read_u64_rva(vt + 0x10).unwrap_or(0);
                        if align == 8 && (0x200..=0x1000).contains(&sz) {
                            vt_outer = Some((vt, sz as usize));
                        }
                    }
                }
            }
            let Some((vt, vt_outer_size)) = vt_outer else {
                continue;
            };
            let Some(slot4_va) = pe.read_u64_rva(vt + 0x20) else {
                continue;
            };
            let Some(layout_rva) = resolve_slot_direct_target(pe, slot4_va) else {
                continue;
            };
            let Some(lf) = pe.find_function(layout_rva) else {
                continue;
            };
            if !(450..=800).contains(&lf.len()) {
                continue;
            }
            for ve_render_rva in direct_callees(pe, lf) {
                let Some(vf) = pe.find_function(ve_render_rva) else {
                    continue;
                };
                if !(350..=550).contains(&vf.len()) {
                    continue;
                }
                let Some(vcode) = pe.function_bytes(vf) else {
                    continue;
                };
                let mut vdec =
                    Decoder::with_ip(64, vcode, vf.begin_rva as u64, DecoderOptions::NONE);
                while vdec.can_decode() {
                    let instr = vdec.decode();
                    if instr.mnemonic() == Mnemonic::Lea && instr.is_ip_rel_memory_operand() {
                        let cvt = instr.ip_rel_memory_address() as u32;
                        if cvt < rdata_start || cvt >= rdata_end {
                            continue;
                        }
                        let csz = pe.read_u64_rva(cvt + 0x08).unwrap_or(u64::MAX);
                        let cal = pe.read_u64_rva(cvt + 0x10).unwrap_or(0);
                        if csz != 8 || cal != 8 {
                            continue;
                        }
                        let Some(thk_va) = pe.read_u64_rva(cvt + 0x20) else {
                            continue;
                        };
                        let Some(thk_rva) = resolve_slot_direct_target(pe, thk_va) else {
                            continue;
                        };
                        let Some(tf) = pe.find_function(thk_rva) else {
                            continue;
                        };
                        if tf.len() >= min_direct_len {
                            return Some((thk_rva, vt_outer_size, wrap_copy_bytes));
                        }
                        if !(70..=280).contains(&tf.len()) {
                            continue;
                        }
                        let best = direct_callees(pe, tf)
                            .into_iter()
                            .filter_map(|c| {
                                let cf = pe.find_function(c)?;
                                if cf.len() >= min_direct_len {
                                    Some((c, cf.len()))
                                } else {
                                    None
                                }
                            })
                            .max_by_key(|&(_, len)| len);
                        if let Some((direct_rva, _)) = best {
                            return Some((direct_rva, vt_outer_size, wrap_copy_bytes));
                        }
                    }
                }
            }
        }
    }
    None
}

fn solve_view_element_components(
    pe: &PeImage,
    xrefs: &FxHashMap<u16, Vec<RdataXref>>,
    table: &mut LocatorTable,
) {
    let mut base_switch: Option<(usize, usize)> = None;
    if let Some((sw_rva, sw_vt_sz, sw_copy)) =
        solve_view_element_direct(pe, xrefs, STR_VE_SWITCH_INDICATOR, 2000)
    {
        if !table.rvas.contains_key(RVA_MANA_SWITCH) {
            table.rvas.insert(RVA_MANA_SWITCH.to_owned(), sw_rva as u64);
        }
        let sw_desc_sz = if sw_copy > 0 { sw_copy } else { 48 };
        table
            .struct_offsets
            .insert(OFF_MANA_SWITCH_DESC_SIZE.to_owned(), sw_desc_sz);
        base_switch = Some((sw_vt_sz, sw_desc_sz));
    }

    let derive_desc_sz = |vt_sz: usize, fallback_copy: usize| -> Option<usize> {
        if let Some((base_vt, base_desc)) = base_switch {
            let delta = vt_sz as isize - base_vt as isize;
            let sz = base_desc as isize + delta;
            if sz > 0 && sz <= 2048 {
                return Some(sz as usize);
            }
        }
        if fallback_copy > 0 {
            Some(fallback_copy)
        } else {
            None
        }
    };

    let specs: &[(u16, &str, Option<&str>, u32)] = &[
        (
            STR_VE_CHECKBOX_INDICATOR,
            RVA_MANA_CHECKBOX,
            Some(OFF_MANA_CHECKBOX_DESC_SIZE),
            2000,
        ),
        (
            STR_VE_RADIO_INDICATOR,
            RVA_MANA_RADIO,
            Some(OFF_MANA_RADIO_DESC_SIZE),
            2000,
        ),
        (
            STR_VE_PROGRESS_BAR,
            RVA_LEY_PROGRESS_BAR,
            Some(OFF_LEY_PROGRESS_BAR_DESC_SIZE),
            2000,
        ),
        (
            STR_VE_SPINNER,
            RVA_LEY_SPINNER,
            Some(OFF_LEY_SPINNER_DESC_SIZE),
            2000,
        ),
        (STR_VE_TOOLTIP, RVA_LEY_TOOLTIP, None, 200),
        (STR_VE_MANA_ICON, RVA_MANA_ICON, None, 2000),
    ];

    for &(tag, rva_key, off_key_opt, min_len) in specs {
        if let Some((rva, vt_sz, copy_sz)) = solve_view_element_direct(pe, xrefs, tag, min_len) {
            table.rvas.insert(rva_key.to_owned(), rva as u64);
            if let Some(off_key) = off_key_opt {
                if let Some(desc_sz) = derive_desc_sz(vt_sz, copy_sz) {
                    table.struct_offsets.insert(off_key.to_owned(), desc_sz);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_mask_is_solved_only_if_all_places_agree() {
        fn read_mask(len_off: u32, has_long_jump: bool) -> Vec<u8> {
            let field = |code: [u8; 3], offset: u32| [&code[..], &offset.to_le_bytes()].concat();
            let jump: &[u8] = if has_long_jump {
                &[0x0F, 0x84, 0x40, 0, 0, 0]
            } else {
                &[0x74, 0x12]
            };
            [
                &[0x90; 24][..],
                &field([0x48, 0x8B, 0x87], len_off),
                &[0x48, 0x85, 0xC0],
                jump,
                &field([0x48, 0x8B, 0x8F], len_off - 8),
                &[0x48, 0xC1, 0xE0, 0x04, 0x90, 0x90],
                &field([0x48, 0x8D, 0x87], 0x3C20),
                &field([0x48, 0x8D, 0x8F], 0x3C24),
            ]
            .concat()
        }

        let mut text = [read_mask(0x2E70, false), read_mask(0x2E70, true)].concat();
        assert_eq!(solve_window_content_mask(&text), Some(0x2E70));
        text.extend(read_mask(0x2E88, false));
        assert_eq!(solve_window_content_mask(&text), None);
        assert_eq!(solve_window_content_mask(&[0xC1, 0xE0, 0x04]), None);
    }

    #[test]
    fn scroll_offset_is_solved_only_if_one_place_matches() {
        let field = |modrm: u8, offset: u32| {
            [&[0x4C, 0x8B, modrm][..], &offset.to_le_bytes(), &[0x4D, 0x85, 0xFF]].concat()
        };
        let clamp = |has_long_jump: bool| {
            let jump: &[u8] = if has_long_jump {
                &[0x0F, 0x84, 0x9E, 0, 0, 0]
            } else {
                &[0x74, 0x12]
            };
            [
                &[0x90; 8][..],
                &field(0xB9, 0x470),
                jump,
                &[0x48, 0x89, 0xD6, 0x48, 0x89, 0xCF],
                &field(0xA9, 0x458),
                jump,
                &[0x49, 0x83, 0x7D, 0x10, 0],
            ]
            .concat()
        };
        assert_eq!(find_scroll_clamp(&clamp(false)), Some((8, 0x470)));
        assert_eq!(find_scroll_clamp(&clamp(true)), Some((8, 0x470)));
        assert_eq!(find_scroll_clamp(&clamp(true).repeat(2)), None);
        assert_eq!(find_scroll_clamp(&[0x49, 0x83, 0x7D, 0x10, 0]), None);
    }

    #[test]
    fn resolved_caps_fail_closed_when_descriptor_or_div_size_drifts() {
        let mut table = LocatorTable::default();
        for &k in sunrise_abi::CANONICAL_RVA_KEYS {
            table.rvas.insert(k.to_owned(), 0x1000);
        }
        for &k in sunrise_abi::CANONICAL_GLOBAL_KEYS {
            table.globals.insert(k.to_owned(), 0x2000);
        }
        table.struct_offsets.insert(OFF_WINDOW_ELEM_ID_STACK.to_owned(), 0x3c60);
        table.struct_offsets.insert(OFF_DIV_SIZE.to_owned(), 136);
        table.struct_offsets.insert(OFF_INTERACTIVITY_SIZE.to_owned(), 1272);
        table.struct_offsets.insert(OFF_DIV_CHILDREN.to_owned(), 64);
        table.struct_offsets.insert(OFF_WINDOW_INVALIDATOR.to_owned(), 0x3980);
        table.struct_offsets.insert(OFF_INVALIDATOR_DIRTY.to_owned(), 0x71);
        table.struct_offsets.insert(OFF_WINDOW_VIEW_STACK_LEN.to_owned(), 0x2e40);
        table.struct_offsets.insert(OFF_APP_WINDOWS.to_owned(), 0x108);
        table.struct_offsets.insert(OFF_TOOLTIP_OPTIONS_SIZE.to_owned(), 256);
        table.struct_offsets.insert(OFF_MANA_PALETTE_SIZE.to_owned(), 3012);
        table.struct_offsets.insert(OFF_MANA_SWITCH_DESC_SIZE.to_owned(), 48);
        table.struct_offsets.insert(OFF_MANA_CHECKBOX_DESC_SIZE.to_owned(), 56);
        table.struct_offsets.insert(OFF_MANA_RADIO_DESC_SIZE.to_owned(), 88);
        table.struct_offsets.insert(OFF_LEY_PROGRESS_BAR_DESC_SIZE.to_owned(), 192);
        table.struct_offsets.insert(OFF_LEY_SPINNER_DESC_SIZE.to_owned(), 144);
        table.style_map.struct_size = 640;
        table.style_map.interactivity_style_ptr_offset = 0x448;
        table.style_map.fields.insert("display".to_owned(), 631);
        table.style_map.text_struct_size = 208;
        table.style_map.text_fields.insert("color".to_owned(), 0x88);

        let caps = compute_resolved_caps(&table);
        assert!(caps.contains(SunriseCaps::MANA_SWITCH));
        assert!(!caps.contains(SunriseCaps::MANA_CHECKBOX));
        assert!(!caps.contains(SunriseCaps::LEY_TOOLTIP));
        assert!(caps.contains(SunriseCaps::SETTINGS_PAGE));

        table.struct_offsets.insert(OFF_DIV_SIZE.to_owned(), 1024);
        let degraded = compute_resolved_caps(&table);
        assert!(!degraded.contains(SunriseCaps::NATIVE_DIV_SPLICE));
        assert!(!degraded.contains(SunriseCaps::SETTINGS_PAGE));
    }

    static TEST_SCAN_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn legacy_lea_sites(
        pe: &PeImage,
        is_wanted: impl Fn(u32) -> bool + Sync,
    ) -> Vec<(u32, u32)> {
        let text = pe.text_bytes();
        let text_va = pe.text.virtual_address;
        let chunk_size = 4 * 1024 * 1024;
        let num_chunks = text.len().div_ceil(chunk_size);

        (0..num_chunks)
            .into_par_iter()
            .flat_map_iter(|cidx| {
                let start = cidx * chunk_size;
                let end = (start + chunk_size + 16).min(text.len());
                let valid_limit = (start + chunk_size).min(text.len()) - start;
                let slice = &text[start..end];
                let mut local = Vec::new();
                for pos in memchr::memchr_iter(0x8D, slice) {
                    if pos == 0 || pos >= valid_limit || pos + 6 > slice.len() {
                        continue;
                    }
                    let rex = slice[pos - 1];
                    if rex != 0x48 && rex != 0x4C {
                        continue;
                    }
                    if (slice[pos + 1] & 0xC7) != 0x05 {
                        continue;
                    }
                    let disp = i32::from_le_bytes([
                        slice[pos + 2],
                        slice[pos + 3],
                        slice[pos + 4],
                        slice[pos + 5],
                    ]);
                    let site_rva = text_va + (start + pos - 1) as u32;
                    let tgt = (site_rva + 7).wrapping_add(disp as u32);
                    if is_wanted(tgt) {
                        local.push((site_rva, tgt));
                    }
                }
                local
            })
            .collect()
    }

    fn legacy_find_direct_callers_batch(
        pe: &PeImage,
        targets: &[u32],
    ) -> FxHashMap<u32, Vec<u32>> {
        let mut result: FxHashMap<u32, Vec<u32>> = FxHashMap::default();
        if targets.is_empty() {
            return result;
        }
        let target_set: FxHashSet<u32> = targets.iter().copied().collect();
        let text = pe.text_bytes();
        let text_va = pe.text.virtual_address;
        let chunk_size = 4 * 1024 * 1024;
        let num_chunks = text.len().div_ceil(chunk_size);

        let partials: Vec<Vec<(u32, u32)>> = (0..num_chunks)
            .into_par_iter()
            .map(|cidx| {
                let start = cidx * chunk_size;
                let end = (start + chunk_size + 8).min(text.len());
                let valid_limit = (start + chunk_size).min(text.len()) - start;
                let slice = &text[start..end];
                let mut hits = Vec::new();
                for pos in memchr::memchr_iter(0xE8, slice) {
                    if pos >= valid_limit || pos + 5 > slice.len() {
                        continue;
                    }
                    let disp = i32::from_le_bytes([
                        slice[pos + 1],
                        slice[pos + 2],
                        slice[pos + 3],
                        slice[pos + 4],
                    ]);
                    let site = text_va + (start + pos) as u32;
                    let target = (site + 5).wrapping_add(disp as u32);
                    if target_set.contains(&target) {
                        hits.push((target, site));
                    }
                }
                hits
            })
            .collect();

        for chunk_hits in partials {
            for (target, site) in chunk_hits {
                if let Some(f) = pe.find_function(site) {
                    result.entry(target).or_default().push(f.begin_rva);
                }
            }
        }
        for callers in result.values_mut() {
            callers.sort_unstable();
            callers.dedup();
        }
        result
    }

    struct SyntheticPeFixture {
        _file: tempfile::NamedTempFile,
        path: std::path::PathBuf,
        rdata_targets: Vec<u32>,
        data_target: u32,
        func_rvas: Vec<u32>,
    }

    fn build_synthetic_pe_fixture() -> SyntheticPeFixture {
        // Multi-chunk .text (> 4 MiB) to exercise parallel chunked Rayon indexing.
        let text_raw_off: u32 = 0x1000;
        let text_size: u32 = 4 * 1024 * 1024 + 0x4000;
        let text_va: u32 = 0x1000;

        let rdata_raw_off: u32 = text_raw_off + text_size;
        let rdata_size: u32 = 0x4000;
        let rdata_va: u32 = text_va + text_size;

        let data_raw_off: u32 = rdata_raw_off + rdata_size;
        let data_size: u32 = 0x1000;
        let data_va: u32 = rdata_va + rdata_size;

        let pdata_raw_off: u32 = data_raw_off + data_size;
        let pdata_raw_size: u32 = 0x1000;
        let pdata_vsize: u32 = 6 * 12;
        let pdata_va: u32 = data_va + data_size;

        let size_of_image = pdata_va + pdata_raw_size;
        let mut buf = vec![0u8; (pdata_raw_off + pdata_raw_size) as usize];

        buf[0..2].copy_from_slice(&0x5A4Du16.to_le_bytes());
        let e_lfanew: usize = 0x80;
        buf[0x3C..0x40].copy_from_slice(&(e_lfanew as u32).to_le_bytes());
        buf[e_lfanew..e_lfanew + 4].copy_from_slice(&0x0000_4550u32.to_le_bytes());
        let coff = e_lfanew + 4;
        buf[coff..coff + 2].copy_from_slice(&0x8664u16.to_le_bytes());
        buf[coff + 2..coff + 4].copy_from_slice(&4u16.to_le_bytes());
        let opt_size: u16 = 0xF0;
        buf[coff + 16..coff + 18].copy_from_slice(&opt_size.to_le_bytes());

        let opt = coff + 20;
        buf[opt..opt + 2].copy_from_slice(&0x020Bu16.to_le_bytes());
        buf[opt + 16..opt + 20].copy_from_slice(&text_va.to_le_bytes());
        buf[opt + 24..opt + 32].copy_from_slice(&0x1_4000_0000u64.to_le_bytes());
        buf[opt + 56..opt + 60].copy_from_slice(&size_of_image.to_le_bytes());
        buf[opt + 108..opt + 112].copy_from_slice(&16u32.to_le_bytes());

        let sections: [(&[u8; 8], u32, u32, u32, u32, u32); 4] = [
            (b".text\0\0\0", text_size, text_va, text_size, text_raw_off, 0x6000_0020),
            (b".rdata\0\0", rdata_size, rdata_va, rdata_size, rdata_raw_off, 0x4000_0040),
            (b".data\0\0\0", data_size, data_va, data_size, data_raw_off, 0xC000_0040),
            (b".pdata\0\0", pdata_vsize, pdata_va, pdata_raw_size, pdata_raw_off, 0x4000_0040),
        ];
        let sec_table = opt + opt_size as usize;
        for (i, &(name, vsize, va, rsize, roff, chars)) in sections.iter().enumerate() {
            let off = sec_table + i * 40;
            buf[off..off + 8].copy_from_slice(name);
            buf[off + 8..off + 12].copy_from_slice(&vsize.to_le_bytes());
            buf[off + 12..off + 16].copy_from_slice(&va.to_le_bytes());
            buf[off + 16..off + 20].copy_from_slice(&rsize.to_le_bytes());
            buf[off + 20..off + 24].copy_from_slice(&roff.to_le_bytes());
            buf[off + 36..off + 40].copy_from_slice(&chars.to_le_bytes());
        }

        // Write anchor strings into .rdata (repeated twice to exercise flat_map paths).
        let anchors: &[&[u8]] = &[
            b"call isn't bound to an account window; using the first account",
            b"sharing-popout-switch",
            b"mark-folder-read",
            b"user-volume",
            b"Image failed to load.",
            b"struct GuildRecord with ",
        ];
        let mut rdata_cursor = 0x100usize;
        let mut rdata_targets = Vec::new();
        for &anchor in anchors {
            for _ in 0..2 {
                let raw = rdata_raw_off as usize + rdata_cursor;
                buf[raw..raw + anchor.len()].copy_from_slice(anchor);
                rdata_targets.push(rdata_va + rdata_cursor as u32);
                rdata_cursor = (rdata_cursor + anchor.len() + 16) & !15;
            }
        }
        let data_target = data_va + 0x40;

        // Place functions in both chunk 0 and chunk 1.
        let func_offsets: [u32; 6] = [
            0x0000_0100,
            0x0000_0300,
            0x0000_0500,
            0x003F_FE00, // near end of chunk 0
            0x0040_0100, // in chunk 1
            0x0040_0300, // in chunk 1
        ];
        let func_len: u32 = 0x100;
        let func_rvas: Vec<u32> = func_offsets.iter().map(|&off| text_va + off).collect();

        for (i, &f_va) in func_rvas.iter().enumerate() {
            let pd_off = pdata_raw_off as usize + i * 12;
            buf[pd_off..pd_off + 4].copy_from_slice(&f_va.to_le_bytes());
            buf[pd_off + 4..pd_off + 8].copy_from_slice(&(f_va + func_len).to_le_bytes());
            buf[pd_off + 8..pd_off + 12].copy_from_slice(&0u32.to_le_bytes());
        }

        let emit_lea = |buf: &mut [u8], f_off: u32, cur: u32, rex: u8, reg: u8, target: u32| {
            let site_rva = text_va + f_off + cur;
            let raw = (text_raw_off + f_off + cur) as usize;
            let disp = target.wrapping_sub(site_rva + 7) as i32;
            buf[raw] = rex;
            buf[raw + 1] = 0x8D;
            buf[raw + 2] = 0x05 | ((reg & 7) << 3);
            buf[raw + 3..raw + 7].copy_from_slice(&disp.to_le_bytes());
        };
        let emit_call = |buf: &mut [u8], f_off: u32, cur: u32, target: u32| {
            let site_rva = text_va + f_off + cur;
            let raw = (text_raw_off + f_off + cur) as usize;
            let disp = target.wrapping_sub(site_rva + 5) as i32;
            buf[raw] = 0xE8;
            buf[raw + 1..raw + 5].copy_from_slice(&disp.to_le_bytes());
        };

        // Emit valid LEAs (0x48 and 0x4C) to .rdata, .data, .text, plus an out-of-section decoy.
        emit_lea(&mut buf, func_offsets[0], 0x10, 0x48, 0, rdata_targets[0]);
        emit_lea(&mut buf, func_offsets[0], 0x20, 0x4C, 2, rdata_targets[1]);
        emit_lea(&mut buf, func_offsets[1], 0x10, 0x48, 1, rdata_targets[0]);
        emit_lea(&mut buf, func_offsets[2], 0x10, 0x4C, 3, data_target);
        emit_lea(&mut buf, func_offsets[3], 0x10, 0x48, 0, func_rvas[0]);
        emit_lea(&mut buf, func_offsets[4], 0x10, 0x4C, 4, rdata_targets[0]);
        emit_lea(&mut buf, func_offsets[4], 0x20, 0x48, 5, rdata_targets[2]);
        emit_lea(&mut buf, func_offsets[5], 0x10, 0x48, 0, 0x7FFF_0000); // out-of-section decoy

        // Emit direct CALLs (including duplicate calls from same caller & cross-chunk calls).
        emit_call(&mut buf, func_offsets[0], 0x40, func_rvas[1]);
        emit_call(&mut buf, func_offsets[0], 0x50, func_rvas[1]); // duplicate caller
        emit_call(&mut buf, func_offsets[2], 0x40, func_rvas[1]);
        emit_call(&mut buf, func_offsets[3], 0x40, func_rvas[4]);
        emit_call(&mut buf, func_offsets[4], 0x40, func_rvas[1]);
        emit_call(&mut buf, func_offsets[5], 0x40, func_rvas[4]);
        emit_call(&mut buf, func_offsets[5], 0x50, 0x7FFF_1234); // out-of-section decoy
        // Call from an address outside any .pdata function to verify lazy .pdata filtering.
        emit_call(&mut buf, 0x0000_0900, 0x10, func_rvas[1]);

        let file = tempfile::NamedTempFile::new().expect("create temp PE");
        fs::write(file.path(), &buf).expect("write temp PE");
        let path = file.path().to_path_buf();
        SyntheticPeFixture {
            _file: file,
            path,
            rdata_targets,
            data_target,
            func_rvas,
        }
    }

    #[test]
    fn text_xref_index_matches_legacy_linear_scanners() {
        let _guard = TEST_SCAN_LOCK.lock().unwrap();
        let fixture = build_synthetic_pe_fixture();
        let pe = PeImage::open_readonly(&fixture.path).expect("open synthetic PE");

        let target_rdata: FxHashMap<u32, Vec<u16>> = FxHashMap::default();
        let bloom = [0u64; BLOOM_WORDS];
        let (_xrefs, xref_index) = harvest_text_xrefs(&pe, &target_rdata, &bloom);

        // Single-target LEA equivalence (.rdata, .data, .text, and miss).
        let single_targets = [
            fixture.rdata_targets[0],
            fixture.rdata_targets[1],
            fixture.rdata_targets[2],
            fixture.data_target,
            fixture.func_rvas[0],
            fixture.rdata_targets[5], // unreferenced
        ];
        for target in single_targets {
            let expected: Vec<u32> = legacy_lea_sites(&pe, |t| t == target)
                .into_iter()
                .map(|(site, _)| site)
                .collect();
            let actual = rdata_lea_sites(&xref_index, target);
            assert_eq!(actual, expected, "LEA mismatch for target {target:#x}");
        }

        // Multi-target LEA equivalence (including duplicate target inputs).
        let multi_targets = [
            fixture.rdata_targets[0],
            fixture.rdata_targets[2],
            fixture.data_target,
            fixture.func_rvas[0],
            fixture.rdata_targets[0],
        ];
        let multi_set: FxHashSet<u32> = multi_targets.iter().copied().collect();
        let expected_multi = legacy_lea_sites(&pe, |t| multi_set.contains(&t));
        let actual_multi = lea_sites(&xref_index, multi_targets);
        assert_eq!(actual_multi, expected_multi);
        assert!(!actual_multi.is_empty());

        // Direct caller batch equivalence (including duplicates, non-.pdata sites, and misses).
        let call_targets = [
            fixture.func_rvas[1],
            fixture.func_rvas[4],
            fixture.func_rvas[5], // uncalled
            fixture.func_rvas[1], // duplicate target
        ];
        let expected_callers = legacy_find_direct_callers_batch(&pe, &call_targets);
        let actual_callers = find_direct_callers_batch(&pe, &xref_index, &call_targets);
        assert_eq!(actual_callers, expected_callers);
        assert_eq!(
            actual_callers.get(&fixture.func_rvas[1]).map(Vec::as_slice),
            Some(&[fixture.func_rvas[0], fixture.func_rvas[2], fixture.func_rvas[4]][..]),
        );
        assert_eq!(
            actual_callers.get(&fixture.func_rvas[4]).map(Vec::as_slice),
            Some(&[fixture.func_rvas[3], fixture.func_rvas[5]][..]),
        );
        assert!(!actual_callers.contains_key(&fixture.func_rvas[5]));
    }

    #[test]
    fn resolve_binary_with_report_runs_single_text_xref_pass() {
        let _guard = TEST_SCAN_LOCK.lock().unwrap();
        let fixture = build_synthetic_pe_fixture();
        let cache_dir = tempfile::tempdir().expect("tempdir");
        let cache_path = cache_dir.path().join("locators.cache.json");

        let reloc_before = crate::pe::reloc_scan_pass_count();
        let rdata_anchor_before = RDATA_ANCHOR_SCAN_PASSES.load(Ordering::Relaxed);
        let text_xref_before = TEXT_XREF_SCAN_PASSES.load(Ordering::Relaxed);
        let pdata_before = PDATA_SWEEP_PASSES.load(Ordering::Relaxed);
        let text_bytes_before = text_bytes_access_count();
        let rdata_bytes_before = rdata_bytes_access_count();

        let cold = resolve_binary_with_report(&fixture.path, Some(&cache_path), None, None)
            .expect("cold resolve");

        let reloc_after_cold = crate::pe::reloc_scan_pass_count();
        let rdata_anchor_after_cold = RDATA_ANCHOR_SCAN_PASSES.load(Ordering::Relaxed);
        let text_xref_after_cold = TEXT_XREF_SCAN_PASSES.load(Ordering::Relaxed);
        let pdata_after_cold = PDATA_SWEEP_PASSES.load(Ordering::Relaxed);
        let text_bytes_after_cold = text_bytes_access_count();
        let rdata_bytes_after_cold = rdata_bytes_access_count();
        let stage34_text = LAST_STAGE34_TEXT_SCANS.load(Ordering::Relaxed);
        let stage34_rdata = LAST_STAGE34_RDATA_SCANS.load(Ordering::Relaxed);

        assert!(!cold.cache_hit);
        assert_eq!(
            reloc_after_cold - reloc_before,
            1,
            "cold resolve must run exactly 1 Stage 1 .reloc scan"
        );
        assert_eq!(
            rdata_anchor_after_cold - rdata_anchor_before,
            1,
            "cold resolve must run exactly 1 Stage 1 .rdata anchor scan"
        );
        assert_eq!(
            text_xref_after_cold - text_xref_before,
            1,
            "cold resolve must run exactly 1 Stage 2 .text xref+pattern pass"
        );
        assert_eq!(
            pdata_after_cold - pdata_before,
            1,
            "cold resolve must run exactly 1 fused .pdata sweep"
        );
        assert_eq!(
            text_bytes_after_cold - text_bytes_before,
            1,
            "cold resolve must touch full .text bytes only once (Stage 2)"
        );
        assert_eq!(
            rdata_bytes_after_cold - rdata_bytes_before,
            1,
            "cold resolve must touch full .rdata bytes only once (Stage 1)"
        );
        assert_eq!(
            stage34_text, 0,
            "Stages 3 and 4 must perform 0 raw full-.text scans"
        );
        assert_eq!(
            stage34_rdata, 0,
            "Stages 3 and 4 must perform 0 raw full-.rdata scans"
        );

        let warm = resolve_binary_with_report(&fixture.path, Some(&cache_path), None, None)
            .expect("warm resolve");

        assert!(warm.cache_hit);
        assert_eq!(crate::pe::reloc_scan_pass_count() - reloc_after_cold, 0);
        assert_eq!(
            RDATA_ANCHOR_SCAN_PASSES.load(Ordering::Relaxed) - rdata_anchor_after_cold,
            0
        );
        assert_eq!(
            TEXT_XREF_SCAN_PASSES.load(Ordering::Relaxed) - text_xref_after_cold,
            0
        );
        assert_eq!(
            PDATA_SWEEP_PASSES.load(Ordering::Relaxed) - pdata_after_cold,
            0
        );
        assert_eq!(text_bytes_access_count() - text_bytes_after_cold, 0);
        assert_eq!(rdata_bytes_access_count() - rdata_bytes_after_cold, 0);
        assert_eq!(warm.locators, cold.locators);
    }

    #[test]
    fn text_pattern_index_handles_4mib_chunk_boundaries() {
        let _guard = TEST_SCAN_LOCK.lock().unwrap();
        let fixture = build_synthetic_pe_fixture();
        let mut buf = fs::read(&fixture.path).expect("read fixture");
        let text_raw_off: usize = 0x1000;
        let text_va: u32 = 0x1000;
        let boundary: usize = 4 * 1024 * 1024;

        let box_emoji_pat: [u8; 13] = [
            0x4C, 0x89, 0x00, 0x48, 0x89, 0x48, 0x08, 0x48, 0x89, 0x50, 0x10, 0xC6, 0x80,
        ];
        let mana_icon_pat: [u8; 10] = [0x49, 0xBB, 0x28, 0x00, 0x00, 0x00, 0x10, 0x14, 0x04, 0x00];

        // Place 13-byte BOX_EMOJI_PAT straddling the 4 MiB chunk boundary (6 bytes in chunk 0, 7 in chunk 1).
        let p1_off = boundary - 6;
        buf[text_raw_off + p1_off..text_raw_off + p1_off + box_emoji_pat.len()]
            .copy_from_slice(&box_emoji_pat);

        // Place 10-byte MANA_ICON_PAT right after the boundary in chunk 1.
        let p2_off = boundary + 32;
        buf[text_raw_off + p2_off..text_raw_off + p2_off + mana_icon_pat.len()]
            .copy_from_slice(&mana_icon_pat);

        let c1_off = boundary - 40;
        let disp1: u32 = 0x1234;
        let cmp1 = [
            0x80,
            0xB8,
            disp1 as u8,
            (disp1 >> 8) as u8,
            (disp1 >> 16) as u8,
            (disp1 >> 24) as u8,
            0x01,
        ];
        buf[text_raw_off + c1_off..text_raw_off + c1_off + cmp1.len()].copy_from_slice(&cmp1);

        let file = tempfile::NamedTempFile::new().expect("temp PE");
        fs::write(file.path(), &buf).expect("write PE");
        let pe = PeImage::open_readonly(file.path()).expect("open PE");
        let target_rdata: FxHashMap<u32, Vec<u16>> = FxHashMap::default();
        let bloom = [0u64; BLOOM_WORDS];
        let (_xrefs, xref_index) = harvest_text_xrefs(&pe, &target_rdata, &bloom);

        // Exactly 1 match (no miss, no duplicate) for the boundary-straddling 13-byte pattern.
        assert_eq!(
            xref_index.box_emoji_sites(),
            &[text_va + p1_off as u32],
            "13-byte pattern straddling 4 MiB boundary must be found once"
        );
        assert_eq!(
            xref_index.patterns.mana_icon_into_any_sites,
            vec![text_va + p2_off as u32]
        );
        assert_eq!(
            xref_index.cmp_byte_disp32_1_sites(disp1),
            vec![text_va + (c1_off + 2) as u32]
        );

        // Now test a 7-byte cmp_byte_disp32_66 straddling the exact 4 MiB boundary (3 bytes in chunk 0, 4 in chunk 1).
        let mut buf2 = fs::read(&fixture.path).expect("read fixture 2");
        let c66_off = boundary - 3;
        let disp66: u32 = 0x5678;
        let cmp66 = [
            0x80,
            0xBF,
            disp66 as u8,
            (disp66 >> 8) as u8,
            (disp66 >> 16) as u8,
            (disp66 >> 24) as u8,
            66,
        ];
        buf2[text_raw_off + c66_off..text_raw_off + c66_off + cmp66.len()].copy_from_slice(&cmp66);
        let file2 = tempfile::NamedTempFile::new().expect("temp PE 2");
        fs::write(file2.path(), &buf2).expect("write PE 2");
        let pe2 = PeImage::open_readonly(file2.path()).expect("open PE 2");
        let (_xrefs2, xref_index2) = harvest_text_xrefs(&pe2, &target_rdata, &bloom);
        assert_eq!(
            xref_index2.cmp_byte_disp32_66_sites(disp66),
            vec![text_va + (c66_off + 2) as u32],
            "7-byte opcode pattern straddling 4 MiB boundary must be found once"
        );
    }

    #[test]
    fn zero_copy_picture_tables_matches_legacy_u64_scan_across_chunk_boundaries() {
        let _guard = TEST_SCAN_LOCK.lock().unwrap();
        let image_base: u64 = 0x1_4000_0000;
        let text_va: u32 = 0x1000;
        let text_raw_off: u32 = 0x1000;
        let text_raw_size: u32 = 0x1000;
        let rdata_va: u32 = 0x2000;
        let rdata_raw_off: u32 = 0x2000;
        let rdata_raw_size: u32 = 0x80000; // 512 KiB = two 256 KiB chunks
        let data_va: u32 = 0x82000;
        let data_raw_off: u32 = 0x82000;
        let data_raw_size: u32 = 0x1000;
        let size_of_image: u32 = 0x84000;
        let total_size = (data_raw_off + data_raw_size) as usize;
        let mut buf = vec![0u8; total_size];

        buf[0..2].copy_from_slice(b"MZ");
        let pe_off = 0x80usize;
        buf[0x3C..0x40].copy_from_slice(&(pe_off as u32).to_le_bytes());
        buf[pe_off..pe_off + 4].copy_from_slice(b"PE\0\0");
        buf[pe_off + 4..pe_off + 6].copy_from_slice(&0x8664u16.to_le_bytes());
        buf[pe_off + 6..pe_off + 8].copy_from_slice(&3u16.to_le_bytes());
        buf[pe_off + 20..pe_off + 22].copy_from_slice(&0xF0u16.to_le_bytes());
        let opt = pe_off + 24;
        buf[opt..opt + 2].copy_from_slice(&0x20Bu16.to_le_bytes());
        buf[opt + 24..opt + 32].copy_from_slice(&image_base.to_le_bytes());
        buf[opt + 56..opt + 60].copy_from_slice(&size_of_image.to_le_bytes());
        buf[opt + 108..opt + 112].copy_from_slice(&16u32.to_le_bytes());

        let sections: [(&[u8; 8], u32, u32, u32, u32, u32); 3] = [
            (b".text\0\0\0", text_raw_size, text_va, text_raw_size, text_raw_off, 0x6000_0020),
            (b".rdata\0\0", rdata_raw_size, rdata_va, rdata_raw_size, rdata_raw_off, 0x4000_0040),
            (b".data\0\0\0", data_raw_size, data_va, data_raw_size, data_raw_off, 0xC000_0040),
        ];
        let sh = opt + 0xF0;
        for (i, &(name, vsize, va, rsize, roff, chars)) in sections.iter().enumerate() {
            let off = sh + i * 40;
            buf[off..off + 8].copy_from_slice(name);
            buf[off + 8..off + 12].copy_from_slice(&vsize.to_le_bytes());
            buf[off + 12..off + 16].copy_from_slice(&va.to_le_bytes());
            buf[off + 16..off + 20].copy_from_slice(&rsize.to_le_bytes());
            buf[off + 20..off + 24].copy_from_slice(&roff.to_le_bytes());
            buf[off + 36..off + 40].copy_from_slice(&chars.to_le_bytes());
        }

        // Write valid 48-byte picture vtables: chunk 0, straddling 256 KiB boundary, and chunk 1.
        let write_table = |buf: &mut [u8], rdata_off: usize, fn_rva: u32, same_w4_w5: bool| {
            let raw = rdata_raw_off as usize + rdata_off;
            let fn_va = image_base + fn_rva as u64;
            let words: [u64; 6] = [
                fn_va,
                (sunrise_abi::PERSON_PICTURE_SIZE - 0x10) as u64,
                8,
                fn_va,
                fn_va,
                if same_w4_w5 { fn_va } else { fn_va + 0x10 },
            ];
            for (i, w) in words.iter().enumerate() {
                buf[raw + i * 8..raw + (i + 1) * 8].copy_from_slice(&w.to_le_bytes());
            }
        };

        let chunk_boundary = 256 * 1024usize;
        let expected_offs = [
            0x100usize,
            chunk_boundary - 24, // table starts in chunk 0, [SIZE, ALIGN] & w4/w5 cross into chunk 1
            chunk_boundary + 0x40,
        ];
        write_table(&mut buf, expected_offs[0], text_va + 0x100, true);
        write_table(&mut buf, expected_offs[1], text_va + 0x200, true);
        write_table(&mut buf, expected_offs[2], text_va + 0x300, true);
        // Decoy with w4 != w5 must be rejected.
        write_table(&mut buf, 0x300, text_va + 0x100, false);

        let file = tempfile::NamedTempFile::new().expect("temp PE");
        fs::write(file.path(), &buf).expect("write PE");
        let pe = PeImage::open_readonly(file.path()).expect("open PE");

        let index = harvest_rdata_anchors(&pe);
        let legacy_single_pass = crate::avatars::picture_tables(&pe);
        let expected: Vec<u32> = expected_offs.iter().map(|&o| rdata_va + o as u32).collect();

        assert_eq!(index.picture_tables, expected);
        assert_eq!(index.picture_tables, legacy_single_pass);
    }
}
