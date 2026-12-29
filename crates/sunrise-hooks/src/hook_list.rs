use sunrise_abi::*;

#[derive(Debug, Clone, Copy)]
pub struct Hook {
    pub feature: &'static str,
    pub name: &'static str,
    pub rva: &'static str,
    pub args: u8,
    pub group: &'static str,
    pub runs_everything: bool,
}

const fn hook(feature: &'static str, name: &'static str, rva: &'static str, args: u8) -> Hook {
    Hook { feature, name, rva, args, group: name, runs_everything: false }
}

impl Hook {
    const fn part_of(self, group: &'static str) -> Self {
        Self { group, ..self }
    }

    const fn runs_everything(self) -> Self {
        Self { runs_everything: true, ..self }
    }
}

const THEMES: &str = "Themes";
const SETTINGS: &str = "Sunrise's settings";
const DRAWING: &str = "Plugin buttons";
const CHAT_BAR: &str = "Chat bar buttons";
const COMMANDS: &str = "Slash commands";
const REPLY: &str = "Quick replies";
const TRANSLATE: &str = "Translate button";
const EXPRESSIONS: &str = "Emoji menus";
const DELETED: &str = "Deleted messages";
const ACTIVITY: &str = "Activity button";
const SIDEBAR: &str = "Sidebar width";
const VOLUME: &str = "Volume past 200%";
const EDITS: &str = "Message changes";
const TITLE_BAR: &str = "Title bar buttons";
const EVENTS: &str = "Plugin events";
const REQUESTS: &str = "Silent typing";
const READ_ALL: &str = "Mark all as read";
const SMALL: &str = "Smaller things";

pub const HOOKS: &[Hook] = &[
    hook(THEMES, "mana_cx_theme", RVA_MANA_CX_THEME, 1).part_of("seam1_mana"),
    hook(THEMES, "mana_palette_pool_80", RVA_MANA_PALETTE_POOL_80, 4).part_of("seam1_mana"),
    hook(THEMES, "mana_palette_pool_64", RVA_MANA_PALETTE_POOL_64, 4).part_of("seam1_mana"),
    hook(THEMES, "elem_id_push", RVA_ELEM_ID_PUSH, 2).part_of("seam3_taffy"),
    hook(THEMES, "elem_id_guard_drop", RVA_ELEM_ID_GUARD_DROP, 1).part_of("seam3_taffy"),
    hook(THEMES, "taffy_node_style", RVA_TAFFY_NODE_STYLE, 7).part_of("seam3_taffy"),
    hook(THEMES, "taffy_compute_child_layout", RVA_TAFFY_COMPUTE_CHILD_LAYOUT, 5)
        .part_of("seam3_taffy")
        .runs_everything(),
    hook("Context menus", "leyline_menu_copy", RVA_LEYLINE_MENU_COPY, 2),
    hook("Plugin icons", "composite_asset_load", RVA_ASSET_SOURCE_LOAD, 4),
    hook(SETTINGS, "us_render_nav_item", RVA_US_RENDER_NAV_ITEM, 4).part_of("native_settings_page"),
    hook(SETTINGS, "us_item_click", RVA_US_ITEM_CLICK, 3).part_of("native_settings_page"),
    hook(SETTINGS, "us_pane_dispatch", RVA_US_PANE_DISPATCH, 4).part_of("native_settings_page"),
    hook(SETTINGS, "us_content_hdr", RVA_US_CONTENT_HDR, 2).part_of("native_settings_page"),
    hook(SETTINGS, "us_sidebar_row_wrap", RVA_US_SIDEBAR_ROW_WRAP, 2).part_of("native_settings_page"),
    hook(SETTINGS, "us_nav_item_on_click", RVA_US_NAV_ITEM_ON_CLICK, 3).part_of("native_settings_page"),
    hook(SETTINGS, "settings_sidebar_sunrise", RVA_SETTINGS_SIDEBAR_COMMIT, 6),
    hook(DRAWING, "div_request_layout_mutations", RVA_ANY_DIV_REQUEST_LAYOUT, 3).runs_everything(),
    hook(DRAWING, "div_layout_core", RVA_DIV_LAYOUT_CORE, 3).runs_everything(),
    hook(DRAWING, "div_prepaint_hitboxes", RVA_ANY_DIV_PREPAINT, 4).runs_everything(),
    hook(DRAWING, "stateful_div_paint_hitboxes", RVA_ANY_STATEFUL_DIV_PAINT, 4).runs_everything(),
    hook(DRAWING, "node_render_plain", RVA_NODE_RENDER_PLAIN, 7).runs_everything(),
    hook(DRAWING, "node_render", RVA_NODE_RENDER, 8).runs_everything(),
    hook(DRAWING, "profile_name", RVA_PROFILE_NAME, 4),
    hook(DRAWING, "profile_name_other", RVA_PROFILE_NAME_OTHER, 4),
    hook(DRAWING, RVA_AVATAR_GPUI, RVA_AVATAR_GPUI, 4),
    hook(DRAWING, RVA_AVATAR_NATIVE, RVA_AVATAR_NATIVE, 4),
    hook(DRAWING, RVA_AVATAR_AS_NODE, RVA_AVATAR_AS_NODE, 3),
    hook(DRAWING, RVA_AVATAR_IN_PANEL, RVA_AVATAR_IN_PANEL, 13),
    hook(DRAWING, RVA_PROFILE_AVATAR, RVA_PROFILE_AVATAR, 7),
    hook(DRAWING, RVA_PROFILE_AVATAR_OTHER, RVA_PROFILE_AVATAR_OTHER, 7),
    hook(CHAT_BAR, "composer_gift_chatbar", RVA_COMPOSER_GIFT_MOUNT_RENDER, 5),
    hook(CHAT_BAR, "composer_apps_chatbar", RVA_COMPOSER_APPS, 5),
    hook(COMMANDS, "chat_plan", RVA_CHAT_PLAN, 5),
    hook(COMMANDS, "chat_submit", RVA_CHAT_SUBMIT, 4),
    hook(COMMANDS, "chat_enter", RVA_CHAT_ENTER, 3),
    hook(COMMANDS, "command_list", RVA_COMMAND_LIST, 2),
    hook(COMMANDS, "command_selected", RVA_COMMAND_SELECTED_EVENT, 7),
    hook(COMMANDS, "typed_command", RVA_TYPED_COMMAND, 9),
    hook(COMMANDS, "command_by_id", RVA_COMMAND_BY_ID, 7),
    hook(REPLY, "chat_edit_last", RVA_CHAT_EDIT_LAST, 4),
    hook(REPLY, "escape_channels", RVA_ESCAPE_CHANNELS, 3),
    hook(REPLY, "scroll_to_message", RVA_SCROLL_TO_MESSAGE, 3),
    hook(TRANSLATE, RVA_CAN_TRANSLATE, RVA_CAN_TRANSLATE, 2),
    hook(TRANSLATE, RVA_MENU_TRANSLATE_CLICK, RVA_MENU_TRANSLATE_CLICK, 3),
    hook(EXPRESSIONS, RVA_MESSAGE_MENU_ITEMS, RVA_MESSAGE_MENU_ITEMS, 7),
    hook(EXPRESSIONS, RVA_PICKER_EMOJI_CHOSEN, RVA_PICKER_EMOJI_CHOSEN, 3),
    hook(EXPRESSIONS, RVA_PICKER_STICKER_CHOSEN, RVA_PICKER_STICKER_CHOSEN, 3),
    hook(EXPRESSIONS, RVA_PICKER_MENU, RVA_PICKER_MENU, 3),
    hook(DELETED, "message_from_json", RVA_MESSAGE_FROM_JSON, 3),
    hook(DELETED, "message_slices", RVA_MESSAGE_SLICES, 2),
    hook(DELETED, "timeline_rows", RVA_TIMELINE_ROWS, 7),
    hook(DELETED, "timeline_update", RVA_TIMELINE_UPDATE, 3),
    hook(DELETED, "message_action", RVA_MESSAGE_ACTION, 4),
    hook(DELETED, "remove_message", RVA_REMOVE_MESSAGE, 3),
    hook(ACTIVITY, "set_user_setting", RVA_SET_USER_SETTING, 5),
    hook(ACTIVITY, "apply_user_settings", RVA_APPLY_USER_SETTINGS, 8),
    hook(SIDEBAR, RVA_PROFILE_WIDTH, RVA_PROFILE_WIDTH, 4),
    hook(SIDEBAR, RVA_SIDEBAR_WIDTH, RVA_SIDEBAR_WIDTH, 2),
    hook(VOLUME, "volume_get", RVA_VOLUME_GET_PERSON, 2),
    hook(VOLUME, "volume_get", RVA_VOLUME_GET_STREAM, 2),
    hook(VOLUME, "volume_set", RVA_VOLUME_SET_PERSON, 4),
    hook(VOLUME, "volume_set", RVA_VOLUME_SET_STREAM, 4),
    hook(VOLUME, "volume_send", RVA_VOLUME_SEND, 4),
    hook(VOLUME, "volume_send_gain", RVA_VOLUME_SEND_GAIN, 4),
    hook(EDITS, "plan_edit", RVA_EDIT_PLAN, 6),
    hook(EDITS, "save_edit", RVA_EDIT_SAVE, 3),
    hook(TITLE_BAR, "title_bar_button", RVA_TITLE_BAR_BUTTON, 15),
    hook(TITLE_BAR, "title_bar", RVA_TITLE_BAR, 5),
    hook(EVENTS, "gateway_dispatch_single", RVA_GATEWAY_DISPATCH_SINGLE, 5).runs_everything(),
    hook(EVENTS, "gateway_registry_builder", RVA_GATEWAY_REGISTRY_BUILDER, 1),
    hook(EVENTS, "gateway_login", RVA_GATEWAY_READY, 5),
    hook(EVENTS, "gateway_login", RVA_GATEWAY_READY_SUPPLEMENTAL, 5),
    hook(EVENTS, "cached_servers", RVA_CACHED_SERVER, 6),
    hook(EVENTS, "cached_servers", RVA_CACHED_CHANNEL, 3),
    hook(EVENTS, "cached_servers", RVA_CACHED_STICKERS, 6),
    hook(REQUESTS, "http_poll_hooks", RVA_HTTP_CLIENT_POLL, 2).runs_everything(),
    hook(REQUESTS, "http_poll_hooks", RVA_HTTP_RESPONSE_POLL, 3).runs_everything(),
    hook(REQUESTS, "http_typing_poll", RVA_HTTP_TYPING_POLL, 2),
];

pub fn find_hook(name: &str) -> Option<&'static Hook> {
    HOOKS.iter().find(|hook| hook.name == name)
}

const CAP_FEATURES: &[(SunriseCaps, &str)] = &[
    (SunriseCaps::THEME_TOKENS, THEMES),
    (SunriseCaps::TAFFY_LAYOUT, THEMES),
    (SunriseCaps::ELEMENT_ID_STACK, THEMES),
    (SunriseCaps::GPUI_STYLE_PATCH, THEMES),
    (SunriseCaps::MANA_PALETTE_TOKENS, THEMES),
    (SunriseCaps::SETTINGS_PAGE, SETTINGS),
    (SunriseCaps::NATIVE_DIV_SPLICE, DRAWING),
    (SunriseCaps::NODE_RENDER, DRAWING),
    (SunriseCaps::TITLE_BAR_UPDATE, TITLE_BAR),
    (SunriseCaps::CHAT_COMMANDS, COMMANDS),
    (SunriseCaps::COMMAND_LIST, COMMANDS),
    (SunriseCaps::CHAT_REPLY, REPLY),
    (SunriseCaps::CHAT_EDITS, EDITS),
    (SunriseCaps::SHOW_ACTIVITY, ACTIVITY),
    (SunriseCaps::MARK_READ, READ_ALL),
    (SunriseCaps::LOADED_MESSAGES, DELETED),
    (SunriseCaps::VOICE_VOLUME, VOLUME),
    (SunriseCaps::GATEWAY_DISPATCH, EVENTS),
    (SunriseCaps::GATEWAY_LOGIN, EVENTS),
    (SunriseCaps::HTTP_TRANSPORT, REQUESTS),
];

pub fn missing_features(table: &LocatorTable) -> Vec<&'static str> {
    let mut missing: Vec<&str> = Vec::new();
    let mut add = |feature| {
        if !missing.contains(&feature) {
            missing.push(feature);
        }
    };
    for hook in HOOKS {
        let is_off = table.rva(hook.rva).is_none()
            || table.hook_problems.contains_key(hook.name)
            || table.is_quarantined(hook.name);
        if is_off {
            add(hook.feature);
        }
    }
    let mut caps = SunriseCaps::all_verified() - table.caps();
    for &(cap, feature) in CAP_FEATURES {
        if caps.contains(cap) {
            add(feature);
            caps.remove(cap);
        }
    }
    if !caps.is_empty() {
        add(SMALL);
    }
    missing
}
