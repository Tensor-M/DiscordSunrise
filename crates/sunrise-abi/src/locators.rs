use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use crate::caps::SunriseCaps;

pub const LOCATOR_SCHEMA_VERSION: u32 = 37;

pub const RVA_TRACKING_ALLOC: &str = "tracking_alloc";
pub const RVA_TRACKING_DEALLOC: &str = "tracking_dealloc";
pub const GLOBAL_TRACKING_LIVE_BYTES: &str = "tracking_live_bytes";

pub const RVA_GATEWAY_DISPATCH_SINGLE: &str = "gateway_dispatch_single";
pub const RVA_GATEWAY_READY: &str = "gateway_ready";
pub const RVA_GATEWAY_READY_SUPPLEMENTAL: &str = "gateway_ready_supplemental";
pub const RVA_CACHED_SERVER: &str = "cached_server";
pub const RVA_CACHED_STICKERS: &str = "cached_stickers";
pub const RVA_CACHED_CHANNEL: &str = "cached_channel";
pub const RVA_GATEWAY_LOOKUP: &str = "gateway_lookup";
pub const RVA_GATEWAY_REGISTRY_BUILDER: &str = "gateway_registry_builder";
pub const GLOBAL_GATEWAY_HASHMAP: &str = "gateway_hashmap";

pub const RVA_HTTP_CLIENT_POLL: &str = "http_client_poll";
pub const RVA_HTTP_RESPONSE_POLL: &str = "http_response_poll";

pub const RVA_TAFFY_NODE_STYLE: &str = "taffy_node_style";
pub const RVA_TAFFY_COMPUTE_CHILD_LAYOUT: &str = "taffy_compute_child_layout";
pub const RVA_TAFFY_MARK_DIRTY: &str = "taffy_mark_dirty";
pub const RVA_TAFFY_CACHE_STORE: &str = "taffy_cache_store";

pub const RVA_ELEM_ID_PUSH: &str = "elem_id_push";
pub const RVA_ELEM_ID_AS_SLICE: &str = "elem_id_as_slice";
pub const RVA_ELEM_ID_GUARD_DROP: &str = "elem_id_guard_drop";
pub const OFF_WINDOW_ELEM_ID_STACK: &str = "window_elem_id_stack";
pub const OFF_WINDOW_ELEM_HASH_STACK: &str = "window_elem_hash_stack";
pub const OFF_WINDOW_LAYOUT_FRAME_STACK: &str = "window_layout_frame_stack";

pub const RVA_GPUI_DIV_NEW: &str = "gpui_div_new";
pub const RVA_GPUI_DIV_INTO_ANY: &str = "gpui_div_into_any";
pub const RVA_GPUI_DIV_REQUEST_LAYOUT: &str = "gpui_div_request_layout";
pub const RVA_GPUI_STYLE_DEFAULT: &str = "gpui_style_default";
pub const RVA_GPUI_STYLE_DEBUG_FMT: &str = "gpui_style_debug_fmt";
pub const RVA_GPUI_APP_REFRESH_WINDOWS: &str = "gpui_app_refresh_windows";
pub const RVA_GPUI_SVG_NEW: &str = "gpui_svg_new";
pub const RVA_GPUI_SVG_INTO_ANY: &str = "gpui_svg_into_any";
pub const OFF_DIV_SIZE: &str = "div_size";
pub const OFF_INTERACTIVITY_SIZE: &str = "interactivity_size";
pub const OFF_DIV_CHILDREN: &str = "div_children";

pub const RVA_MANA_CX_THEME: &str = "mana_cx_theme";
pub const RVA_MANA_PALETTE_POOL_80: &str = "mana_palette_pool_80";
pub const RVA_MANA_PALETTE_POOL_64: &str = "mana_palette_pool_64";
pub const RVA_MANA_THEME_UPDATE: &str = "mana_theme_update";
pub const RVA_MANA_PALETTE_BUILD: &str = "mana_palette_build";
pub const RVA_SET_THEME_SATURATION: &str = "set_theme_saturation";
pub const RVA_BUILT_IN_THEMES: &str = "built_in_themes";
pub const RVA_RESOLVE_FONT: &str = "resolve_font";
pub const RVA_ADD_FONTS: &str = "add_fonts";
pub const GLOBAL_TEXT_SYSTEM_METHODS: &str = "text_system_methods";

pub const RVA_DISCORD_CACHED_VIEWS_A: &str = "discord_cached_views_a";
pub const RVA_DISCORD_CACHED_VIEWS_B: &str = "discord_cached_views_b";
pub const RVA_DISCORD_DAMAGE_DIFF: &str = "discord_damage_diff";
pub const RVA_DISCORD_BOUNDS_TREE: &str = "discord_bounds_tree";
pub const RVA_A11Y_TREE_SNAPSHOT: &str = "a11y_tree_snapshot";

pub const RVA_LEYLINE_MENU_COPY: &str = "leyline_menu_copy";
pub const RVA_LEYLINE_TEXT_INPUT_COPY: &str = "leyline_text_input_copy";
pub const RVA_SETTINGS_SIDEBAR: &str = "settings_sidebar";
pub const RVA_SETTINGS_SIDEBAR_COMMIT: &str = "settings_sidebar_commit";
pub const RVA_SETTINGS_SIDEBAR_GROW: &str = "settings_sidebar_grow";
pub const GLOBAL_ACTION_LIST_HEAD: &str = "action_list_head";
pub const GLOBAL_VOLUME_SLIDERS: &str = "volume_sliders_slot";
pub const GLOBAL_NAME_LINE: &str = "name_line";
pub const GLOBAL_NAME_LINE_OTHER: &str = "name_line_other";
pub const GLOBAL_PERSON_PICTURE: &str = "person_picture";

pub const RVA_DCOMP_SDR_SWAPCHAIN: &str = "dcomp_sdr_swapchain";
pub const RVA_DCOMP_HDR_SWAPCHAIN: &str = "dcomp_hdr_swapchain";
pub const RVA_DWRITE_INIT: &str = "dwrite_init";

pub const RVA_ASSET_SOURCE_LOAD: &str = "asset_source_load";
pub const RVA_US_RENDER_NAV_ITEM: &str = "us_render_nav_item";
pub const RVA_US_SIDEBAR_ROW_WRAP: &str = "us_sidebar_row_wrap";
pub const RVA_US_NAV_ITEM_ON_CLICK: &str = "us_nav_item_on_click";
pub const RVA_US_ITEM_CLICK: &str = "us_item_click";
pub const RVA_US_PANE_DISPATCH: &str = "us_pane_dispatch";
pub const RVA_US_CONTENT: &str = "us_content";
pub const RVA_US_CONTENT_HDR: &str = "us_content_hdr";
pub const RVA_US_FRAME: &str = "us_frame";
pub const RVA_SETTINGS_ROW_BUILD: &str = "settings_row_build";
pub const RVA_SETTINGS_ROW_WRAP: &str = "settings_row_wrap";
pub const RVA_SETTINGS_PAGE_TITLE: &str = "settings_page_title";
pub const RVA_SETTINGS_PAGE_DESC: &str = "settings_page_desc";
pub const RVA_SETTINGS_PAGE_SECTION: &str = "settings_page_section";
pub const RVA_SETTINGS_SECTION_APPEND: &str = "settings_section_append";
pub const RVA_SETTINGS_BTN_A: &str = "settings_btn_a";
pub const RVA_SETTINGS_BTN_B: &str = "settings_btn_b";
pub const RVA_NATIVE_BADGE_A: &str = "native_badge_a";
pub const RVA_NATIVE_BADGE_B: &str = "native_badge_b";
pub const RVA_NODE_V_FLEX: &str = "node_v_flex";
pub const RVA_NODE_H_FLEX: &str = "node_h_flex";
pub const RVA_NODE_SET_ID: &str = "node_set_id";
pub const RVA_NODE_PUSH_ANY: &str = "node_push_any";
pub const RVA_ANY_DIV_REQUEST_LAYOUT: &str = "any_div_request_layout";
pub const RVA_ANY_DIV_PREPAINT: &str = "any_div_prepaint";
pub const RVA_ANY_STATEFUL_DIV_PAINT: &str = "any_stateful_div_paint";
pub const RVA_DIV_LAYOUT_CORE: &str = "div_layout_core";
pub const RVA_SHARED_STRING_INTO_ANY: &str = "shared_string_into_any";
pub const RVA_DIV_SET_ID_STR: &str = "div_set_id_str";
pub const RVA_DIV_SET_TEXT: &str = "div_set_text";
pub const RVA_MANA_SWITCH: &str = "mana_switch";
pub const RVA_MANA_TEXT: &str = "mana_text";
pub const RVA_MANA_ICON_INTO_ANY: &str = "mana_icon_into_any";
pub const RVA_COMPOSER_APPS: &str = "composer_apps";
pub const RVA_COMPOSER_STICKER: &str = "composer_sticker";
pub const RVA_COMPOSER_GIFT_MOUNT_RENDER: &str = "composer_gift_mount_render";
pub const RVA_HTTP_TYPING_POLL: &str = "http_typing_poll";
pub const RVA_TEXT_STYLE_DEBUG_FMT: &str = "text_style_debug_fmt";
pub const RVA_MANA_PALETTE_GET_TOKEN: &str = "mana_palette_get_token";
pub const RVA_ANY_ELEMENT_DROP: &str = "any_element_drop";
pub const RVA_WINDOW_REFRESH: &str = "window_refresh";
pub const RVA_WINDOW_NOTIFY_NEXT_FRAME: &str = "window_notify_next_frame";
pub const RVA_DIV_SET_LABEL: &str = "div_set_label";
pub const RVA_DIV_SET_TOOLTIP: &str = "div_set_tooltip";
pub const RVA_MANA_CHECKBOX: &str = "mana_checkbox";
pub const RVA_MANA_RADIO: &str = "mana_radio";
pub const RVA_LEY_PROGRESS_BAR: &str = "ley_progress_bar";
pub const RVA_LEY_SPINNER: &str = "ley_spinner";
pub const RVA_LEY_TOOLTIP: &str = "ley_tooltip";
pub const RVA_MANA_ICON: &str = "mana_icon";
pub const RVA_TOAST_NEW: &str = "toast_new";
pub const RVA_TOAST_SHOW_FOR: &str = "toast_show_for";
pub const RVA_TITLE_BAR: &str = "title_bar";
pub const RVA_TITLE_BAR_BUTTON: &str = "title_bar_button";
pub const RVA_TITLE_BAR_UPDATE_STATE: &str = "title_bar_update_state";
pub const RVA_ICON_TABLE: &str = "icon_table";
pub const RVA_CLICKABLE_OCCLUDE: &str = "clickable_occlude";
pub const RVA_CLICKABLE_INTO_ANY: &str = "clickable_into_any";
pub const RVA_CLICKABLE_PUSH_CHILD: &str = "clickable_push_child";
pub const RVA_APP_FINISH_UPDATE: &str = "app_finish_update";
pub const RVA_APP_BORROW_DROP: &str = "app_borrow_drop";
pub const RVA_APP_ENTITY: &str = "app_entity";
pub const RVA_CHAT_SUBMIT: &str = "chat_submit";
pub const RVA_CHAT_PLAN: &str = "chat_plan";
pub const RVA_CHAT_PLAN_DROP: &str = "chat_plan_drop";
pub const RVA_CHAT_ENTER: &str = "chat_enter";
pub const RVA_CHAT_OPTIONS: &str = "chat_options";
pub const RVA_CHAT_SHOW_WRONG_OPTION: &str = "chat_show_wrong_option";
pub const RVA_CHAT_OPTIONS_DROP: &str = "chat_options_drop";
pub const RVA_COMMAND_LIST: &str = "command_list";
pub const RVA_GPUI_IMAGE_NEW: &str = "gpui_image_new";
pub const RVA_GPUI_IMAGE_INTO_ANY: &str = "gpui_image_into_any";
pub const RVA_TYPED_COMMAND: &str = "typed_command";
pub const RVA_COMMAND_BY_ID: &str = "command_by_id";
pub const RVA_COMMAND_FROM_ROW: &str = "command_from_row";
pub const RVA_MESSAGE_FROM_JSON: &str = "message_from_json";
pub const RVA_MESSAGE_DROP: &str = "message_drop";
pub const RVA_MESSAGE_SLICES: &str = "message_slices";
pub const RVA_TIMELINE_ROWS: &str = "timeline_rows";
pub const RVA_TIMELINE_UPDATE: &str = "timeline_update";
pub const RVA_CLIENT_NOW: &str = "client_now";
pub const RVA_REMOVE_MESSAGE: &str = "remove_message";
pub const RVA_COMMAND_SELECTED_EVENT: &str = "command_selected_event";
pub const RVA_CHAT_EDIT_LAST: &str = "chat_edit_last";
pub const RVA_EDIT_LAST_ACTION: &str = "edit_last_action";
pub const RVA_LAYER_OPEN: &str = "layer_open";
pub const RVA_MESSAGE_ACTION: &str = "message_action";
pub const RVA_REPLY_CANCEL: &str = "reply_cancel";
pub const RVA_CHAT_IN_SLOT: &str = "chat_in_slot";
pub const RVA_ESCAPE_CHANNELS: &str = "escape_channels";
pub const RVA_ESCAPE_CHANNELS_ACTION: &str = "escape_channels_action";
pub const RVA_REPLY_JUMP: &str = "reply_jump";
pub const RVA_SCROLL_TO_MESSAGE: &str = "scroll_to_message";
pub const RVA_WORKSPACE_CHATS: &str = "workspace_chats";
pub const RVA_WINDOW_DISPATCH_ACTION: &str = "window_dispatch_action";
pub const RVA_EDIT_SAVE: &str = "edit_save";
pub const RVA_EDIT_PLAN: &str = "edit_plan";
pub const RVA_EDIT_HAS_BLANK: &str = "edit_has_blank";
pub const RVA_ACCOUNTS: &str = "accounts";
pub const RVA_FIRST_ACCOUNT: &str = "first_account";
pub const RVA_ACCOUNT_GENERATION: &str = "account_generation";
pub const RVA_SHARE_ACTIVITY: &str = "share_activity";
pub const RVA_SHARES_ACTIVITY: &str = "shares_activity";
pub const RVA_USER_SETTINGS_READ: &str = "user_settings_read";
pub const RVA_USER_SETTINGS_DROP: &str = "user_settings_drop";
pub const RVA_SET_USER_SETTING: &str = "set_user_setting";
pub const RVA_APPLY_USER_SETTINGS: &str = "apply_user_settings";
pub const RVA_SERVERS_UNREAD: &str = "servers_unread";
pub const RVA_MARK_SERVERS_READ: &str = "mark_servers_read";
pub const RVA_MENU_TRANSLATE_CLICK: &str = "menu_translate_click";
pub const RVA_CAN_TRANSLATE: &str = "can_translate";
pub const RVA_MARK_CHANNELS_READ: &str = "mark_channels_read";
pub const RVA_MESSAGE_MENU_ITEMS: &str = "message_menu_items";
pub const RVA_MENU_ITEM_NEW: &str = "menu_item_new";
pub const RVA_MENU_ITEM_WITH_ID: &str = "menu_item_with_id";
pub const RVA_MENU_ITEM_WITH_ICON: &str = "menu_item_with_icon";
pub const RVA_CREATE_EMOJI: &str = "create_emoji";
pub const RVA_CREATE_STICKER: &str = "create_sticker";
pub const RVA_RUNTIME_ENTER: &str = "runtime_enter";
pub const RVA_RUNTIME_LEAVE: &str = "runtime_leave";
pub const RVA_MANA_SCALE_FADE: &str = "mana_scale_fade";
pub const RVA_PICKER_MENU: &str = "picker_menu";
pub const RVA_PICKER_ITEM_NEW: &str = "picker_item_new";
pub const RVA_PICKER_EMOJI_CHOSEN: &str = "picker_emoji_chosen";
pub const RVA_PICKER_STICKER_CHOSEN: &str = "picker_sticker_chosen";
pub const RVA_NODE_RENDER: &str = "node_render";
pub const RVA_NODE_RENDER_PLAIN: &str = "node_render_plain";
pub const RVA_NODE_SET_NAME: &str = "node_set_name";
pub const RVA_NODE_PUSH_CHILD: &str = "node_push_child";
pub const RVA_NODE_OWN_STYLE: &str = "node_own_style";
pub const RVA_NODE_OWN: &str = "node_own";
pub const RVA_PROFILE_NAME: &str = "profile_name";
pub const RVA_PROFILE_NAME_OTHER: &str = "profile_name_other";
pub const RVA_AVATAR_GPUI: &str = "avatar_gpui";
pub const RVA_AVATAR_NATIVE: &str = "avatar_native";
pub const RVA_AVATAR_AS_NODE: &str = "avatar_as_node";
pub const RVA_AVATAR_IN_PANEL: &str = "avatar_in_panel";
pub const RVA_SIDEBAR_WIDTH: &str = "sidebar_width";
pub const RVA_PROFILE_WIDTH: &str = "profile_width";
pub const RVA_PROFILE_AVATAR: &str = "profile_avatar";
pub const RVA_PROFILE_AVATAR_OTHER: &str = "profile_avatar_other";
pub const RVA_ACCOUNT_BY_ID: &str = "account_by_id";
pub const RVA_VOLUME_GET_PERSON: &str = "volume_get_person";
pub const RVA_VOLUME_GET_STREAM: &str = "volume_get_stream";
pub const RVA_VOLUME_SET_PERSON: &str = "volume_set_person";
pub const RVA_VOLUME_SET_STREAM: &str = "volume_set_stream";
pub const RVA_VOLUME_APPLY_PERSON: &str = "volume_apply_person";
pub const RVA_VOLUME_APPLY_STREAM: &str = "volume_apply_stream";
pub const RVA_VOLUME_QUEUE: &str = "volume_queue";
pub const RVA_VOLUME_SEND: &str = "volume_send";
pub const RVA_VOLUME_SEND_GAIN: &str = "volume_send_gain";
pub const RVA_VOLUME_SLIDERS: &str = "volume_sliders";
pub const RVA_VOLUME_SLIDERS_TAKE: &str = "volume_sliders_take";
pub const RVA_VOLUME_SLIDERS_DROP: &str = "volume_sliders_drop";
pub const RVA_VOLUME_MAX_MENU: &str = "volume_max_menu";
pub const RVA_VOLUME_MAX_PERCENT: &str = "volume_max_percent";
pub const RVA_VOLUME_MAX_DRAG: &str = "volume_max_drag";
pub const RVA_VOLUME_MAX_KEYS: &str = "volume_max_keys";
pub const RVA_VOLUME_MAX_FILL: &str = "volume_max_fill";
pub const RVA_ZOOMED_SIZE: &str = "zoomed_size";

pub const OFF_STYLE_SIZE: &str = "style_size";
pub const OFF_INTERACTIVITY_STYLE_PTR: &str = "interactivity_style_ptr";
pub const OFF_INTERACTIVITY_ELEMENT_ID: &str = "interactivity_element_id";
pub const OFF_INTERACTIVITY_HITBOX: &str = "interactivity_hitbox";
pub const OFF_INTERACTIVITY_SCROLL_OFFSET: &str = "interactivity_scroll_offset";
pub const OFF_INTERACTIVITY_CONTENT_SIZE: &str = "interactivity_content_size";
pub const OFF_DRAWABLE_DIV_INNER: &str = "drawable_div_inner";
pub const OFF_DRAWABLE_DIV_INTERACTIVITY: &str = "drawable_div_interactivity";
pub const OFF_WINDOW_INVALIDATOR: &str = "window_invalidator";
pub const OFF_INVALIDATOR_DIRTY: &str = "invalidator_dirty";
pub const OFF_APP_WINDOWS: &str = "app_windows";
pub const OFF_WINDOW_VIEW_STACK_LEN: &str = "window_view_stack_len";
pub const OFF_WINDOW_CONTENT_MASK_LEN: &str = "window_content_mask_len";
pub const OFF_APP_PENDING_UPDATES: &str = "app_pending_updates";
pub const OFF_APP_ENTITIES: &str = "app_entities";
pub const OFF_CHAT_BOX: &str = "chat_box";
pub const OFF_CHAT_BOX_TEXT: &str = "chat_box_text";
pub const OFF_CHAT_ENTER_PICKS: &str = "chat_enter_picks";
pub const OFF_CHAT_LIST_ROW: &str = "chat_list_row";
pub const OFF_CHAT_FOCUS_MESSAGE: &str = "chat_focus_message";
pub const OFF_CHAT_ITEMS: &str = "chat_items";
pub const OFF_CHAT_STATE: &str = "chat_state";
pub const OFF_CHAT_STATE_REPLY: &str = "chat_state_reply";
pub const OFF_CHAT_STATE_EDIT: &str = "chat_state_edit";
pub const OFF_ITEM_ID: &str = "item_id";
pub const OFF_ITEM_LIST: &str = "item_list";
pub const OFF_ITEM_MESSAGE: &str = "item_message";
pub const OFF_MESSAGE_FLAGS: &str = "message_flags";
pub const OFF_MESSAGE_TYPE: &str = "message_type";
pub const OFF_MESSAGE_ID: &str = "message_id";
pub const OFF_MESSAGE_SIZE: &str = "message_size";
pub const OFF_TIMELINE_CHANNEL: &str = "timeline_channel";
pub const OFF_TIMELINE_DUE: &str = "timeline_due";
pub const OFF_ACCOUNT_COUNT: &str = "account_count";
pub const OFF_ACCOUNT_CLIENT: &str = "account_client";
pub const OFF_ACCOUNT_ID: &str = "account_id";
pub const OFF_USER_SETTINGS: &str = "user_settings";
pub const OFF_USER_SETTINGS_LOADED: &str = "user_settings_loaded";
pub const OFF_ACCOUNT_SESSION: &str = "account_session";
pub const OFF_MARK_CHANNELS_STATE: &str = "mark_channels_state";
pub const OFF_MENU_TRANSLATE_MESSAGE: &str = "menu_translate_message";
pub const OFF_MESSAGE_TEXT_LEN: &str = "message_text_len";
pub const OFF_MENU_EXPRESSION: &str = "menu_expression";
pub const OFF_MENU_MESSAGE: &str = "menu_message";
pub const OFF_HTTP_CLIENT: &str = "http_client";
pub const OFF_NODE_CHILDREN: &str = "node_children";
pub const OFF_NODE_LABELS: &str = "node_labels";
pub const OFF_NODE_LABELS_NAME: &str = "node_labels_name";
pub const OFF_NODE_RARE: &str = "node_rare";
pub const OFF_NODE_RARE_GROUP: &str = "node_rare_group";
pub const OFF_NODE_RARE_ID: &str = "node_rare_id";
pub const OFF_NODE_STYLE: &str = "node_style";
pub const OFF_NODE_ROLE: &str = "node_role";
pub const OFF_NODE_RARE_LAYOUT: &str = "node_rare_layout";
pub const OFF_NODE_ROLE_OF_NAMES: &str = "node_role_of_names";
pub const OFF_PROFILE_USER: &str = "profile_user";
pub const OFF_TOAST_KIND: &str = "toast_kind";
pub const OFF_TOAST_ID: &str = "toast_id";
pub const OFF_TOOLTIP_OPTIONS_SIZE: &str = "tooltip_options_size";
pub const OFF_CLICKABLE_SIZE: &str = "clickable_size";
pub const OFF_CLICKABLE_ON_CLICK: &str = "clickable_on_click";
pub const OFF_CLICKABLE_NO_DRAG: &str = "clickable_no_drag";
pub const OFF_TITLE_BAR_UPDATE_ICON: &str = "title_bar_update_icon";
pub const OFF_MANA_PALETTE_SIZE: &str = "mana_palette_size";
pub const OFF_THEME_SATURATION: &str = "theme_saturation";
pub const OFF_FONTS_VERSION: &str = "fonts_version";
pub const OFF_BUILT_IN_THEME_SIZE: &str = "built_in_theme_size";
pub const OFF_BUILT_IN_THEME_COUNT: &str = "built_in_theme_count";
pub const OFF_BUILT_IN_THEME_PALETTE: &str = "built_in_theme_palette";
pub const OFF_MANA_SWITCH_DESC_SIZE: &str = "mana_switch_desc_size";
pub const OFF_MANA_CHECKBOX_DESC_SIZE: &str = "mana_checkbox_desc_size";
pub const OFF_MANA_RADIO_DESC_SIZE: &str = "mana_radio_desc_size";
pub const OFF_LEY_PROGRESS_BAR_DESC_SIZE: &str = "ley_progress_bar_desc_size";
pub const OFF_LEY_SPINNER_DESC_SIZE: &str = "ley_spinner_desc_size";

pub const CANONICAL_RVA_KEYS: &[&str] = &[
    RVA_TRACKING_ALLOC,
    RVA_TRACKING_DEALLOC,
    RVA_GATEWAY_DISPATCH_SINGLE,
    RVA_GATEWAY_READY,
    RVA_GATEWAY_READY_SUPPLEMENTAL,
    RVA_CACHED_SERVER,
    RVA_CACHED_STICKERS,
    RVA_CACHED_CHANNEL,
    RVA_GATEWAY_LOOKUP,
    RVA_GATEWAY_REGISTRY_BUILDER,
    RVA_HTTP_CLIENT_POLL,
    RVA_HTTP_RESPONSE_POLL,
    RVA_TAFFY_NODE_STYLE,
    RVA_TAFFY_COMPUTE_CHILD_LAYOUT,
    RVA_TAFFY_MARK_DIRTY,
    RVA_TAFFY_CACHE_STORE,
    RVA_ELEM_ID_PUSH,
    RVA_ELEM_ID_AS_SLICE,
    RVA_ELEM_ID_GUARD_DROP,
    RVA_GPUI_DIV_NEW,
    RVA_GPUI_DIV_INTO_ANY,
    RVA_GPUI_DIV_REQUEST_LAYOUT,
    RVA_GPUI_STYLE_DEFAULT,
    RVA_GPUI_STYLE_DEBUG_FMT,
    RVA_GPUI_APP_REFRESH_WINDOWS,
    RVA_GPUI_SVG_NEW,
    RVA_GPUI_SVG_INTO_ANY,
    RVA_MANA_CX_THEME,
    RVA_MANA_PALETTE_POOL_80,
    RVA_MANA_PALETTE_POOL_64,
    RVA_MANA_THEME_UPDATE,
    RVA_MANA_PALETTE_BUILD,
    RVA_SET_THEME_SATURATION,
    RVA_BUILT_IN_THEMES,
    RVA_RESOLVE_FONT,
    RVA_ADD_FONTS,
    RVA_DISCORD_CACHED_VIEWS_A,
    RVA_DISCORD_CACHED_VIEWS_B,
    RVA_DISCORD_DAMAGE_DIFF,
    RVA_DISCORD_BOUNDS_TREE,
    RVA_A11Y_TREE_SNAPSHOT,
    RVA_LEYLINE_MENU_COPY,
    RVA_LEYLINE_TEXT_INPUT_COPY,
    RVA_SETTINGS_SIDEBAR,
    RVA_SETTINGS_SIDEBAR_COMMIT,
    RVA_SETTINGS_SIDEBAR_GROW,
    RVA_DCOMP_SDR_SWAPCHAIN,
    RVA_DCOMP_HDR_SWAPCHAIN,
    RVA_DWRITE_INIT,
    RVA_ASSET_SOURCE_LOAD,
    RVA_US_RENDER_NAV_ITEM,
    RVA_US_SIDEBAR_ROW_WRAP,
    RVA_US_NAV_ITEM_ON_CLICK,
    RVA_US_ITEM_CLICK,
    RVA_US_PANE_DISPATCH,
    RVA_US_CONTENT,
    RVA_US_CONTENT_HDR,
    RVA_US_FRAME,
    RVA_SETTINGS_ROW_BUILD,
    RVA_SETTINGS_ROW_WRAP,
    RVA_SETTINGS_PAGE_TITLE,
    RVA_SETTINGS_PAGE_DESC,
    RVA_SETTINGS_PAGE_SECTION,
    RVA_SETTINGS_SECTION_APPEND,
    RVA_SETTINGS_BTN_A,
    RVA_SETTINGS_BTN_B,
    RVA_NATIVE_BADGE_A,
    RVA_NATIVE_BADGE_B,
    RVA_NODE_V_FLEX,
    RVA_NODE_H_FLEX,
    RVA_NODE_SET_ID,
    RVA_NODE_PUSH_ANY,
    RVA_ANY_DIV_REQUEST_LAYOUT,
    RVA_ANY_DIV_PREPAINT,
    RVA_ANY_STATEFUL_DIV_PAINT,
    RVA_DIV_LAYOUT_CORE,
    RVA_SHARED_STRING_INTO_ANY,
    RVA_DIV_SET_ID_STR,
    RVA_DIV_SET_TEXT,
    RVA_MANA_SWITCH,
    RVA_MANA_TEXT,
    RVA_MANA_ICON_INTO_ANY,
    RVA_COMPOSER_APPS,
    RVA_COMPOSER_STICKER,
    RVA_COMPOSER_GIFT_MOUNT_RENDER,
    RVA_HTTP_TYPING_POLL,
    RVA_TEXT_STYLE_DEBUG_FMT,
    RVA_MANA_PALETTE_GET_TOKEN,
    RVA_ANY_ELEMENT_DROP,
    RVA_WINDOW_REFRESH,
    RVA_WINDOW_NOTIFY_NEXT_FRAME,
    RVA_DIV_SET_LABEL,
    RVA_DIV_SET_TOOLTIP,
    RVA_MANA_CHECKBOX,
    RVA_MANA_RADIO,
    RVA_LEY_PROGRESS_BAR,
    RVA_LEY_SPINNER,
    RVA_LEY_TOOLTIP,
    RVA_MANA_ICON,
    RVA_TOAST_NEW,
    RVA_TOAST_SHOW_FOR,
    RVA_TITLE_BAR,
    RVA_TITLE_BAR_BUTTON,
    RVA_TITLE_BAR_UPDATE_STATE,
    RVA_ICON_TABLE,
    RVA_CLICKABLE_OCCLUDE,
    RVA_CLICKABLE_INTO_ANY,
    RVA_CLICKABLE_PUSH_CHILD,
    RVA_APP_FINISH_UPDATE,
    RVA_APP_BORROW_DROP,
    RVA_APP_ENTITY,
    RVA_CHAT_SUBMIT,
    RVA_CHAT_PLAN,
    RVA_CHAT_PLAN_DROP,
    RVA_CHAT_ENTER,
    RVA_CHAT_OPTIONS,
    RVA_CHAT_SHOW_WRONG_OPTION,
    RVA_CHAT_OPTIONS_DROP,
    RVA_COMMAND_LIST,
    RVA_GPUI_IMAGE_NEW,
    RVA_GPUI_IMAGE_INTO_ANY,
    RVA_TYPED_COMMAND,
    RVA_COMMAND_BY_ID,
    RVA_COMMAND_FROM_ROW,
    RVA_MESSAGE_FROM_JSON,
    RVA_MESSAGE_DROP,
    RVA_MESSAGE_SLICES,
    RVA_TIMELINE_ROWS,
    RVA_TIMELINE_UPDATE,
    RVA_CLIENT_NOW,
    RVA_REMOVE_MESSAGE,
    RVA_COMMAND_SELECTED_EVENT,
    RVA_CHAT_EDIT_LAST,
    RVA_EDIT_LAST_ACTION,
    RVA_LAYER_OPEN,
    RVA_MESSAGE_ACTION,
    RVA_REPLY_CANCEL,
    RVA_CHAT_IN_SLOT,
    RVA_ESCAPE_CHANNELS,
    RVA_ESCAPE_CHANNELS_ACTION,
    RVA_REPLY_JUMP,
    RVA_SCROLL_TO_MESSAGE,
    RVA_WORKSPACE_CHATS,
    RVA_WINDOW_DISPATCH_ACTION,
    RVA_EDIT_SAVE,
    RVA_EDIT_PLAN,
    RVA_EDIT_HAS_BLANK,
    RVA_ACCOUNTS,
    RVA_FIRST_ACCOUNT,
    RVA_ACCOUNT_GENERATION,
    RVA_SHARE_ACTIVITY,
    RVA_SHARES_ACTIVITY,
    RVA_USER_SETTINGS_READ,
    RVA_USER_SETTINGS_DROP,
    RVA_SET_USER_SETTING,
    RVA_APPLY_USER_SETTINGS,
    RVA_SERVERS_UNREAD,
    RVA_MARK_SERVERS_READ,
    RVA_MENU_TRANSLATE_CLICK,
    RVA_CAN_TRANSLATE,
    RVA_MARK_CHANNELS_READ,
    RVA_MESSAGE_MENU_ITEMS,
    RVA_MENU_ITEM_NEW,
    RVA_MENU_ITEM_WITH_ID,
    RVA_MENU_ITEM_WITH_ICON,
    RVA_CREATE_EMOJI,
    RVA_CREATE_STICKER,
    RVA_RUNTIME_ENTER,
    RVA_RUNTIME_LEAVE,
    RVA_MANA_SCALE_FADE,
    RVA_PICKER_MENU,
    RVA_PICKER_ITEM_NEW,
    RVA_PICKER_EMOJI_CHOSEN,
    RVA_PICKER_STICKER_CHOSEN,
    RVA_NODE_RENDER,
    RVA_NODE_RENDER_PLAIN,
    RVA_NODE_SET_NAME,
    RVA_NODE_PUSH_CHILD,
    RVA_NODE_OWN_STYLE,
    RVA_NODE_OWN,
    RVA_PROFILE_NAME,
    RVA_PROFILE_NAME_OTHER,
    RVA_AVATAR_GPUI,
    RVA_AVATAR_NATIVE,
    RVA_AVATAR_AS_NODE,
    RVA_AVATAR_IN_PANEL,
    RVA_SIDEBAR_WIDTH,
    RVA_PROFILE_WIDTH,
    RVA_PROFILE_AVATAR,
    RVA_PROFILE_AVATAR_OTHER,
    RVA_ACCOUNT_BY_ID,
    RVA_VOLUME_GET_PERSON,
    RVA_VOLUME_GET_STREAM,
    RVA_VOLUME_SET_PERSON,
    RVA_VOLUME_SET_STREAM,
    RVA_VOLUME_APPLY_PERSON,
    RVA_VOLUME_APPLY_STREAM,
    RVA_VOLUME_QUEUE,
    RVA_VOLUME_SEND,
    RVA_VOLUME_SEND_GAIN,
    RVA_VOLUME_SLIDERS,
    RVA_VOLUME_SLIDERS_TAKE,
    RVA_VOLUME_SLIDERS_DROP,
    RVA_VOLUME_MAX_MENU,
    RVA_VOLUME_MAX_PERCENT,
    RVA_VOLUME_MAX_DRAG,
    RVA_VOLUME_MAX_KEYS,
    RVA_VOLUME_MAX_FILL,
    RVA_ZOOMED_SIZE,
];

pub const CANONICAL_GLOBAL_KEYS: &[&str] = &[
    GLOBAL_TRACKING_LIVE_BYTES,
    GLOBAL_GATEWAY_HASHMAP,
    GLOBAL_ACTION_LIST_HEAD,
    GLOBAL_VOLUME_SLIDERS,
    GLOBAL_NAME_LINE,
    GLOBAL_NAME_LINE_OTHER,
    GLOBAL_PERSON_PICTURE,
    GLOBAL_TEXT_SYSTEM_METHODS,
];

pub const CANONICAL_OFFSET_KEYS: &[&str] = &[
    OFF_WINDOW_ELEM_ID_STACK,
    OFF_WINDOW_ELEM_HASH_STACK,
    OFF_WINDOW_LAYOUT_FRAME_STACK,
    OFF_DIV_SIZE,
    OFF_INTERACTIVITY_SIZE,
    OFF_DIV_CHILDREN,
    OFF_STYLE_SIZE,
    OFF_INTERACTIVITY_STYLE_PTR,
    OFF_INTERACTIVITY_ELEMENT_ID,
    OFF_INTERACTIVITY_HITBOX,
    OFF_INTERACTIVITY_SCROLL_OFFSET,
    OFF_INTERACTIVITY_CONTENT_SIZE,
    OFF_DRAWABLE_DIV_INNER,
    OFF_DRAWABLE_DIV_INTERACTIVITY,
    OFF_WINDOW_INVALIDATOR,
    OFF_INVALIDATOR_DIRTY,
    OFF_APP_WINDOWS,
    OFF_WINDOW_VIEW_STACK_LEN,
    OFF_WINDOW_CONTENT_MASK_LEN,
    OFF_APP_PENDING_UPDATES,
    OFF_APP_ENTITIES,
    OFF_CHAT_BOX,
    OFF_CHAT_BOX_TEXT,
    OFF_CHAT_ENTER_PICKS,
    OFF_CHAT_LIST_ROW,
    OFF_CHAT_FOCUS_MESSAGE,
    OFF_CHAT_ITEMS,
    OFF_CHAT_STATE,
    OFF_CHAT_STATE_REPLY,
    OFF_CHAT_STATE_EDIT,
    OFF_ITEM_ID,
    OFF_ITEM_LIST,
    OFF_ITEM_MESSAGE,
    OFF_MESSAGE_FLAGS,
    OFF_MESSAGE_TYPE,
    OFF_MESSAGE_ID,
    OFF_MESSAGE_SIZE,
    OFF_TIMELINE_CHANNEL,
    OFF_TIMELINE_DUE,
    OFF_ACCOUNT_COUNT,
    OFF_ACCOUNT_CLIENT,
    OFF_ACCOUNT_ID,
    OFF_USER_SETTINGS,
    OFF_USER_SETTINGS_LOADED,
    OFF_ACCOUNT_SESSION,
    OFF_MARK_CHANNELS_STATE,
    OFF_MENU_TRANSLATE_MESSAGE,
    OFF_MESSAGE_TEXT_LEN,
    OFF_MENU_EXPRESSION,
    OFF_MENU_MESSAGE,
    OFF_HTTP_CLIENT,
    OFF_NODE_CHILDREN,
    OFF_NODE_LABELS,
    OFF_NODE_LABELS_NAME,
    OFF_NODE_RARE,
    OFF_NODE_RARE_GROUP,
    OFF_NODE_RARE_ID,
    OFF_NODE_STYLE,
    OFF_NODE_ROLE,
    OFF_NODE_RARE_LAYOUT,
    OFF_NODE_ROLE_OF_NAMES,
    OFF_PROFILE_USER,
    OFF_TOAST_KIND,
    OFF_TOAST_ID,
    OFF_TOOLTIP_OPTIONS_SIZE,
    OFF_CLICKABLE_SIZE,
    OFF_CLICKABLE_ON_CLICK,
    OFF_CLICKABLE_NO_DRAG,
    OFF_TITLE_BAR_UPDATE_ICON,
    OFF_MANA_PALETTE_SIZE,
    OFF_THEME_SATURATION,
    OFF_FONTS_VERSION,
    OFF_BUILT_IN_THEME_SIZE,
    OFF_BUILT_IN_THEME_COUNT,
    OFF_BUILT_IN_THEME_PALETTE,
    OFF_MANA_SWITCH_DESC_SIZE,
    OFF_MANA_CHECKBOX_DESC_SIZE,
    OFF_MANA_RADIO_DESC_SIZE,
    OFF_LEY_PROGRESS_BAR_DESC_SIZE,
    OFF_LEY_SPINNER_DESC_SIZE,
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildFingerprint {
    pub file_version: String,
    pub file_size: u64,
    pub image_size: u32,
    pub sampled_blake3: String,
    pub schema_version: u32,
}

impl BuildFingerprint {
    pub fn matches(&self, other: &Self) -> bool {
        self.file_version == other.file_version
            && self.file_size == other.file_size
            && self.image_size == other.image_size
            && self.sampled_blake3 == other.sampled_blake3
            && self.schema_version == other.schema_version
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct StyleOffsetMap {
    pub struct_size: usize,
    pub interactivity_style_ptr_offset: usize,
    pub fields: BTreeMap<String, usize>,
    #[serde(default)]
    pub text_struct_size: usize,
    #[serde(default)]
    pub text_fields: BTreeMap<String, usize>,
}

fn check_ranges_non_overlapping(
    map: &BTreeMap<String, usize>,
    struct_size: usize,
    field_sizes: &[(&str, usize)],
) -> bool {
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for &(name, size) in field_sizes {
        if let Some(&start) = map.get(name) {
            let Some(end) = start.checked_add(size) else {
                return false;
            };
            if end > struct_size || size == 0 {
                return false;
            }
            ranges.push((start, end));
        }
    }
    ranges.sort_unstable_by_key(|&(start, _)| start);
    for window in ranges.windows(2) {
        if window[0].1 > window[1].0 {
            return false;
        }
    }
    true
}

impl StyleOffsetMap {
    pub fn field(&self, name: &str) -> Option<usize> {
        self.fields.get(name).copied()
    }

    pub fn text_field(&self, name: &str) -> Option<usize> {
        self.text_fields.get(name).copied()
    }

    pub fn validate_bounds(&self) -> bool {
        if self.struct_size == 0 {
            return false;
        }
        self.fields.values().all(|&offset| offset < self.struct_size)
    }

    pub fn validate_text_bounds(&self) -> bool {
        if self.text_struct_size == 0 {
            return false;
        }
        self.text_fields
            .values()
            .all(|&offset| offset < self.text_struct_size)
    }

    pub fn validate_non_overlapping(&self, field_sizes: &[(&str, usize)]) -> bool {
        check_ranges_non_overlapping(&self.fields, self.struct_size, field_sizes)
    }

    pub fn validate_text_non_overlapping(&self, field_sizes: &[(&str, usize)]) -> bool {
        check_ranges_non_overlapping(&self.text_fields, self.text_struct_size, field_sizes)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct LocatorTable {
    pub fingerprint: Option<BuildFingerprint>,
    pub resolved_caps: u64,
    pub quarantined_hooks: Vec<String>,
    pub rvas: BTreeMap<String, u64>,
    pub globals: BTreeMap<String, u64>,
    pub struct_offsets: BTreeMap<String, usize>,
    pub style_map: StyleOffsetMap,
}

impl LocatorTable {
    pub fn caps(&self) -> SunriseCaps {
        SunriseCaps::from_bits_truncate(self.resolved_caps)
    }

    pub fn set_caps(&mut self, caps: SunriseCaps) {
        self.resolved_caps = caps.bits();
    }

    pub fn enable_cap(&mut self, cap: SunriseCaps) {
        self.resolved_caps |= cap.bits();
    }

    pub fn disable_cap(&mut self, cap: SunriseCaps) {
        self.resolved_caps &= !cap.bits();
    }

    pub fn has_cap(&self, cap: SunriseCaps) -> bool {
        self.caps().contains(cap)
    }

    pub fn rva(&self, key: &str) -> Option<u64> {
        self.rvas.get(key).copied()
    }

    pub fn global(&self, key: &str) -> Option<u64> {
        self.globals.get(key).copied()
    }

    pub fn offset(&self, key: &str) -> Option<usize> {
        self.struct_offsets.get(key).copied()
    }

    pub fn is_quarantined(&self, hook_id: &str) -> bool {
        self.quarantined_hooks.iter().any(|h| h == hook_id)
    }

    pub fn quarantine(&mut self, hook_id: impl Into<String>) {
        let id = hook_id.into();
        if !self.is_quarantined(&id) {
            self.quarantined_hooks.push(id);
        }
    }

    pub fn unquarantine(&mut self, hook_id: &str) {
        self.quarantined_hooks.retain(|h| h != hook_id);
    }

    pub fn missing_rvas(&self) -> Vec<&'static str> {
        CANONICAL_RVA_KEYS
            .iter()
            .copied()
            .filter(|k| !self.rvas.contains_key(*k))
            .collect()
    }

    pub fn missing_globals(&self) -> Vec<&'static str> {
        CANONICAL_GLOBAL_KEYS
            .iter()
            .copied()
            .filter(|k| !self.globals.contains_key(*k))
            .collect()
    }

    pub fn missing_offsets(&self) -> Vec<&'static str> {
        CANONICAL_OFFSET_KEYS
            .iter()
            .copied()
            .filter(|k| !self.struct_offsets.contains_key(*k))
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedFallbackManifest {
    pub image_sha256: String,
    pub schema_version: u32,
    pub issued_at_unix: u64,
    pub locators: LocatorTable,
    pub signature_hex: String,
}
