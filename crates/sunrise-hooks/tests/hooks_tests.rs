use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use ed25519_dalek::SigningKey;
use sha2::{Digest, Sha256};
use sunrise_abi::{
    BOOT_STATE_SIZE, BootPhase, BootState, CANONICAL_GLOBAL_KEYS, CANONICAL_OFFSET_KEYS,
    CANONICAL_RVA_KEYS, EndpointRuleAction, EndpointRuleSpec, GLOBAL_ACTION_LIST_HEAD,
    GLOBAL_GATEWAY_HASHMAP, GLOBAL_TRACKING_LIVE_BYTES, GatewayEvent, GatewayInterceptOutcome,
    LocatorTable, OFF_DIV_CHILDREN, OFF_DIV_SIZE, OFF_DRAWABLE_DIV_INNER,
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
    OFF_NODE_CHILDREN, OFF_NODE_LABELS, OFF_NODE_LABELS_NAME, OFF_NODE_RARE, OFF_NODE_RARE_GROUP,
    OFF_NODE_RARE_ID, RVA_NODE_PUSH_CHILD, RVA_NODE_RENDER, RVA_NODE_RENDER_PLAIN,
    RVA_NODE_SET_NAME, OFF_NODE_STYLE, RVA_NODE_OWN_STYLE,
    GLOBAL_NAME_LINE, GLOBAL_NAME_LINE_OTHER, GLOBAL_PERSON_PICTURE, OFF_NODE_RARE_LAYOUT,
    RVA_AVATAR_AS_NODE, RVA_AVATAR_IN_PANEL, RVA_PROFILE_AVATAR, RVA_PROFILE_AVATAR_OTHER,
    RVA_AVATAR_GPUI, RVA_AVATAR_NATIVE,
    OFF_NODE_ROLE, OFF_NODE_ROLE_OF_NAMES, OFF_PROFILE_USER, RVA_NODE_OWN, RVA_PROFILE_NAME,
    RVA_PROFILE_NAME_OTHER,
    SyntheticGatewayInjector, SyntheticReplayRequest,
};
use sunrise_abi::{
    OFF_ACCOUNT_CLIENT, OFF_ACCOUNT_COUNT, OFF_ACCOUNT_ID, OFF_ACCOUNT_SESSION,
    OFF_MARK_CHANNELS_STATE, OFF_MENU_TRANSLATE_MESSAGE, OFF_MESSAGE_TEXT_LEN, OFF_USER_SETTINGS, OFF_USER_SETTINGS_LOADED, RVA_ACCOUNT_GENERATION, RVA_ACCOUNTS,
    RVA_APPLY_USER_SETTINGS, RVA_FIRST_ACCOUNT,
    RVA_CAN_TRANSLATE, RVA_MARK_CHANNELS_READ, RVA_MARK_SERVERS_READ, RVA_MENU_TRANSLATE_CLICK, RVA_SERVERS_UNREAD, RVA_SET_USER_SETTING,
    RVA_SHARE_ACTIVITY, RVA_SHARES_ACTIVITY, RVA_USER_SETTINGS_DROP, RVA_USER_SETTINGS_READ,
};
use sunrise_abi::{
    GLOBAL_VOLUME_SLIDERS, RVA_ACCOUNT_BY_ID, RVA_VOLUME_APPLY_PERSON, RVA_VOLUME_APPLY_STREAM,
    RVA_VOLUME_GET_PERSON, RVA_VOLUME_GET_STREAM, RVA_VOLUME_MAX_DRAG, RVA_VOLUME_MAX_FILL,
    RVA_VOLUME_MAX_KEYS, RVA_VOLUME_MAX_MENU, RVA_VOLUME_MAX_PERCENT, RVA_VOLUME_QUEUE,
    RVA_VOLUME_SEND, RVA_VOLUME_SEND_GAIN, RVA_VOLUME_SET_PERSON, RVA_VOLUME_SET_STREAM,
    RVA_VOLUME_SLIDERS, RVA_VOLUME_SLIDERS_DROP, RVA_VOLUME_SLIDERS_TAKE,
};
use sunrise_hooks::*;
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
use windows::core::GUID;

fn local_phoenix_exe() -> Option<std::path::PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")?;
    let candidate = std::path::PathBuf::from(base)
        .join("Discord")
        .join("phoenix-2.0.101989")
        .join("Discord.exe");
    candidate.exists().then_some(candidate)
}

#[test]
fn real_phoenix_binary_solver_full_verification() {
    let Some(exe_path_buf) = local_phoenix_exe() else {
        return;
    };
    let exe_path = exe_path_buf.as_path();

    let pe = PeImage::open_readonly(exe_path).expect("open phoenix PE read-only");
    assert_eq!(pe.pdata_count(), 2_001_322);
    assert_eq!(pe.guard_cf_count(), 208_308);
    assert_eq!(pe.entry_rva, 0x13bed630);
    assert_eq!(pe.extract_file_version(), "2.0.101989");

    let temp_dir = tempfile::tempdir().expect("tempdir");
    let cache_path = temp_dir.path().join("locators.cache.json");

    let cold = resolve_binary_with_report(exe_path, Some(&cache_path), None, None)
        .expect("cold solve against phoenix binary");
    assert!(!cold.cache_hit);
    assert!(!cold.fallback_manifest_used);

    let loc = &cold.locators;
    let expected_rvas: &[(&str, u64)] = &[
        (RVA_TRACKING_ALLOC, 0x069901c0),
        (RVA_TRACKING_DEALLOC, 0x06990220),
        (RVA_GATEWAY_DISPATCH_SINGLE, 0x0cd14d30),
        (sunrise_abi::RVA_GATEWAY_READY, 0x0cd25980),
        (sunrise_abi::RVA_GATEWAY_READY_SUPPLEMENTAL, 0x0cd30100),
        (sunrise_abi::RVA_CACHED_SERVER, 0x11e69030),
        (sunrise_abi::RVA_CACHED_STICKERS, 0x11e68bb0),
        (sunrise_abi::RVA_CACHED_CHANNEL, 0x115154c0),
        (RVA_GATEWAY_LOOKUP, 0x0beb85c0),
        (RVA_GATEWAY_REGISTRY_BUILDER, 0x0bdf1440),
        (RVA_HTTP_CLIENT_POLL, 0x00227370),
        (RVA_HTTP_RESPONSE_POLL, 0x00297deb),
        (RVA_TAFFY_NODE_STYLE, 0x0cfa5f40),
        (RVA_TAFFY_COMPUTE_CHILD_LAYOUT, 0x0cf4e140),
        (RVA_TAFFY_MARK_DIRTY, 0x0cfc4da0),
        (RVA_TAFFY_CACHE_STORE, 0x12123df0),
        (RVA_ELEM_ID_PUSH, 0x0b92dd30),
        (RVA_ELEM_ID_AS_SLICE, 0x0b9d05c0),
        (RVA_ELEM_ID_GUARD_DROP, 0x0cfdcb40),
        (RVA_GPUI_DIV_NEW, 0x0cfd50a0),
        (RVA_GPUI_DIV_INTO_ANY, 0x0ce9e1f0),
        (RVA_GPUI_DIV_REQUEST_LAYOUT, 0x0cfd58a0),
        (RVA_GPUI_STYLE_DEFAULT, 0x0cfef7d0),
        (RVA_GPUI_STYLE_DEBUG_FMT, 0x0cfefa00),
        (RVA_GPUI_APP_REFRESH_WINDOWS, 0x0b9268b0),
        (RVA_GPUI_SVG_NEW, 0x0cfd52a0),
        (RVA_GPUI_SVG_INTO_ANY, 0x0b526590),
        (RVA_MANA_CX_THEME, 0x0b6d8f80),
        (RVA_MANA_PALETTE_POOL_80, 0x0b572bf0),
        (RVA_MANA_PALETTE_POOL_64, 0x0b5731e0),
        (RVA_MANA_THEME_UPDATE, 0x0b5688d0),
        (RVA_DISCORD_CACHED_VIEWS_A, 0x0b80d400),
        (RVA_DISCORD_CACHED_VIEWS_B, 0x0b883000),
        (RVA_DISCORD_DAMAGE_DIFF, 0x0b99a0d0),
        (RVA_DISCORD_BOUNDS_TREE, 0x0b8e02f0),
        (RVA_A11Y_TREE_SNAPSHOT, 0x0b3c5a60),
        (RVA_LEYLINE_MENU_COPY, 0x0ab28180),
        (RVA_LEYLINE_TEXT_INPUT_COPY, 0x0aaa9a90),
        (RVA_SETTINGS_SIDEBAR, 0x0017299a),
        (RVA_SETTINGS_SIDEBAR_COMMIT, 0x00256368),
        (RVA_SETTINGS_SIDEBAR_GROW, 0x0025f600),
        (RVA_DCOMP_SDR_SWAPCHAIN, 0x119efe00),
        (RVA_DCOMP_HDR_SWAPCHAIN, 0x119feb90),
        (RVA_DWRITE_INIT, 0x0ee57410),
        (RVA_ASSET_SOURCE_LOAD, 0x0b4b7d30),
        (RVA_US_RENDER_NAV_ITEM, 0x0009906b),
        (RVA_US_SIDEBAR_ROW_WRAP, 0x00046536),
        (RVA_US_NAV_ITEM_ON_CLICK, 0x00242e50),
        (RVA_US_ITEM_CLICK, 0x00095e87),
        (RVA_US_PANE_DISPATCH, 0x0009cfdb),
        (RVA_US_CONTENT, 0x00097d0d),
        (RVA_US_CONTENT_HDR, 0x0009718d),
        (RVA_US_FRAME, 0x0009bb4d),
        (RVA_SETTINGS_ROW_BUILD, 0x07785728),
        (RVA_SETTINGS_ROW_WRAP, 0x0778f59d),
        (RVA_SETTINGS_PAGE_TITLE, 0x07797350),
        (RVA_SETTINGS_PAGE_DESC, 0x077972af),
        (RVA_SETTINGS_PAGE_SECTION, 0x0779717a),
        (RVA_SETTINGS_SECTION_APPEND, 0x07726ae9),
        (RVA_SETTINGS_BTN_A, 0x077aa582),
        (RVA_SETTINGS_BTN_B, 0x07726c5f),
        (RVA_NATIVE_BADGE_A, 0x0a45a390),
        (RVA_NATIVE_BADGE_B, 0x07554d0e),
        (RVA_NODE_V_FLEX, 0x0af97d60),
        (RVA_NODE_H_FLEX, 0x0af95d60),
        (RVA_NODE_SET_ID, 0x0ab55530),
        (RVA_NODE_PUSH_ANY, 0x0ab55750),
        (RVA_NODE_RENDER, 0x0af46300),
        (RVA_NODE_RENDER_PLAIN, 0x0af1e310),
        (RVA_NODE_SET_NAME, 0x000441c0),
        (RVA_NODE_PUSH_CHILD, 0x0ae2e1a0),
        (RVA_NODE_OWN_STYLE, 0x0a6fda10),
        (RVA_NODE_OWN, 0x0b01ece0),
        (RVA_PROFILE_NAME, 0x08e4a839),
        (RVA_PROFILE_NAME_OTHER, 0x08e4b65e),
        (RVA_AVATAR_GPUI, 0x0b48b980),
        (RVA_AVATAR_NATIVE, 0x0aa3ef40),
        (RVA_AVATAR_AS_NODE, 0x0a839220),
        (RVA_AVATAR_IN_PANEL, 0x0a0e8db6),
        (RVA_PROFILE_AVATAR, 0x08e4cc1c),
        (RVA_PROFILE_AVATAR_OTHER, 0x08e4f2fb),
        (RVA_ANY_DIV_REQUEST_LAYOUT, 0x0cf945e0),
        (RVA_ANY_DIV_PREPAINT, 0x0cf940d0),
        (RVA_ANY_STATEFUL_DIV_PAINT, 0x0cf907c0),
        (RVA_DIV_LAYOUT_CORE, 0x0b840fc0),
        (RVA_SHARED_STRING_INTO_ANY, 0x0ce9dfe0),
        (RVA_DIV_SET_ID_STR, 0x0b7eb680),
        (RVA_DIV_SET_TEXT, 0x0b1e2ff0),
        (RVA_MANA_SWITCH, 0x0b4ea480),
        (RVA_MANA_TEXT, 0x00af2258),
        (RVA_MANA_ICON_INTO_ANY, 0x079816d9),
        (RVA_COMPOSER_APPS, 0x05d3dea0),
        (RVA_COMPOSER_STICKER, 0x02f95750),
        (RVA_COMPOSER_GIFT_MOUNT_RENDER, 0x01889820),
        (RVA_HTTP_TYPING_POLL, 0x0c5a2390),
        (RVA_TEXT_STYLE_DEBUG_FMT, 0x0cfe0970),
        (RVA_MANA_PALETTE_GET_TOKEN, 0x0d3bdeff),
        (RVA_ANY_ELEMENT_DROP, 0x0cebc140),
        (RVA_WINDOW_REFRESH, 0x0b9755e0),
        (RVA_WINDOW_NOTIFY_NEXT_FRAME, 0x0b83ba30),
        (RVA_DIV_SET_LABEL, 0x0b7ead10),
        (RVA_DIV_SET_TOOLTIP, 0x0a5a29a0),
        (RVA_MANA_CHECKBOX, 0x0b42fb30),
        (RVA_MANA_RADIO, 0x0b427f90),
        (RVA_LEY_PROGRESS_BAR, 0x0aa3f350),
        (RVA_LEY_SPINNER, 0x0aa3ca20),
        (RVA_LEY_TOOLTIP, 0x0aadc2b0),
        (RVA_MANA_ICON, 0x0b2cbe00),
        (RVA_TOAST_NEW, 0x0da7084d),
        (RVA_TOAST_SHOW_FOR, 0x0b05f520),
        (RVA_TITLE_BAR, 0x0e044766),
        (RVA_TITLE_BAR_BUTTON, 0x0e03f1cc),
        (RVA_TITLE_BAR_UPDATE_STATE, 0x09b858b5),
        (RVA_ICON_TABLE, 0x20565890),
        (RVA_CLICKABLE_OCCLUDE, 0x093f642f),
        (RVA_CLICKABLE_INTO_ANY, 0x0b4981d0),
        (RVA_CLICKABLE_PUSH_CHILD, 0x0b1cc970),
        (RVA_APP_FINISH_UPDATE, 0x0b9214a0),
        (RVA_APP_BORROW_DROP, 0x001ef756),
        (RVA_APP_ENTITY, 0x0b8ed1a0),
        (RVA_CHAT_SUBMIT, 0x061408de),
        (RVA_CHAT_PLAN, 0x11214a08),
        (RVA_CHAT_PLAN_DROP, 0x05eb3758),
        (RVA_CHAT_ENTER, 0x0614828e),
        (RVA_CHAT_OPTIONS, 0x0c88f2c0),
        (RVA_CHAT_SHOW_WRONG_OPTION, 0x061428b0),
        (RVA_CHAT_OPTIONS_DROP, 0x05ebd897),
        (RVA_COMMAND_LIST, 0x0bf13460),
        (RVA_GPUI_IMAGE_NEW, 0x0dcb37a0),
        (RVA_GPUI_IMAGE_INTO_ANY, 0x0b10bdb0),
        (RVA_TYPED_COMMAND, 0x0cb9ea30),
        (RVA_COMMAND_BY_ID, 0x0cc95ec0),
        (RVA_COMMAND_FROM_ROW, 0x0cb9be30),
        (sunrise_abi::RVA_MESSAGE_FROM_JSON, 0x0c043af0),
        (sunrise_abi::RVA_MESSAGE_DROP, 0x0cdc8b70),
        (sunrise_abi::RVA_MESSAGE_SLICES, 0x0be701f0),
        (sunrise_abi::RVA_TIMELINE_ROWS, 0x0f7f3030),
        (sunrise_abi::RVA_TIMELINE_UPDATE, 0x08197d30),
        (sunrise_abi::RVA_CLIENT_NOW, 0x0c5325f0),
        (sunrise_abi::RVA_REMOVE_MESSAGE, 0x0c82fb40),
        (RVA_COMMAND_SELECTED_EVENT, 0x0c71da10),
        (RVA_CHAT_EDIT_LAST, 0x05fc5df0),
        (RVA_EDIT_LAST_ACTION, 0x14901488),
        (RVA_LAYER_OPEN, 0x0b74d4c0),
        (RVA_MESSAGE_ACTION, 0x05f29f58),
        (RVA_REPLY_CANCEL, 0x06253ce0),
        (RVA_CHAT_IN_SLOT, 0x060df7b8),
        (RVA_ESCAPE_CHANNELS, 0x060e4f07),
        (RVA_ESCAPE_CHANNELS_ACTION, 0x1750b7c0),
        (RVA_REPLY_JUMP, 0x06253c60),
        (RVA_SCROLL_TO_MESSAGE, 0x0614c2db),
        (RVA_WORKSPACE_CHATS, 0x060df6e0),
        (RVA_WINDOW_DISPATCH_ACTION, 0x0b961ec0),
        (RVA_EDIT_SAVE, 0x0619cf84),
        (RVA_EDIT_PLAN, 0x0c9b0740),
        (RVA_EDIT_HAS_BLANK, 0x0a1318c0),
        (RVA_ACCOUNTS, 0x0a350b9c),
        (RVA_FIRST_ACCOUNT, 0x0a406d59),
        (RVA_ACCOUNT_GENERATION, 0x0c943660),
        (RVA_SHARE_ACTIVITY, 0x04a1fa20),
        (RVA_SHARES_ACTIVITY, 0x0fd63544),
        (RVA_USER_SETTINGS_READ, 0x0c845b20),
        (RVA_USER_SETTINGS_DROP, 0x000040ff),
        (RVA_SET_USER_SETTING, 0x0c9d7bc0),
        (RVA_APPLY_USER_SETTINGS, 0x0cd9e550),
        (RVA_SERVERS_UNREAD, 0x07994650),
        (RVA_MARK_SERVERS_READ, 0x079942e2),
        (RVA_MENU_TRANSLATE_CLICK, 0x060113d0),
        (RVA_CAN_TRANSLATE, 0x0c74c4d0),
        (RVA_MARK_CHANNELS_READ, 0x03c5e2a0),
        (sunrise_abi::RVA_MESSAGE_MENU_ITEMS, 0x060f0a8a),
        (sunrise_abi::RVA_MENU_ITEM_NEW, 0x0a0c6b23),
        (sunrise_abi::RVA_MENU_ITEM_WITH_ID, 0x08b5f315),
        (sunrise_abi::RVA_MENU_ITEM_WITH_ICON, 0x08d054f2),
        (sunrise_abi::RVA_CREATE_EMOJI, 0x0d67c60d),
        (sunrise_abi::RVA_CREATE_STICKER, 0x0d67cc55),
        (sunrise_abi::RVA_RUNTIME_ENTER, 0x0db917d9),
        (sunrise_abi::RVA_RUNTIME_LEAVE, 0x0db82d79),
        (sunrise_abi::RVA_MANA_SCALE_FADE, 0x0b520850),
        (sunrise_abi::RVA_PICKER_MENU, 0x0e948cff),
        (sunrise_abi::RVA_PICKER_ITEM_NEW, 0x0da88359),
        (sunrise_abi::RVA_PICKER_EMOJI_CHOSEN, 0x11fb8670),
        (sunrise_abi::RVA_PICKER_STICKER_CHOSEN, 0x11fb8c80),
        (RVA_ACCOUNT_BY_ID, 0x0a3e4b6f),
        (RVA_VOLUME_GET_PERSON, 0x0c5f3cf0),
        (RVA_VOLUME_GET_STREAM, 0x0c5f4fe0),
        (RVA_VOLUME_SET_PERSON, 0x0c5f6080),
        (RVA_VOLUME_SET_STREAM, 0x0c5f7ac0),
        (RVA_VOLUME_APPLY_PERSON, 0x0c5f4780),
        (RVA_VOLUME_APPLY_STREAM, 0x0c5f4bf0),
        (RVA_VOLUME_QUEUE, 0x04add0cb),
        (RVA_VOLUME_SEND, 0x0bc749e0),
        (RVA_VOLUME_SEND_GAIN, 0x0bc75900),
        (RVA_VOLUME_SLIDERS, 0x04ab707c),
        (RVA_VOLUME_SLIDERS_TAKE, 0x044303da),
        (RVA_VOLUME_SLIDERS_DROP, 0x022cb2a0),
        (RVA_VOLUME_MAX_MENU, 0x0456ffc3),
        (RVA_VOLUME_MAX_PERCENT, 0x0a2d9308),
        (RVA_VOLUME_MAX_DRAG, 0x04add745),
        (RVA_VOLUME_MAX_KEYS, 0x04ae0944),
        (RVA_VOLUME_MAX_FILL, 0x04add9ff),
        (sunrise_abi::RVA_ZOOMED_SIZE, 0x0d3b3358),
        (sunrise_abi::RVA_SIDEBAR_WIDTH, 0x08a76ac3),
        (sunrise_abi::RVA_PROFILE_WIDTH, 0x08bfd5bb),
    ];

    assert_eq!(expected_rvas.len(), CANONICAL_RVA_KEYS.len());
    let mut mismatches = Vec::new();
    for &(key, want) in expected_rvas {
        let got = loc.rva(key);
        if got != Some(want) {
            mismatches.push(format!(
                "rva[{key}]: got {:?}, want Some(0x{:x})",
                got.map(|v| format!("0x{v:x}")),
                want
            ));
        }
    }

    let expected_globals: &[(&str, u64)] = &[
        (GLOBAL_TRACKING_LIVE_BYTES, 0x206674c8),
        (GLOBAL_GATEWAY_HASHMAP, 0x205607d0),
        (GLOBAL_ACTION_LIST_HEAD, 0x20667ba0),
        (GLOBAL_VOLUME_SLIDERS, 0x2054be48),
        (GLOBAL_NAME_LINE, 0x148fd9f8),
        (GLOBAL_NAME_LINE_OTHER, 0x148fda28),
        (GLOBAL_PERSON_PICTURE, 0x0da98870),
    ];
    assert_eq!(expected_globals.len(), CANONICAL_GLOBAL_KEYS.len());
    for &(key, want) in expected_globals {
        let got = loc.global(key);
        if got != Some(want) {
            mismatches.push(format!(
                "global[{key}]: got {:?}, want Some(0x{:x})",
                got.map(|v| format!("0x{v:x}")),
                want
            ));
        }
    }

    let expected_offsets: &[(&str, usize)] = &[
        (OFF_NODE_CHILDREN, 0xB0),
        (OFF_NODE_LABELS, 0x70),
        (OFF_NODE_LABELS_NAME, 0x198),
        (OFF_NODE_RARE, 0xA8),
        (OFF_NODE_RARE_GROUP, 0x120),
        (OFF_NODE_RARE_ID, 0x198),
        (OFF_NODE_STYLE, 0x68),
        (OFF_NODE_ROLE, 0xFB),
        (OFF_NODE_RARE_LAYOUT, 0x210),
        (OFF_NODE_ROLE_OF_NAMES, 4),
        (OFF_PROFILE_USER, 0x258),
        (OFF_WINDOW_ELEM_ID_STACK, 0x3c60),
        (OFF_WINDOW_ELEM_HASH_STACK, 0x4168),
        (OFF_WINDOW_LAYOUT_FRAME_STACK, 0x18e0),
        (OFF_DIV_SIZE, 136),
        (OFF_INTERACTIVITY_SIZE, 1272),
        (OFF_DIV_CHILDREN, 64),
        (OFF_STYLE_SIZE, 640),
        (OFF_INTERACTIVITY_STYLE_PTR, 0x448),
        (OFF_INTERACTIVITY_ELEMENT_ID, 0x3c8),
        (OFF_INTERACTIVITY_HITBOX, 0x4ef),
        (OFF_INTERACTIVITY_SCROLL_OFFSET, 0x470),
        (OFF_INTERACTIVITY_CONTENT_SIZE, 0x450),
        (OFF_DRAWABLE_DIV_INNER, 0x88),
        (OFF_DRAWABLE_DIV_INTERACTIVITY, 0x90),
        (OFF_WINDOW_INVALIDATOR, 0x3980),
        (OFF_INVALIDATOR_DIRTY, 0x71),
        (OFF_APP_WINDOWS, 0x108),
        (OFF_WINDOW_VIEW_STACK_LEN, 0x2e40),
        (OFF_WINDOW_CONTENT_MASK_LEN, 0x2e70),
        (OFF_APP_PENDING_UPDATES, 0x5f0),
        (OFF_APP_ENTITIES, 0x28),
        (OFF_CHAT_BOX, 0x1aa8),
        (OFF_CHAT_BOX_TEXT, 0x38),
        (OFF_CHAT_ENTER_PICKS, 0xa34),
        (OFF_CHAT_LIST_ROW, 0xa28),
        (OFF_CHAT_FOCUS_MESSAGE, 0x660),
        (OFF_CHAT_ITEMS, 0x2610),
        (OFF_CHAT_STATE, 0x1ac8),
        (OFF_CHAT_STATE_REPLY, 0x1d8),
        (OFF_CHAT_STATE_EDIT, 0x1cb0),
        (OFF_ITEM_ID, 0x808),
        (OFF_ITEM_LIST, 0x18),
        (OFF_ITEM_MESSAGE, 0x7f0),
        (OFF_MESSAGE_FLAGS, 0x210),
        (OFF_MESSAGE_TYPE, 0x2ab),
        (sunrise_abi::OFF_MESSAGE_ID, 0x1f8),
        (sunrise_abi::OFF_MESSAGE_SIZE, 0x2b0),
        (sunrise_abi::OFF_TIMELINE_CHANNEL, 0xa8),
        (sunrise_abi::OFF_TIMELINE_DUE, 0xb8),
        (OFF_ACCOUNT_COUNT, 0xc8),
        (OFF_ACCOUNT_CLIENT, 0x20),
        (OFF_ACCOUNT_ID, 0x30),
        (OFF_USER_SETTINGS, 0x6808),
        (OFF_USER_SETTINGS_LOADED, 0x851e),
        (OFF_ACCOUNT_SESSION, 0xbbf0),
        (OFF_MARK_CHANNELS_STATE, 0x1c0),
        (OFF_MENU_TRANSLATE_MESSAGE, 0x18),
        (OFF_MESSAGE_TEXT_LEN, 0x1e0),
        (sunrise_abi::OFF_MENU_EXPRESSION, 0x60),
        (sunrise_abi::OFF_HTTP_CLIENT, 0x7e0),
        (OFF_TOAST_KIND, 0x7b),
        (OFF_TOAST_ID, 0x60),
        (OFF_TOOLTIP_OPTIONS_SIZE, 264),
        (OFF_CLICKABLE_SIZE, 0x2d8),
        (OFF_CLICKABLE_ON_CLICK, 0x268),
        (OFF_CLICKABLE_NO_DRAG, 0x2d4),
        (OFF_TITLE_BAR_UPDATE_ICON, 166),
        (OFF_MANA_PALETTE_SIZE, 3012),
        (OFF_MANA_SWITCH_DESC_SIZE, 48),
        (OFF_MANA_CHECKBOX_DESC_SIZE, 48),
        (OFF_MANA_RADIO_DESC_SIZE, 88),
        (OFF_LEY_PROGRESS_BAR_DESC_SIZE, 192),
        (OFF_LEY_SPINNER_DESC_SIZE, 144),
    ];
    assert_eq!(expected_offsets.len(), CANONICAL_OFFSET_KEYS.len());
    for &(key, want) in expected_offsets {
        let got = loc.offset(key);
        if got != Some(want) {
            mismatches.push(format!("offset[{key}]: got {got:?}, want Some({want})"));
        }
    }

    assert!(
        mismatches.is_empty(),
        "solver mismatches:\n{}\ntimings: {:?}",
        mismatches.join("\n"),
        cold.timings
    );

    assert_eq!(loc.style_map.struct_size, 640);
    assert_eq!(loc.style_map.interactivity_style_ptr_offset, 0x448);
    assert!(loc.style_map.validate_bounds());
    assert!(loc.style_map.fields.len() >= 35);
    assert_eq!(loc.style_map.field("text"), Some(0));
    assert_eq!(loc.style_map.field("box_shadow"), Some(208));
    assert_eq!(loc.style_map.field("aspect_ratio"), Some(232));
    assert_eq!(loc.style_map.field("scrollbar_width"), Some(264));
    assert_eq!(loc.style_map.field("border_widths"), Some(272));
    assert_eq!(loc.style_map.field("corner_radii"), Some(304));
    assert_eq!(loc.style_map.field("background"), Some(336));
    assert_eq!(loc.style_map.field("padding"), Some(408));
    assert_eq!(loc.style_map.field("inset"), Some(456));
    assert_eq!(loc.style_map.field("size"), Some(488));
    assert_eq!(loc.style_map.field("min_size"), Some(504));
    assert_eq!(loc.style_map.field("max_size"), Some(520));
    assert_eq!(loc.style_map.field("margin"), Some(536));
    assert_eq!(loc.style_map.field("grid_location"), Some(576));
    assert_eq!(loc.style_map.field("overflow"), Some(624));
    assert_eq!(loc.style_map.field("visibility"), Some(626));
    assert_eq!(loc.style_map.field("position"), Some(629));
    assert_eq!(loc.style_map.field("display"), Some(631));
    assert_eq!(loc.style_map.field("flex_direction"), Some(632));
    assert_eq!(loc.style_map.text_struct_size, 208);
    assert!(loc.style_map.validate_text_bounds());
    assert!(loc.style_map.text_fields.len() >= 14);
    assert_eq!(loc.style_map.text_field("line_clamp"), Some(0));
    assert_eq!(loc.style_map.text_field("text_overflow"), Some(0x10));
    assert_eq!(loc.style_map.text_field("font_weight"), Some(0x30));
    assert_eq!(loc.style_map.text_field("font_size"), Some(0x38));
    assert_eq!(loc.style_map.text_field("strikethrough"), Some(0x40));
    assert_eq!(loc.style_map.text_field("line_height"), Some(0x58));
    assert_eq!(loc.style_map.text_field("font_family"), Some(0x60));
    assert_eq!(loc.style_map.text_field("color"), Some(0x88));
    assert_eq!(loc.style_map.text_field("background_color"), Some(0x9c));
    assert_eq!(loc.style_map.text_field("underline"), Some(0xb0));

    let expected_caps = SunriseCaps::all_verified();
    assert_eq!(loc.caps(), expected_caps);

    assert_eq!(cold.telemetry_choke_points.sentry_hook_minidump, Some(0x11ce9390));
    assert_eq!(cold.telemetry_choke_points.live_minidump_writer, Some(0x11ceab0e));
    let send = |poll, state_off| Some(AnalyticsSend { poll, state_off });
    assert_eq!(cold.telemetry_choke_points.science, send(0x0d32db40, 0x588));
    assert_eq!(cold.telemetry_choke_points.client_telemetry, send(0x0d320210, 0x2d0));
    assert_eq!(cold.telemetry_choke_points.metrics, send(0x0c585ff0, 0x338));
    assert_eq!(cold.telemetry_choke_points.as_rva_list().len(), 5);

    let warm = resolve_binary_with_report(exe_path, Some(&cache_path), None, None)
        .expect("warm cache load");
    assert!(warm.cache_hit);
    assert_eq!(warm.locators, cold.locators);
    assert!(
        warm.timings.total_ms < 5.0,
        "warm cache reload took {:.2} ms (budget < 5 ms)",
        warm.timings.total_ms
    );

    eprintln!(
        "Phoenix solver verified {}/{} RVAs, 3/3 globals, {}/{} offsets, {} StyleRefinement fields, {} TextStyleRefinement fields; cold={:.1} ms (fp={:.1}, reloc+str={:.1}, text={:.1}, graph={:.1}, style={:.1}), warm={:.2} ms",
        expected_rvas.len(),
        CANONICAL_RVA_KEYS.len(),
        expected_offsets.len(),
        CANONICAL_OFFSET_KEYS.len(),
        loc.style_map.fields.len(),
        loc.style_map.text_fields.len(),
        cold.timings.total_ms,
        cold.timings.fingerprint_ms,
        cold.timings.reloc_and_strings_ms,
        cold.timings.text_xref_harvest_ms,
        cold.timings.graph_solve_ms,
        cold.timings.style_recovery_ms,
        warm.timings.total_ms
    );
}

#[test]
fn iced_x86_relocation_and_live_trampoline_execution() {
    let target_va = 0x14000_1000u64;
    let trampoline_va = target_va + 0x0010_0000u64;
    let sample_prologue: &[u8] = &[
        0x48, 0x83, 0xEC, 0x28,
        0x48, 0x8D, 0x05, 0x00, 0x10, 0x00, 0x00,
        0x48, 0x89, 0xC8,
        0x48, 0x83, 0xC4, 0x28,
        0xC3,
    ];
    let relocated = relocate_prologue(target_va, sample_prologue, trampoline_va, ABS_JMP_LEN)
        .expect("relocate RIP-relative prologue");
    assert_eq!(relocated.stolen_bytes.len(), 14);
    assert_eq!(relocated.resume_va, target_va + 14);
    assert!(relocated.trampoline_bytes.len() > ABS_JMP_LEN);
    let tail = &relocated.trampoline_bytes[relocated.trampoline_bytes.len() - ABS_JMP_LEN..];
    assert_eq!(tail, encode_abs_jmp_x64(target_va + 14));

    let thunk = build_entrypoint_trampoline_thunk(0x1122_3344_5566_7788, 0x153b_ed63_0);
    assert!(thunk.len() >= 48);
    assert_eq!(&thunk[thunk.len() - ABS_JMP_LEN..], encode_abs_jmp_x64(0x153b_ed63_0));

    let mut rip_add_code: Vec<u8> = vec![
        0x48, 0x8B, 0x05, 0x19, 0x00, 0x00, 0x00,
        0x48, 0x01, 0xC8,
        0x48, 0x01, 0xD0,
        0x90, 0x90,
        0xC3,
    ];
    rip_add_code.resize(32, 0x90);
    rip_add_code.extend_from_slice(&5u64.to_le_bytes());

    let target_slab = ExecutableSlab::allocate(&rip_add_code).expect("alloc executable target");
    type AddFn = unsafe extern "C" fn(u64, u64) -> u64;
    let target_fn: AddFn = unsafe { std::mem::transmute(target_slab.address()) };
    assert_eq!(unsafe { target_fn(10, 20) }, 35);

    static DETOUR_TRAMP: AtomicUsize = AtomicUsize::new(0);
    unsafe extern "C" fn add_detour(a: u64, b: u64) -> u64 {
        let orig: AddFn = unsafe { std::mem::transmute(DETOUR_TRAMP.load(Ordering::Acquire)) };
        unsafe { orig(a, b) + 100 }
    }

    let detour = unsafe { InlineDetour::new(target_slab.address(), add_detour as *const () as usize) }
        .expect("create inline detour with RIP-relative relocation");
    DETOUR_TRAMP.store(detour.trampoline_va(), Ordering::Release);
    detour.install().expect("install inline detour");
    assert_eq!(unsafe { target_fn(10, 20) }, 135);
    detour.remove().expect("remove inline detour");
    assert_eq!(unsafe { target_fn(10, 20) }, 35);

    let entry_stub_code: &[u8] = &[
        0x48, 0x89, 0xC8,
        0x48, 0x01, 0xD0,
        0x48, 0x83, 0xC0, 0x07,
        0x90, 0x90, 0x90, 0x90,
        0x90, 0x90, 0x90, 0xC3,
    ];
    let entry_slab = ExecutableSlab::allocate(entry_stub_code).expect("alloc 18B entry stub");
    static ENTRY_CALLBACK_FIRED: AtomicUsize = AtomicUsize::new(0);
    unsafe extern "C" fn test_entry_cb() {
        ENTRY_CALLBACK_FIRED.fetch_add(1, Ordering::AcqRel);
    }
    ENTRY_CALLBACK_FIRED.store(0, Ordering::Release);
    let entry_detour = unsafe { EntryPointDetour::install_at_va(entry_slab.address(), test_entry_cb) }
        .expect("install entrypoint detour on 18B stub");
    assert_eq!(entry_detour.entry_va(), entry_slab.address());
    assert!(entry_detour.original_bytes().len() >= ABS_JMP_LEN);
    let entry_fn: AddFn = unsafe { std::mem::transmute(entry_slab.address()) };
    assert_eq!(unsafe { entry_fn(11, 22) }, 40);
    assert_eq!(ENTRY_CALLBACK_FIRED.load(Ordering::Acquire), 1);
    assert_eq!(unsafe { entry_fn(11, 22) }, 40);
    assert_eq!(ENTRY_CALLBACK_FIRED.load(Ordering::Acquire), 1);
}

#[test]
fn ed25519_signed_fallback_manifest_verification() {
    let secret_bytes = [7u8; 32];
    let signing_key = SigningKey::from_bytes(&secret_bytes);
    let pubkey_bytes = signing_key.verifying_key().to_bytes();

    let mut locators = LocatorTable::default();
    locators.rvas.insert(RVA_TRACKING_ALLOC.to_owned(), 0x069901c0);
    let sha = "a".repeat(64);

    let signed = sign_fallback_manifest(&sha, 1_766_000_000, locators.clone(), &signing_key)
        .expect("sign manifest");
    let raw = serde_json::to_vec(&signed).expect("serialize manifest");

    let verified = verify_fallback_manifest(&raw, &sha, &pubkey_bytes).expect("verify manifest");
    assert_eq!(verified, locators);

    assert!(verify_fallback_manifest(&raw, &"b".repeat(64), &pubkey_bytes).is_err());

    let mut wrong_key = pubkey_bytes;
    wrong_key[0] ^= 0xFF;
    assert!(verify_fallback_manifest(&raw, &sha, &wrong_key).is_err());

    let mut tampered = signed.clone();
    tampered.locators.rvas.insert(RVA_TRACKING_ALLOC.to_owned(), 0x1234);
    let tampered_raw = serde_json::to_vec(&tampered).expect("serialize tampered");
    assert!(verify_fallback_manifest(&tampered_raw, &sha, &pubkey_bytes).is_err());
}

#[test]
fn tracking_allocator_bridge_tracks_live_bytes_zero_leak() {
    static MOCK_LIVE: AtomicU64 = AtomicU64::new(0);

    unsafe extern "C" fn mock_alloc(size: usize, align: usize) -> *mut u8 {
        let layout = std::alloc::Layout::from_size_align(size, align).unwrap();
        let ptr = unsafe { std::alloc::alloc(layout) };
        if !ptr.is_null() {
            MOCK_LIVE.fetch_add(size as u64, Ordering::AcqRel);
        }
        ptr
    }

    unsafe extern "C" fn mock_dealloc(ptr: *mut u8, size: usize, align: usize) {
        if !ptr.is_null() {
            MOCK_LIVE.fetch_sub(size as u64, Ordering::AcqRel);
            let layout = std::alloc::Layout::from_size_align(size, align).unwrap();
            unsafe { std::alloc::dealloc(ptr, layout) };
        }
    }

    MOCK_LIVE.store(0, Ordering::Release);
    let bridge = unsafe {
        TrackingAllocatorBridge::from_raw_fns(mock_alloc, mock_dealloc, &MOCK_LIVE)
    }
    .expect("create tracking bridge");

    {
        let alloc = bridge.alloc_bytes(b"{\"op\":0,\"t\":\"MESSAGE_CREATE\"}").unwrap();
        assert_eq!(bridge.read_live_bytes(), 29);
        assert_eq!(alloc.len(), 29);
    }
    assert_eq!(bridge.read_live_bytes(), 0);
}

#[test]
fn sandbox_shield_registry_and_known_folder_filters() {
    let hkcu = HKEY_CURRENT_USER.0 as usize;
    let hklm = HKEY_LOCAL_MACHINE.0 as usize;

    assert!(should_block_hkcu_registry(
        hkcu,
        r"Software\Microsoft\Windows\Windows Error Reporting\RuntimeExceptionHelperModules"
    ));
    assert!(should_block_hkcu_registry(
        hkcu,
        r"Software\Microsoft\Windows\\Windows Error Reporting//RuntimeExceptionHelperModules"
    ));
    assert!(should_block_hkcu_registry(hkcu, r"SOFTWARE\Classes\discord"));
    assert!(should_block_hkcu_registry(hkcu, r"SOFTWARE\\Classes\discord"));
    assert!(should_block_hkcu_registry(hkcu, r"SOFTWARE/\Classes\discord"));
    assert!(!should_block_hkcu_registry(hkcu, r"Software\DiscordSunrise\Settings"));
    assert!(!should_block_hkcu_registry(
        hklm,
        r"SOFTWARE\Classes\discord"
    ));

    let guid = GUID::from_u128(0x3EB685DB_65F9_4CF6_A03A_E3EF65729F3D);
    assert!(!is_readonly_system_known_folder(&guid));
    let redirected = resolve_sandbox_known_folder(Path::new(r"C:\Temp\.sandbox\known-folders"), &guid);
    assert!(
        redirected
            .to_string_lossy()
            .to_ascii_lowercase()
            .ends_with(r"known-folders\3eb685db-65f9-4cf6-a03a-e3ef65729f3d")
    );

    let program_files = GUID::from_u128(0x905E63B6_C1BF_494E_B29C_65B732D3D21A);
    let system32 = GUID::from_u128(0x1AC14E77_02E7_4E5D_B744_2EB1AE5198B7);
    let windows_dir = GUID::from_u128(0xF38BF404_1D43_42F2_9305_67DE0B28FC23);
    let fonts_dir = GUID::from_u128(0xFD228CB7_AE11_4AE3_864C_16F3910AB8FE);
    assert!(is_readonly_system_known_folder(&program_files));
    assert!(is_readonly_system_known_folder(&system32));
    assert!(is_readonly_system_known_folder(&windows_dir));
    assert!(is_readonly_system_known_folder(&fonts_dir));

    let profile_dir = sandbox_profile_dir(Path::new(r"C:\Temp\.sandbox\known-folders"));
    assert!(
        profile_dir
            .to_string_lossy()
            .to_ascii_lowercase()
            .ends_with(r"known-folders\5e6c858f-0e22-4760-9afe-ea3317b67173")
    );
    let mut needed = 0u32;
    assert_eq!(fill_wide_profile_buffer(&profile_dir, None, &mut needed), Err(122));
    assert!(needed > 10);
    let mut small = vec![0u16; (needed as usize) - 1];
    let mut small_cap = small.len() as u32;
    assert_eq!(
        fill_wide_profile_buffer(&profile_dir, Some(&mut small), &mut small_cap),
        Err(122)
    );
    assert_eq!(small_cap, needed);
    let mut exact = vec![0u16; needed as usize];
    let mut exact_cap = exact.len() as u32;
    assert_eq!(
        fill_wide_profile_buffer(&profile_dir, Some(&mut exact), &mut exact_cap),
        Ok(())
    );
    assert_eq!(exact_cap, needed);
    assert_eq!(*exact.last().unwrap(), 0);
    let decoded = String::from_utf16_lossy(&exact[..exact.len() - 1]);
    assert_eq!(decoded, profile_dir.to_string_lossy());
}

#[test]
fn sandbox_shield_hkcu_handle_tracking_and_relative_resolution() {
    use windows::Win32::System::Registry::{
        KEY_ALL_ACCESS, KEY_CREATE_SUB_KEY, KEY_ENUMERATE_SUB_KEYS, KEY_QUERY_VALUE, KEY_READ,
        KEY_SET_VALUE, KEY_WRITE,
    };

    let hkcu = HKEY_CURRENT_USER.0 as usize;
    let hklm = HKEY_LOCAL_MACHINE.0 as usize;

    // Distinct synthetic handles so parallel tests cannot collide.
    let h_software: usize = 0x7000_0010;
    let h_classes_ro: usize = 0x7000_0020;
    let h_allowed: usize = 0x7000_0030;
    let h_win: usize = 0x7000_0040;
    let h_hklm_software: usize = 0x7000_0050;
    let h_root_dup: usize = 0x7000_0060;

    // Clean any prior state for our synthetic handles.
    for h in [
        h_software,
        h_classes_ro,
        h_allowed,
        h_win,
        h_hklm_software,
        h_root_dup,
    ] {
        untrack_hkcu_handle(h);
    }

    // 1. SAM write-capability classification.
    assert!(!is_write_capable_reg_sam(KEY_READ.0));
    assert!(!is_write_capable_reg_sam(KEY_QUERY_VALUE.0));
    assert!(!is_write_capable_reg_sam(KEY_ENUMERATE_SUB_KEYS.0));
    assert!(is_write_capable_reg_sam(KEY_SET_VALUE.0));
    assert!(is_write_capable_reg_sam(KEY_CREATE_SUB_KEY.0));
    assert!(is_write_capable_reg_sam(KEY_WRITE.0));
    assert!(is_write_capable_reg_sam(KEY_ALL_ACCESS.0));
    assert!(is_write_capable_reg_sam(0x0001_0000)); // DELETE
    assert!(is_write_capable_reg_sam(0x0004_0000)); // WRITE_DAC
    assert!(is_write_capable_reg_sam(0x0008_0000)); // WRITE_OWNER
    assert!(is_write_capable_reg_sam(0x0200_0000));

    // 2. Open HKCU\Software and track handle.
    assert_eq!(
        record_hkcu_handle_open(hkcu, r"Software\", h_software).as_deref(),
        Some("software")
    );
    assert_eq!(
        tracked_hkcu_handle_path(h_software).as_deref(),
        Some("software")
    );

    // 3. Relative child resolution from HKCU\Software to Classes\discord.
    assert_eq!(
        resolve_hkcu_subkey_path(h_software, r"Classes\discord").as_deref(),
        Some(r"software\classes\discord")
    );
    assert!(should_block_hkcu_registry(h_software, r"Classes\discord"));
    assert!(should_block_hkcu_registry(h_software, r"CLASSES//discord"));
    assert!(should_block_hkcu_open(
        h_software,
        r"Classes\discord",
        KEY_WRITE.0
    ));
    assert!(should_block_hkcu_open(
        h_software,
        r"Classes\discord",
        KEY_SET_VALUE.0
    ));
    assert!(should_block_hkcu_open(
        h_software,
        r"Classes\discord",
        KEY_CREATE_SUB_KEY.0
    ));
    assert!(should_block_hkcu_open(
        h_software,
        r"Classes\discord",
        KEY_ALL_ACCESS.0
    ));
    // Read-only open on HKCU\Software\Classes is allowed.
    assert!(!should_block_hkcu_open(
        h_software,
        r"Classes\discord",
        KEY_READ.0
    ));

    // 4. Multi-level relative child resolution for Windows Error Reporting.
    assert_eq!(
        record_hkcu_handle_open(h_software, r"Microsoft\Windows", h_win).as_deref(),
        Some(r"software\microsoft\windows")
    );
    assert!(should_block_hkcu_registry(
        h_win,
        r"Windows Error Reporting\RuntimeExceptionHelperModules"
    ));

    // 5. Read-only handle to HKCU\Software\Classes is tracked; value writes and child creates on it are blocked.
    assert_eq!(
        record_hkcu_handle_open(h_software, "Classes", h_classes_ro).as_deref(),
        Some(r"software\classes")
    );
    assert!(should_block_hkcu_value_write(h_classes_ro));
    assert!(should_block_hkcu_value_write(hkcu));
    assert!(should_block_hkcu_registry(h_classes_ro, "discord"));
    assert!(should_block_hkcu_set_key_value(h_classes_ro, ""));
    assert!(should_block_hkcu_set_key_value(h_software, r"Classes\discord"));

    // Duplicate handle opened to HKCU root itself also blocks direct value writes.
    assert_eq!(
        record_hkcu_handle_open(hkcu, "", h_root_dup).as_deref(),
        Some("")
    );
    assert!(should_block_hkcu_value_write(h_root_dup));

    // 6. Allowed HKCU subkey (Software\DiscordSunrise\Settings) passes through.
    assert_eq!(
        record_hkcu_handle_open(h_software, r"DiscordSunrise\Settings", h_allowed).as_deref(),
        Some(r"software\discordsunrise\settings")
    );
    assert!(!should_block_hkcu_registry(
        h_software,
        r"DiscordSunrise\Settings"
    ));
    assert!(!should_block_hkcu_open(
        h_software,
        r"DiscordSunrise\Settings",
        KEY_WRITE.0
    ));
    assert!(!should_block_hkcu_value_write(h_allowed));
    assert!(!should_block_hkcu_set_key_value(h_allowed, ""));
    assert!(!should_block_hkcu_set_key_value(
        h_software,
        r"DiscordSunrise\Settings"
    ));

    // 7. Non-HKCU hive (HKLM) is never tracked or blocked.
    assert_eq!(
        record_hkcu_handle_open(hklm, "Software", h_hklm_software),
        None
    );
    assert!(!should_block_hkcu_registry(
        h_hklm_software,
        r"Classes\discord"
    ));
    assert!(!should_block_hkcu_value_write(h_hklm_software));

    // 8. Handle cleanup on RegCloseKey prevents stale blocks after handle reuse.
    untrack_hkcu_handle(h_classes_ro);
    assert_eq!(tracked_hkcu_handle_path(h_classes_ro), None);
    assert!(!should_block_hkcu_value_write(h_classes_ro));
    assert!(!should_block_hkcu_registry(h_classes_ro, "discord"));

    // Reusing the closed handle value for an allowed HKCU path or HKLM works cleanly.
    assert_eq!(
        record_hkcu_handle_open(h_software, r"DiscordSunrise", h_classes_ro).as_deref(),
        Some(r"software\discordsunrise")
    );
    assert!(!should_block_hkcu_value_write(h_classes_ro));
    assert_eq!(record_hkcu_handle_open(hklm, "Software", h_classes_ro), None);
    assert_eq!(tracked_hkcu_handle_path(h_classes_ro), None);

    for h in [
        h_software,
        h_classes_ro,
        h_allowed,
        h_win,
        h_hklm_software,
        h_root_dup,
    ] {
        untrack_hkcu_handle(h);
    }
}

#[test]
fn veh_boot_state_attribution_lock_free() {
    reset_prologue_registry();
    let mut state = BootState::new(9001, 123_456);
    state.set_active_hook(5, "taffy_node_style");
    let mut raw = state.to_bytes();
    assert_eq!(raw.len(), BOOT_STATE_SIZE);

    configure_veh_context(raw.as_mut_ptr(), 0x7FF7_1000_0000, 0x0020_0000, 0x14000_0000, false);
    register_patched_prologue(0x14CFA_5F40, 16, 11, "taffy_compute_child_layout")
        .expect("register prologue");

    assert!(!unsafe {
        attribute_fault_raw(raw.as_mut_ptr(), STATUS_ACCESS_VIOLATION, 0x14000_5000, 0x14000_6000)
    });
    assert!(!unsafe {
        attribute_fault_raw(raw.as_mut_ptr(), 0x4001_0006, 0x7FF7_1000_1234, 0)
    });

    assert!(unsafe {
        attribute_fault_raw(raw.as_mut_ptr(), STATUS_STACK_BUFFER_OVERRUN, 0x14CFA_5F45, 0)
    });
    let parsed = BootState::from_bytes(&raw).expect("parse boot state");
    assert_eq!(parsed.boot_phase(), BootPhase::Crashed);
    assert_eq!(parsed.fault_code, STATUS_STACK_BUFFER_OVERRUN);
    assert_eq!(parsed.fault_hook_id, 11);
    assert_eq!(parsed.fault_hook_str(), "taffy_compute_child_layout");
    assert_eq!(parsed.fault_rip, 0x14CFA_5F45);
    assert_eq!(parsed.fault_rva, 0x0CFA_5F45);
}

#[test]
fn gateway_512_thunks_sret_dispatch_phase_and_hashbrown_patch() {
    assert_eq!(GW_THUNKS.len(), 512);
    let distinct: std::collections::HashSet<usize> =
        GW_THUNKS.iter().map(|f| *f as usize).collect();
    assert_eq!(distinct.len(), 512);

    static ORIG_CALLS: AtomicUsize = AtomicUsize::new(0);
    static LAST_JSON_LEN: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "C" fn mock_gw_handler(
        out_ret: *mut u8,
        _state: *mut u8,
        payload: *const u8,
        _events_vec: *mut u8,
    ) -> *mut u8 {
        ORIG_CALLS.fetch_add(1, Ordering::AcqRel);
        if !payload.is_null() {
            let env = unsafe { &*(payload as *const GwPayloadEnvelope) };
            LAST_JSON_LEN.store(env.json_len, Ordering::Release);
        }
        if !out_ret.is_null() {
            unsafe {
                std::ptr::write_bytes(out_ret, 0xAB, 96);
            }
        }
        out_ret
    }

    unsafe extern "C-unwind" fn panicking_orig_handler(
        _out_ret: *mut u8,
        _state: *mut u8,
        _payload: *const u8,
        _events_vec: *mut u8,
    ) -> *mut u8 {
        ORIG_CALLS.fetch_add(1, Ordering::AcqRel);
        panic!("simulated fault inside orig");
    }

    struct TestInterceptor {
        mode: &'static str,
    }
    impl GatewayInterceptor for TestInterceptor {
        fn intercept(&self, _event: &GatewayEvent) -> GatewayInterceptOutcome {
            match self.mode {
                "pass" => GatewayInterceptOutcome::Pass,
                "drop" => GatewayInterceptOutcome::Drop,
                "mutate" => GatewayInterceptOutcome::MutateJson("{\"id\":\"mutated_999\"}".to_owned()),
                "panic_before" => panic!("plugin panic before orig"),
                _ => GatewayInterceptOutcome::Pass,
            }
        }
    }

    reset_gw_thunk_slots();
    let slot_normal = register_gw_thunk_slot("MESSAGE_CREATE", 1, mock_gw_handler).unwrap();
    let panicking_fn: GwHandler = unsafe { std::mem::transmute(panicking_orig_handler as *const ()) };
    let slot_panic_orig = register_gw_thunk_slot("TYPING_START", 2, panicking_fn).unwrap();

    let json = b"{\"id\":\"123\"}";
    let env = GwPayloadEnvelope {
        header: [0u8; 16],
        json_ptr: json.as_ptr(),
        json_len: json.len(),
    };

    let mut out = [0u8; 96];
    ORIG_CALLS.store(0, Ordering::Release);
    set_gateway_interceptor(Some(Arc::new(TestInterceptor { mode: "pass" })));
    let ret = unsafe {
        GW_THUNKS[slot_normal](
            out.as_mut_ptr(),
            std::ptr::null_mut(),
            (&env as *const GwPayloadEnvelope) as *const u8,
            std::ptr::null_mut(),
        )
    };
    assert_eq!(ret, out.as_mut_ptr());
    assert_eq!(ORIG_CALLS.load(Ordering::Acquire), 1);
    assert_eq!(LAST_JSON_LEN.load(Ordering::Acquire), json.len());
    assert!(out.iter().all(|&b| b == 0xAB));

    out.fill(0xFF);
    ORIG_CALLS.store(0, Ordering::Release);
    set_gateway_interceptor(Some(Arc::new(TestInterceptor { mode: "drop" })));
    unsafe {
        GW_THUNKS[slot_normal](
            out.as_mut_ptr(),
            std::ptr::null_mut(),
            (&env as *const GwPayloadEnvelope) as *const u8,
            std::ptr::null_mut(),
        );
    }
    assert_eq!(ORIG_CALLS.load(Ordering::Acquire), 0);
    assert!(out.iter().all(|&b| b == 0));

    static MUT_LIVE: AtomicU64 = AtomicU64::new(0);
    unsafe extern "C" fn mut_alloc(size: usize, align: usize) -> *mut u8 {
        let layout = std::alloc::Layout::from_size_align(size, align).unwrap();
        let ptr = unsafe { std::alloc::alloc(layout) };
        if !ptr.is_null() {
            MUT_LIVE.fetch_add(size as u64, Ordering::AcqRel);
        }
        ptr
    }
    unsafe extern "C" fn mut_dealloc(ptr: *mut u8, size: usize, align: usize) {
        if !ptr.is_null() {
            MUT_LIVE.fetch_sub(size as u64, Ordering::AcqRel);
            let layout = std::alloc::Layout::from_size_align(size, align).unwrap();
            unsafe { std::alloc::dealloc(ptr, layout) };
        }
    }
    MUT_LIVE.store(0, Ordering::Release);
    let mut_bridge =
        unsafe { TrackingAllocatorBridge::from_raw_fns(mut_alloc, mut_dealloc, &MUT_LIVE) }
            .unwrap();
    register_global_allocator(mut_bridge);

    out.fill(0);
    ORIG_CALLS.store(0, Ordering::Release);
    LAST_JSON_LEN.store(0, Ordering::Release);
    set_gateway_interceptor(Some(Arc::new(TestInterceptor { mode: "mutate" })));
    unsafe {
        GW_THUNKS[slot_normal](
            out.as_mut_ptr(),
            std::ptr::null_mut(),
            (&env as *const GwPayloadEnvelope) as *const u8,
            std::ptr::null_mut(),
        );
    }
    assert_eq!(ORIG_CALLS.load(Ordering::Acquire), 1);
    assert_eq!(LAST_JSON_LEN.load(Ordering::Acquire), "{\"id\":\"mutated_999\"}".len());
    assert_eq!(mut_bridge.read_live_bytes(), 0);
    assert!(out.iter().all(|&b| b == 0xAB));

    out.fill(0);
    ORIG_CALLS.store(0, Ordering::Release);
    set_gateway_interceptor(Some(Arc::new(TestInterceptor { mode: "panic_before" })));
    unsafe {
        GW_THUNKS[slot_normal](
            out.as_mut_ptr(),
            std::ptr::null_mut(),
            (&env as *const GwPayloadEnvelope) as *const u8,
            std::ptr::null_mut(),
        );
    }
    assert_eq!(ORIG_CALLS.load(Ordering::Acquire), 1);
    assert!(out.iter().all(|&b| b == 0xAB));

    ORIG_CALLS.store(0, Ordering::Release);
    set_gateway_interceptor(Some(Arc::new(TestInterceptor { mode: "pass" })));
    let mut phase = sunrise_abi::DispatchPhase::BeforeOrig;
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
        dispatch_thunk_slot(
            slot_panic_orig,
            out.as_mut_ptr(),
            std::ptr::null_mut(),
            (&env as *const GwPayloadEnvelope) as *const u8,
            std::ptr::null_mut(),
            &mut phase,
        );
    }));
    assert!(res.is_err());
    assert_eq!(phase, sunrise_abi::DispatchPhase::InOrig);
    assert_eq!(ORIG_CALLS.load(Ordering::Acquire), 1);
    set_gateway_interceptor(None);

    let queue = SyntheticReplayQueue::global();
    queue
        .enqueue_synthetic_dispatch(SyntheticReplayRequest {
            event_name: "MESSAGE_UPDATE".to_owned(),
            payload_json: "{\"id\":\"1\"}".to_owned(),
            source_plugin: "message-logger".to_owned(),
        })
        .expect("enqueue synthetic replay");
    assert!(queue.pending_count() >= 1);

    let mut raw_buf = vec![0x80u8; 16 * 32 + 32];
    let ctrl_ptr = unsafe { raw_buf.as_mut_ptr().add(16 * 32) };
    let ev_name = b"MESSAGE_CREATE";
    unsafe {
        *ctrl_ptr.add(0) = 0x12;
        let bucket_ptr = (ctrl_ptr as *mut usize).sub(4);
        *bucket_ptr.add(0) = ev_name.as_ptr() as usize;
        *bucket_ptr.add(1) = ev_name.len();
        *bucket_ptr.add(2) = mock_gw_handler as *const () as usize;
        *bucket_ptr.add(3) = 3;
    }
    let hb = HashbrownRawTable40 {
        bucket_mask: 15,
        ctrl: ctrl_ptr,
        growth_left: 10,
        items: 1,
        hasher_state: 0,
    };
    assert!(validate_hashbrown_header(&hb, 1));
    reset_gw_thunk_slots();
    let patched = unsafe { patch_gateway_hashbrown_table(&hb) }.expect("patch hashbrown");
    assert_eq!(patched, 1);
    let patched_handler = unsafe { *((ctrl_ptr as *const usize).sub(4).add(2)) };
    assert_eq!(patched_handler, GW_THUNKS[0] as usize);

    static SINGLE_CALLS: AtomicUsize = AtomicUsize::new(0);
    static SINGLE_SEEN_LEN: AtomicUsize = AtomicUsize::new(0);
    unsafe extern "C" fn mock_single_dispatch(
        out_sret: *mut u8,
        _state: *mut u8,
        _lookup: *const GwLookup,
        json_ptr: *const u8,
        json_len: usize,
    ) -> *mut u8 {
        SINGLE_CALLS.fetch_add(1, Ordering::AcqRel);
        if !json_ptr.is_null() {
            SINGLE_SEEN_LEN.store(json_len, Ordering::Release);
        }
        if !out_sret.is_null() {
            unsafe {
                std::ptr::write_bytes(out_sret, 0x55, 32);
            }
        }
        out_sret
    }

    let ev_name_bytes = b"MESSAGE_CREATE";
    let lk = GwLookup {
        name_ptr: ev_name_bytes.as_ptr(),
        name_len: ev_name_bytes.len(),
        fn_ptr: 0x1000,
        domain_id: 7,
        _pad: [0; 7],
    };
    let raw_json = b"{\"content\":\"hi\"}";
    let mut single_out = [0u8; 64];
    let mut single_phase = sunrise_abi::DispatchPhase::BeforeOrig;
    SINGLE_CALLS.store(0, Ordering::Release);
    SINGLE_SEEN_LEN.store(0, Ordering::Release);
    set_gateway_interceptor(Some(Arc::new(TestInterceptor { mode: "pass" })));
    unsafe {
        dispatch_single_with_fns(
            mock_single_dispatch,
            None,
            single_out.as_mut_ptr(),
            std::ptr::null_mut(),
            &lk,
            raw_json.as_ptr(),
            raw_json.len(),
            &mut single_phase,
        );
    }
    assert_eq!(SINGLE_CALLS.load(Ordering::Acquire), 1);
    assert_eq!(SINGLE_SEEN_LEN.load(Ordering::Acquire), raw_json.len());
    assert_eq!(single_phase, sunrise_abi::DispatchPhase::AfterOrig);

    single_out.fill(0xAA);
    SINGLE_CALLS.store(0, Ordering::Release);
    single_phase = sunrise_abi::DispatchPhase::BeforeOrig;
    set_gateway_interceptor(Some(Arc::new(TestInterceptor { mode: "drop" })));
    unsafe {
        dispatch_single_with_fns(
            mock_single_dispatch,
            None,
            single_out.as_mut_ptr(),
            std::ptr::null_mut(),
            &lk,
            raw_json.as_ptr(),
            raw_json.len(),
            &mut single_phase,
        );
    }
    assert_eq!(SINGLE_CALLS.load(Ordering::Acquire), 0);
    let skipped_words = unsafe { std::ptr::read_unaligned(single_out.as_ptr() as *const [u64; 4]) };
    assert_eq!(skipped_words, SKIPPED_DISPATCH_SRET);

    SINGLE_CALLS.store(0, Ordering::Release);
    SINGLE_SEEN_LEN.store(0, Ordering::Release);
    single_phase = sunrise_abi::DispatchPhase::BeforeOrig;
    set_gateway_interceptor(Some(Arc::new(TestInterceptor { mode: "mutate" })));
    unsafe {
        dispatch_single_with_fns(
            mock_single_dispatch,
            None,
            single_out.as_mut_ptr(),
            std::ptr::null_mut(),
            &lk,
            raw_json.as_ptr(),
            raw_json.len(),
            &mut single_phase,
        );
    }
    assert_eq!(SINGLE_CALLS.load(Ordering::Acquire), 1);
    assert_eq!(SINGLE_SEEN_LEN.load(Ordering::Acquire), "{\"id\":\"mutated_999\"}".len());
    assert_eq!(mut_bridge.read_live_bytes(), 0);
    set_gateway_interceptor(None);
}

#[test]
fn restart_after_update_goes_through_launcher() {
    let launcher = Path::new(r"C:\Sunrise\sunrise.exe");
    let long_path = format!("Path={}", r"C:\Tools;".repeat(900));
    let env = vec![
        "GPUI_RESTART_ARGUMENTS=\"--start-inactive\"".to_owned(),
        r"GPUI_RESTART_EXECUTABLE=C:\Users\User\AppData\Local\Discord\Discord.exe".to_owned(),
        "GPUI_RESTART_PID=42".to_owned(),
        long_path.clone(),
    ];
    let mut block: Vec<u16> = Vec::new();
    for entry in &env {
        block.extend(entry.encode_utf16());
        block.push(0);
    }
    block.push(0);
    let read = unsafe { parse_windows_env_block(block.as_ptr().cast(), true) };
    assert_eq!(read, env);

    assert_eq!(
        restart_through_launcher(&read, launcher).unwrap(),
        [
            "GPUI_RESTART_ARGUMENTS=launch -- \"--start-inactive\"".to_owned(),
            r"GPUI_RESTART_EXECUTABLE=C:\Sunrise\sunrise.exe".to_owned(),
            "GPUI_RESTART_PID=42".to_owned(),
            long_path,
        ]
    );

    let other_app = [r"GPUI_RESTART_EXECUTABLE=C:\Zed\Zed.exe".to_owned()];
    assert!(restart_through_launcher(&other_app, launcher).is_none());
    assert!(restart_through_launcher(&["Path=C:".to_owned()], launcher).is_none());
}

#[test]
fn cert_pinning_relaunch_bounce_actions_and_telemetry_guard() {
    let fake_ca_der = b"SUNRISE-EPHEMERAL-CA-DER-BYTES";
    let mut hasher = Sha256::new();
    hasher.update(fake_ca_der);
    let pin: [u8; 32] = hasher.finalize().into();

    assert!(should_allow_pinned_loopback_cert(
        &[b"leaf-der", fake_ca_der],
        Some("discord.com"),
        &pin
    ));
    assert!(should_allow_pinned_loopback_cert(
        &[fake_ca_der],
        Some("gateway.discord.gg"),
        &pin
    ));
    assert!(!should_allow_pinned_loopback_cert(
        &[fake_ca_der],
        Some("example.com"),
        &pin
    ));
    assert!(!should_allow_pinned_loopback_cert(
        &[b"wrong-ca"],
        Some("discord.com"),
        &pin
    ));
    assert!(!should_allow_pinned_loopback_cert(
        &[fake_ca_der],
        Some("sentry.discord.com"),
        &pin
    ));

    let launcher = Path::new(r"C:\Sunrise\sunrise-launcher.exe");
    match classify_process_launch(
        Some(r"C:\Users\User\AppData\Local\Discord\phoenix-2.0.101989\Discord.exe"),
        Some(r#""Discord.exe" --start-minimized"#),
        Some(launcher),
        true,
    ) {
        ProcessLaunchDecision::BounceThroughLauncher {
            launcher_exe,
            command_line,
        } => {
            assert_eq!(launcher_exe, launcher);
            assert!(command_line.contains(r#"--exe "C:\Users\User\AppData\Local\Discord\phoenix-2.0.101989\Discord.exe""#));
            assert!(command_line.contains("-- --start-minimized"));
        }
        other => panic!("expected BounceThroughLauncher, got {other:?}"),
    }
    assert_eq!(
        classify_process_launch(
            Some(r"C:\Users\User\AppData\Local\Discord\phoenix-2.0.101989\discord_media.exe"),
            None,
            Some(launcher),
            true,
        ),
        ProcessLaunchDecision::PassThrough
    );
    assert!(matches!(
        classify_process_launch(
            Some(r"C:\Users\User\AppData\Local\Discord\phoenix-2.0.101989\Discord Helper (Crash Handler).exe"),
            None,
            Some(launcher),
            true,
        ),
        ProcessLaunchDecision::BlockCrashReporter { .. }
    ));
    let crash_env = vec!["CRASH_REPORTER=1".to_owned(), "CRASH_PARENT=1234".to_owned()];
    assert!(has_crash_reporter_env(&crash_env));
    assert!(matches!(
        classify_process_launch_with_env(
            Some(r"C:\Users\User\AppData\Local\Discord\phoenix-2.0.101989\Discord.exe"),
            None,
            &crash_env,
            Some(launcher),
            true,
        ),
        ProcessLaunchDecision::BlockCrashReporter { .. }
    ));
    assert_eq!(
        classify_process_launch(
            Some(r"C:\Users\User\AppData\Local\Discord\phoenix-2.0.101989\Discord.exe"),
            Some(r#""Discord.exe" --start-inactive --multi-instance"#),
            Some(launcher),
            true,
        ),
        ProcessLaunchDecision::PassThrough
    );

    match classify_process_launch(
        Some(r"C:\Users\User\AppData\Local\Discord\Discord.exe"),
        None,
        Some(launcher),
        true,
    ) {
        ProcessLaunchDecision::BounceThroughLauncher { command_line, .. } => {
            assert_eq!(command_line, r#""C:\Sunrise\sunrise-launcher.exe" launch"#);
        }
        other => panic!("expected BounceThroughLauncher, got {other:?}"),
    }

    assert!(is_blocked_telemetry_url("https://discord.com/api/v9/science"));
    assert!(is_blocked_telemetry_url("https://o64374.ingest.us.sentry.io/api/4512273212899328/envelope/"));
    assert!(is_blocked_telemetry_url("https://o64374.ingest.sentry.io/api/4505053715759104/minidump/?sentry_key=abc"));
    assert!(is_blocked_telemetry_url("/api/v9/metrics/v2"));
    assert!(is_blocked_telemetry_url("https://discord.com/api/v9/beaker"));
    assert!(is_blocked_telemetry_url("/sentry/events"));
    assert!(is_blocked_telemetry_url("/api/v9/error-reporting"));
    assert!(is_blocked_telemetry_request("POST", "/api/v9/guilds/1234/analytics/overview", &[]));
    assert!(!is_blocked_telemetry_request("GET", "/api/v9/guilds/1234/analytics/overview", &[]));
    assert!(is_blocked_telemetry_request(
        "POST",
        "https://discord.com/custom",
        &[("Sentry-Auth".to_owned(), "Sentry sentry_version=7".to_owned())]
    ));
    assert!(!is_blocked_telemetry_url("https://discord.com/api/v9/client-integrity"));
    assert!(!is_blocked_telemetry_url("https://discord.com/api/v9/channels/123/messages"));
    assert!(is_crash_reporter_spawn("Discord Helper (Crash Handler).exe", ""));
    assert!(!is_crash_reporter_spawn("discord_media.exe", "--pipe foo"));

    assert_eq!(unsafe { suppress_sentry_hook_minidump_stub(1, 2, 3, 4) }, 2);
    let mut dump_sret = [0u64; 4];
    let ret_ptr = unsafe {
        suppress_live_minidump_stub(dump_sret.as_mut_ptr() as *mut u8, std::ptr::null(), 0)
    };
    assert_eq!(ret_ptr, dump_sret.as_mut_ptr() as *mut u8);
    assert_eq!(dump_sret[0], u64::MAX);

    static ACTION_NAME_A: &[u8] = b"sunrise::ToggleDrawer";
    static ACTION_NAME_B: &[u8] = b"sunrise::OpenPicker";
    unsafe extern "C" fn dummy_action_builder() {}
    unsafe extern "C" fn ctor_a() -> ActionDescriptor {
        ActionDescriptor {
            name_ptr: ACTION_NAME_A.as_ptr(),
            name_len: ACTION_NAME_A.len(),
            builder_ptr: dummy_action_builder as *const () as usize,
            type_id_or_vtable: 0x1111,
            aliases_ptr: std::ptr::null(),
            aliases_len: 0,
        }
    }
    unsafe extern "C" fn ctor_b() -> ActionDescriptor {
        ActionDescriptor {
            name_ptr: ACTION_NAME_B.as_ptr(),
            name_len: ACTION_NAME_B.len(),
            builder_ptr: dummy_action_builder as *const () as usize,
            type_id_or_vtable: 0x2222,
            aliases_ptr: std::ptr::null(),
            aliases_len: 0,
        }
    }
    unsafe extern "C" fn ctor_invalid() -> ActionDescriptor {
        ActionDescriptor {
            name_ptr: ACTION_NAME_A.as_ptr(),
            name_len: ACTION_NAME_A.len(),
            builder_ptr: 0,
            type_id_or_vtable: 0,
            aliases_ptr: std::ptr::null(),
            aliases_len: 0,
        }
    }

    let mut head: *mut ActionListNode = std::ptr::null_mut();
    let registrar = unsafe { ActionListRegistrar::from_raw_head(&mut head) }.unwrap();
    assert!(registrar.register_action(ctor_invalid).is_err());
    registrar.register_action(ctor_a).unwrap();
    registrar.register_action(ctor_b).unwrap();
    assert_eq!(registrar.registered_count(), 2);
    assert!(!head.is_null());
    let first_ctor_slot = unsafe { (*head).ctor_slot };
    assert!(!first_ctor_slot.is_null());
    assert_eq!(unsafe { *first_ctor_slot } as usize, ctor_b as *const () as usize);
    let walked = unsafe { walk_action_list(&head) };
    assert_eq!(walked.len(), 2);
    let names: Vec<String> = walked
        .iter()
        .map(|d| {
            let s = unsafe { std::slice::from_raw_parts(d.name_ptr, d.name_len) };
            String::from_utf8_lossy(s).into_owned()
        })
        .collect();
    assert_eq!(names, vec!["sunrise::OpenPicker", "sunrise::ToggleDrawer"]);

    let _unused: BTreeMap<String, usize> = BTreeMap::new();
}

#[test]
fn analytics_are_answered_as_sent_before_they_start() {
    const STATE_OFF: usize = 0x10;
    const NOT_STARTED: u8 = 0;
    const WAITING: u8 = 3;
    const ANSWERS_7_AND_SETS_STATE_1: &[u8] = &[
        0x48, 0xC7, 0x01, 0x07, 0x00, 0x00, 0x00, 0xC6, 0x42, 0x10, 0x01, 0x48, 0x89, 0xC8, 0xC3,
    ];
    const WAITS_AND_SETS_STATE_3: &[u8] = &[
        0xC6, 0x41, 0x10, 0x03, 0xB8, 0x01, 0x00, 0x00, 0x00, 0x90, 0x90, 0x90, 0x90, 0x90, 0xC3,
    ];
    let send = ExecutableSlab::allocate(ANSWERS_7_AND_SETS_STATE_1).expect("send stub");
    let client_send = ExecutableSlab::allocate(ANSWERS_7_AND_SETS_STATE_1).expect("client stub");
    let send_metrics = ExecutableSlab::allocate(WAITS_AND_SETS_STATE_3).expect("metrics stub");
    type Send = unsafe extern "C" fn(*mut u64, *mut u8, *mut u8) -> *mut u64;
    type SendMetrics = unsafe extern "C" fn(*mut u8, *mut u8) -> u8;
    let science_fn: Send = unsafe { std::mem::transmute(send.address()) };
    let client_fn: Send = unsafe { std::mem::transmute(client_send.address()) };
    let metrics_fn: SendMetrics = unsafe { std::mem::transmute(send_metrics.address()) };
    let at = |slab: &ExecutableSlab| {
        Some(AnalyticsSend {
            poll: slab.address() as u64,
            state_off: STATE_OFF,
        })
    };
    let call = |send: Send, state: u8| {
        let mut out = [5u64; 3];
        let mut future = [0u8; 24];
        future[STATE_OFF] = state;
        let ret = unsafe { send(out.as_mut_ptr(), future.as_mut_ptr(), std::ptr::null_mut()) };
        assert_eq!(ret, out.as_mut_ptr());
        (out, future[STATE_OFF])
    };
    let call_metrics = |state: u8| {
        let mut future = [0u8; 24];
        future[STATE_OFF] = state;
        let is_waiting = unsafe { metrics_fn(future.as_mut_ptr(), std::ptr::null_mut()) };
        (is_waiting, future[STATE_OFF])
    };

    let block = unsafe { AnalyticsBlock::install(0, at(&send), None, at(&send_metrics)) };
    assert_eq!(block.len(), 2);
    assert_eq!(unblocked_analytics(), ["POST /beaker"]);
    drop(block);
    let block =
        unsafe { AnalyticsBlock::install(0, at(&send), at(&client_send), at(&send_metrics)) };
    assert_eq!(block.len(), 3);
    assert!(unblocked_analytics().is_empty());

    let before = blocked_analytics_count();
    assert_eq!(
        call(science_fn, NOT_STARTED),
        ([u64::MAX, u64::MAX, 5], NOT_STARTED)
    );
    assert_eq!(call(client_fn, NOT_STARTED), ([u64::MAX, 5, 5], NOT_STARTED));
    assert_eq!(call_metrics(NOT_STARTED), (0, NOT_STARTED));
    assert_eq!(blocked_analytics_count(), before + 3);
    for request in ["POST /science", "POST /beaker", "POST /metrics/v2"] {
        assert!(blocked_telemetry_records().iter().any(|r| r.target == request));
    }

    assert_eq!(call(science_fn, WAITING), ([7, 5, 5], 1));
    assert_eq!(call(client_fn, WAITING), ([7, 5, 5], 1));
    assert_eq!(call_metrics(WAITING), (1, WAITING));
    assert_eq!(blocked_analytics_count(), before + 3);

    drop(block);
    assert_eq!(call(science_fn, NOT_STARTED), ([7, 5, 5], 1));
    assert_eq!(call_metrics(NOT_STARTED), (1, WAITING));
    assert_eq!(unblocked_analytics().len(), 3);
}

#[test]
fn http_typing_poll_endpoint_rule_detour_zero_leak() {
    static INNER_DROP_CALLS: AtomicUsize = AtomicUsize::new(0);
    static DEALLOC_CALLS: AtomicUsize = AtomicUsize::new(0);
    static DEALLOC_BYTES: AtomicUsize = AtomicUsize::new(0);
    static DEALLOC_ALIGN: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "C" fn mock_inner_drop(ptr: *mut u8) {
        if !ptr.is_null() {
            INNER_DROP_CALLS.fetch_add(1, Ordering::AcqRel);
        }
    }

    unsafe extern "C" fn mock_typing_dealloc(ptr: *mut u8, size: usize, align: usize) {
        if !ptr.is_null() {
            DEALLOC_CALLS.fetch_add(1, Ordering::AcqRel);
            DEALLOC_BYTES.fetch_add(size, Ordering::AcqRel);
            DEALLOC_ALIGN.store(align, Ordering::Release);
            let layout = std::alloc::Layout::from_size_align(size, align).unwrap();
            unsafe { std::alloc::dealloc(ptr, layout) };
        }
    }

    let orig_poll_stub: &[u8] = &[
        0xC6, 0x41, 0x20, 0x03,
        0xB8, 0x01, 0x00, 0x00, 0x00,
        0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90,
        0xC3,
    ];
    let slab = ExecutableSlab::allocate(orig_poll_stub).expect("alloc typing poll stub");
    let poll_fn: HttpTypingPollFn = unsafe { std::mem::transmute(slab.address()) };

    let hook = unsafe {
        HttpTypingPollHook::install_at_va(
            slab.address(),
            Some(mock_typing_dealloc as *const () as usize),
        )
    }
    .expect("install http_typing_poll detour");
    assert!(hook.is_installed());

    let vtable: [usize; 3] = [mock_inner_drop as *const () as usize, 64, 8];

    INNER_DROP_CALLS.store(0, Ordering::Release);
    DEALLOC_CALLS.store(0, Ordering::Release);
    DEALLOC_BYTES.store(0, Ordering::Release);
    reset_suppressed_endpoint_count();
    clear_all_endpoint_rules();
    let dropped = Arc::new(parking_lot::Mutex::new(Vec::new()));
    let dropped_sink = dropped.clone();
    set_dropped_request_callback(move |method, path| {
        dropped_sink.lock().push(format!("{} {path}", method.as_str()));
    });
    assert!(!is_typing_drop_fast_path_active());
    assert!(!should_drop_endpoint("POST", "/channels/99/typing"));

    let mut fut_disabled = [0u64; 8];
    let layout = std::alloc::Layout::from_size_align(64, 8).unwrap();
    let p_disabled = unsafe { std::alloc::alloc_zeroed(layout) };
    fut_disabled[0] = p_disabled as u64;
    fut_disabled[1] = vtable.as_ptr() as u64;
    fut_disabled[2] = 99;
    fut_disabled[4] = 0;

    let res_disabled = unsafe { poll_fn(fut_disabled.as_mut_ptr() as *mut u8, std::ptr::null_mut()) };
    assert_eq!(res_disabled, 1);
    assert_eq!(fut_disabled[4] as u8, 3);
    assert_eq!(INNER_DROP_CALLS.load(Ordering::Acquire), 0);
    assert_eq!(DEALLOC_CALLS.load(Ordering::Acquire), 0);
    assert_eq!(suppressed_endpoint_count(), 0);
    unsafe { std::alloc::dealloc(p_disabled, layout) };

    upsert_endpoint_rule(EndpointRuleSpec {
        rule_id: "suppress-typing".to_owned(),
        plugin_id: "test-plugin".to_owned(),
        method: "POST".to_owned(),
        path_pattern: "/channels/*/typing".to_owned(),
        action: EndpointRuleAction::Drop,
    });
    assert!(is_typing_drop_fast_path_active());
    assert!(should_drop_endpoint("POST", "/channels/99/typing"));
    assert!(should_drop_endpoint("POST", "/api/v9/channels/99/typing"));
    assert!(!should_drop_endpoint("GET", "/channels/99/typing"));

    let mut fut_suppressed = [0u64; 8];
    let p_suppressed = unsafe { std::alloc::alloc_zeroed(layout) };
    fut_suppressed[0] = p_suppressed as u64;
    fut_suppressed[1] = vtable.as_ptr() as u64;
    fut_suppressed[2] = 99;
    fut_suppressed[4] = 0;

    let res_suppressed =
        unsafe { poll_fn(fut_suppressed.as_mut_ptr() as *mut u8, std::ptr::null_mut()) };
    assert_eq!(res_suppressed, 0);
    assert_eq!(fut_suppressed[4] as u8, 1);
    assert_eq!(INNER_DROP_CALLS.load(Ordering::Acquire), 1);
    assert_eq!(DEALLOC_CALLS.load(Ordering::Acquire), 1);
    assert_eq!(DEALLOC_BYTES.load(Ordering::Acquire), 64);
    assert_eq!(DEALLOC_ALIGN.load(Ordering::Acquire), 8);
    assert_eq!(suppressed_endpoint_count(), 1);

    let mut fut_inflight = [0u64; 8];
    fut_inflight[2] = 99;
    fut_inflight[4] = 3;
    let res_inflight =
        unsafe { poll_fn(fut_inflight.as_mut_ptr() as *mut u8, std::ptr::null_mut()) };
    assert_eq!(res_inflight, 1);
    assert_eq!(INNER_DROP_CALLS.load(Ordering::Acquire), 1);
    assert_eq!(DEALLOC_CALLS.load(Ordering::Acquire), 1);
    assert_eq!(suppressed_endpoint_count(), 1);

    upsert_endpoint_rule(EndpointRuleSpec {
        rule_id: "allow-ch-42".to_owned(),
        plugin_id: "test-plugin".to_owned(),
        method: "POST".to_owned(),
        path_pattern: "/channels/42/typing".to_owned(),
        action: EndpointRuleAction::Pass,
    });
    assert!(is_typing_drop_fast_path_active());
    assert!(!should_drop_endpoint("POST", "/channels/42/typing"));
    assert!(should_drop_endpoint("POST", "/channels/99/typing"));

    let mut fut_allowed = [0u64; 8];
    let p_allowed = unsafe { std::alloc::alloc_zeroed(layout) };
    fut_allowed[0] = p_allowed as u64;
    fut_allowed[1] = vtable.as_ptr() as u64;
    fut_allowed[2] = 42;
    fut_allowed[4] = 0;
    let res_allowed = unsafe { poll_fn(fut_allowed.as_mut_ptr() as *mut u8, std::ptr::null_mut()) };
    assert_eq!(res_allowed, 1);
    assert_eq!(fut_allowed[4] as u8, 3);
    assert_eq!(suppressed_endpoint_count(), 1);
    unsafe { std::alloc::dealloc(p_allowed, layout) };

    let mut fut_other = [0u64; 8];
    let p_other = unsafe { std::alloc::alloc_zeroed(layout) };
    fut_other[0] = p_other as u64;
    fut_other[1] = vtable.as_ptr() as u64;
    fut_other[2] = 777;
    fut_other[4] = 0;
    let res_other = unsafe { poll_fn(fut_other.as_mut_ptr() as *mut u8, std::ptr::null_mut()) };
    assert_eq!(res_other, 0);
    assert_eq!(fut_other[4] as u8, 1);
    assert_eq!(INNER_DROP_CALLS.load(Ordering::Acquire), 2);
    assert_eq!(DEALLOC_CALLS.load(Ordering::Acquire), 2);
    assert_eq!(suppressed_endpoint_count(), 2);
    assert_eq!(
        *dropped.lock(),
        ["POST /channels/99/typing", "POST /channels/777/typing"]
    );

    assert_eq!(clear_plugin_endpoint_rules("test-plugin"), 2);
    assert!(!is_typing_drop_fast_path_active());
    assert!(list_endpoint_rules().is_empty());
    drop(hook);
}

#[test]
fn only_signed_newer_updates_are_used() {
    use sunrise_hooks::update::*;

    let signing = SigningKey::from_bytes(&[7; 32]);
    let key = signing.verifying_key().to_bytes();
    let dir = tempfile::tempdir().unwrap();
    let update = sign_update("0.2.0", "https://getsunrise.dev/sunrise.exe", b"app", &signing);
    let json = serde_json::to_vec(&update).unwrap();
    assert_eq!(read_update(&json, &key).unwrap(), update);
    assert!(read_update(&json, &SigningKey::from_bytes(&[8; 32]).verifying_key().to_bytes()).is_err());
    for changed in [
        Update { version: "0.3.0".to_owned(), ..update.clone() },
        Update { url: "https://other.dev/sunrise.exe".to_owned(), ..update.clone() },
        Update { hash: blake3::hash(b"other").to_hex().to_string(), ..update.clone() },
    ] {
        assert!(read_update(&serde_json::to_vec(&changed).unwrap(), &key).is_err());
    }

    assert!(save_update(dir.path(), &update, b"other").is_err());
    assert_eq!(get_saved_update(dir.path(), &key, "0.1.0"), None);
    save_update(dir.path(), &update, b"app").unwrap();
    assert_eq!(get_saved_update(dir.path(), &key, "0.1.0"), Some(update.clone()));
    assert_eq!(get_saved_update(dir.path(), &key, "0.2.0"), None);
    let app = get_saved_app(dir.path(), &update).unwrap();
    std::fs::write(app, b"changed").unwrap();
    assert_eq!(get_saved_app(dir.path(), &update), None);
    delete_saved_update(dir.path());
    assert_eq!(get_saved_update(dir.path(), &key, "0.1.0"), None);

    assert!(is_newer("0.10.0", "0.9.9"));
    assert!(!is_newer("0.1.0", "0.1.0"));
    assert!(!is_newer("newest", "0.1.0"));
}

#[test]
fn tracking_allocator_bridge_rejects_misaligned_and_overflowing_inputs() {
    static MOCK_LIVE: AtomicU64 = AtomicU64::new(42);
    static ALLOC_CALLS: AtomicUsize = AtomicUsize::new(0);
    static DEALLOC_CALLS: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "C" fn mock_alloc(_size: usize, _align: usize) -> *mut u8 {
        ALLOC_CALLS.fetch_add(1, Ordering::AcqRel);
        std::ptr::null_mut()
    }

    unsafe extern "C" fn mock_dealloc(_ptr: *mut u8, _size: usize, _align: usize) {
        DEALLOC_CALLS.fetch_add(1, Ordering::AcqRel);
    }

    ALLOC_CALLS.store(0, Ordering::Release);
    DEALLOC_CALLS.store(0, Ordering::Release);

    // Null and misaligned live_bytes_ptr must be rejected with HooksError::Allocator.
    let null_err = unsafe {
        TrackingAllocatorBridge::from_raw_fns(mock_alloc, mock_dealloc, std::ptr::null())
    }
    .unwrap_err();
    assert!(matches!(null_err, HooksError::Allocator(_)));

    let aligned_buf = [0u64; 2];
    let misaligned_live = unsafe { (aligned_buf.as_ptr() as *const u8).add(1) } as *const AtomicU64;
    let misaligned_err = unsafe {
        TrackingAllocatorBridge::from_raw_fns(mock_alloc, mock_dealloc, misaligned_live)
    }
    .unwrap_err();
    assert!(matches!(misaligned_err, HooksError::Allocator(_)));

    // from_resolved must reject misaligned live_bytes_rva and overflowing RVA additions.
    let resolved_misaligned = unsafe {
        TrackingAllocatorBridge::from_resolved(0x1000_0000, 0x100, 0x200, 0x301)
    }
    .unwrap_err();
    assert!(matches!(resolved_misaligned, HooksError::Allocator(_)));

    for (alloc_rva, dealloc_rva, live_rva) in [
        (0x100u64, 0x10u64, 0x10u64),
        (0x10u64, 0x100u64, 0x10u64),
        (0x10u64, 0x10u64, 0x100u64),
    ] {
        let overflow_err = unsafe {
            TrackingAllocatorBridge::from_resolved(usize::MAX - 0x20, alloc_rva, dealloc_rva, live_rva)
        }
        .unwrap_err();
        assert!(matches!(overflow_err, HooksError::Allocator(_)));
    }

    // Valid bridge must reject invalid and overflowing layouts without invoking alloc_fn/dealloc_fn.
    let bridge = unsafe {
        TrackingAllocatorBridge::from_raw_fns(mock_alloc, mock_dealloc, &MOCK_LIVE)
    }
    .expect("valid aligned bridge");

    let invalid_layouts = [
        (0usize, 8usize),
        (16usize, 0usize),
        (16usize, 3usize),
        (isize::MAX as usize, 16usize),
        ((isize::MAX as usize) - 7, 16usize),
        (usize::MAX, 1usize),
    ];
    for (size, align) in invalid_layouts {
        let err = bridge.alloc(size, align).unwrap_err();
        assert!(
            matches!(err, HooksError::Allocator(_)),
            "expected Allocator error for size={size}, align={align}"
        );
        unsafe {
            bridge.dealloc(std::ptr::NonNull::dangling(), size, align);
        }
    }
    assert_eq!(ALLOC_CALLS.load(Ordering::Acquire), 0);
    assert_eq!(DEALLOC_CALLS.load(Ordering::Acquire), 0);
}

#[test]
fn global_allocator_concurrent_registration_returns_consistent_triples() {
    static LIVE_A: AtomicU64 = AtomicU64::new(0xAAAA_1111);
    static LIVE_B: AtomicU64 = AtomicU64::new(0xBBBB_2222);

    unsafe extern "C" fn alloc_a(_size: usize, _align: usize) -> *mut u8 {
        std::ptr::null_mut()
    }
    unsafe extern "C" fn dealloc_a(_ptr: *mut u8, _size: usize, _align: usize) {}
    unsafe extern "C" fn alloc_b(_size: usize, _align: usize) -> *mut u8 {
        std::ptr::null_mut()
    }
    unsafe extern "C" fn dealloc_b(_ptr: *mut u8, _size: usize, _align: usize) {}

    let bridge_a =
        unsafe { TrackingAllocatorBridge::from_raw_fns(alloc_a, dealloc_a, &LIVE_A) }.unwrap();
    let bridge_b =
        unsafe { TrackingAllocatorBridge::from_raw_fns(alloc_b, dealloc_b, &LIVE_B) }.unwrap();

    register_global_allocator(bridge_a);

    let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut handles = Vec::new();

    for i in 0..2 {
        let target = if i == 0 { bridge_a } else { bridge_b };
        let other = if i == 0 { bridge_b } else { bridge_a };
        handles.push(std::thread::spawn(move || {
            for iter in 0..20_000 {
                register_global_allocator(if iter % 2 == 0 { target } else { other });
            }
        }));
    }

    let expected_a = (bridge_a.alloc_fn_addr(), bridge_a.dealloc_fn_addr(), 0xAAAA_1111u64);
    let expected_b = (bridge_b.alloc_fn_addr(), bridge_b.dealloc_fn_addr(), 0xBBBB_2222u64);

    let mut reader_handles = Vec::new();
    for _ in 0..4 {
        let done_flag = done.clone();
        reader_handles.push(std::thread::spawn(move || {
            while !done_flag.load(Ordering::Acquire) {
                let got = global_allocator().expect("global allocator registered");
                let triple = (got.alloc_fn_addr(), got.dealloc_fn_addr(), got.read_live_bytes());
                assert!(
                    triple == expected_a || triple == expected_b,
                    "observed torn global allocator triple: {triple:?}"
                );
            }
        }));
    }

    for h in handles {
        h.join().unwrap();
    }
    done.store(true, Ordering::Release);
    for h in reader_handles {
        h.join().unwrap();
    }
}

#[test]
fn action_list_rejects_misaligned_pointers_and_skips_zeroed_ctor_slot() {
    static NAME_ONE: &[u8] = b"sunrise::FirstValid";
    static NAME_TWO: &[u8] = b"sunrise::SecondValid";
    unsafe extern "C" fn dummy_builder() {}

    unsafe extern "C" fn ctor_one() -> ActionDescriptor {
        ActionDescriptor {
            name_ptr: NAME_ONE.as_ptr(),
            name_len: NAME_ONE.len(),
            builder_ptr: dummy_builder as *const () as usize,
            type_id_or_vtable: 1,
            aliases_ptr: std::ptr::null(),
            aliases_len: 0,
        }
    }
    unsafe extern "C" fn ctor_two() -> ActionDescriptor {
        ActionDescriptor {
            name_ptr: NAME_TWO.as_ptr(),
            name_len: NAME_TWO.len(),
            builder_ptr: dummy_builder as *const () as usize,
            type_id_or_vtable: 2,
            aliases_ptr: std::ptr::null(),
            aliases_len: 0,
        }
    }

    // Misaligned head_slot and node pointers must return HooksError::Gateway.
    let mut raw_buf = [0u64; 8];
    let misaligned_head =
        unsafe { (raw_buf.as_mut_ptr() as *mut u8).add(1) } as *mut *mut ActionListNode;
    let misaligned_node =
        unsafe { (raw_buf.as_mut_ptr() as *mut u8).add(1) } as *mut ActionListNode;
    let mut valid_head: *mut ActionListNode = std::ptr::null_mut();
    let mut valid_node = ActionListNode::new(std::ptr::null());

    assert!(matches!(
        unsafe { ActionListRegistrar::from_raw_head(misaligned_head) },
        Err(HooksError::Gateway(_))
    ));
    assert!(matches!(
        unsafe { ActionListRegistrar::from_resolved(0x1000_0000, 0x1001) },
        Err(HooksError::Gateway(_))
    ));
    assert!(matches!(
        unsafe { ActionListRegistrar::from_resolved(usize::MAX - 8, 0x100) },
        Err(HooksError::Gateway(_))
    ));
    assert!(matches!(
        unsafe { prepend_action_node(misaligned_head, &mut valid_node) },
        Err(HooksError::Gateway(_))
    ));
    assert!(matches!(
        unsafe { prepend_action_node(&mut valid_head, misaligned_node) },
        Err(HooksError::Gateway(_))
    ));

    // walk_action_list must return empty on misaligned head_slot.
    let empty_walk = unsafe { walk_action_list(misaligned_head as *const *mut ActionListNode) };
    assert!(empty_walk.is_empty());

    // Build a list: valid_one -> zeroed_ctor -> misaligned_ctor -> valid_two -> misaligned_next.
    let ctor_slot_one: Option<ActionCtorFn> = Some(ctor_one);
    let ctor_slot_zeroed: Option<ActionCtorFn> = None;
    let ctor_slot_two: Option<ActionCtorFn> = Some(ctor_two);
    let misaligned_ctor_slot =
        unsafe { (raw_buf.as_ptr() as *const u8).add(1) } as *const ActionCtorFn;

    let mut node_two = ActionListNode::new(&ctor_slot_two as *const Option<ActionCtorFn> as *const ActionCtorFn);
    node_two.next.store(misaligned_node, Ordering::Release);

    let mut node_misaligned_ctor = ActionListNode::new(misaligned_ctor_slot);
    node_misaligned_ctor.next.store(&mut node_two, Ordering::Release);

    let mut node_zeroed = ActionListNode::new(&ctor_slot_zeroed as *const Option<ActionCtorFn> as *const ActionCtorFn);
    node_zeroed.next.store(&mut node_misaligned_ctor, Ordering::Release);

    let mut node_one = ActionListNode::new(&ctor_slot_one as *const Option<ActionCtorFn> as *const ActionCtorFn);
    node_one.next.store(&mut node_zeroed, Ordering::Release);

    let head: *mut ActionListNode = &mut node_one;
    let walked = unsafe { walk_action_list(&head) };
    let names: Vec<String> = walked
        .iter()
        .map(|d| {
            let s = unsafe { std::slice::from_raw_parts(d.name_ptr, d.name_len) };
            String::from_utf8_lossy(s).into_owned()
        })
        .collect();
    assert_eq!(names, vec!["sunrise::FirstValid", "sunrise::SecondValid"]);
}
