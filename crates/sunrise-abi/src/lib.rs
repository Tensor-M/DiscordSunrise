pub mod bridge;
pub mod caps;
pub mod css;
pub mod locators;
pub mod proto;
pub mod sandbox;
pub mod store;
pub mod ui;
pub mod watchdog;

pub use bridge::{
    ActionKeybindRegistry, BridgeError, HostBridge, MetaStore, NoticeLevel, NoticeRequest,
    PluginManifest, PluginNotifier, PluginPermission, PluginSettingDef, RestDispatcher,
    SettingOptionType, SettingSelectChoice, SlotCommitSink, StorageProvider, StylesheetRegistry,
    SyntheticGatewayInjector,
};
pub use caps::SunriseCaps;
pub use css::{
    A11yMeta, AlignValue, Combinator, CompiledRule, CompiledSelector, CompiledStylesheet,
    DisplayValue, EffectPatch, FontFaceSpec, JustifyValue, KeyframeDef, KeyframeStop, LayerOrder,
    LengthValue, OverflowValue, PositionValue, SelectorCompound, SelectorPredicate, ShadowSpec,
    SymbolId, SymbolInterner, TaffyPatch, ThemeImportDiagnostic, ThemeMetadata, TransitionSpec,
    VisualStylePatch, WallpaperSpec,
};
pub use locators::{
    BuildFingerprint, CANONICAL_GLOBAL_KEYS, CANONICAL_OFFSET_KEYS, CANONICAL_RVA_KEYS,
    GLOBAL_ACTION_LIST_HEAD, GLOBAL_GATEWAY_HASHMAP, GLOBAL_TRACKING_LIVE_BYTES,
    LOCATOR_SCHEMA_VERSION, LocatorTable, OFF_DIV_CHILDREN, OFF_DIV_SIZE, OFF_DRAWABLE_DIV_INNER,
    OFF_DRAWABLE_DIV_INTERACTIVITY, OFF_INTERACTIVITY_ELEMENT_ID, OFF_INTERACTIVITY_SIZE,
    OFF_INTERACTIVITY_STYLE_PTR, OFF_INTERACTIVITY_TOOLTIP, OFF_LEY_PROGRESS_BAR_DESC_SIZE,
    OFF_LEY_SPINNER_DESC_SIZE, OFF_MANA_CHECKBOX_DESC_SIZE, OFF_MANA_PALETTE_SIZE,
    OFF_MANA_RADIO_DESC_SIZE, OFF_MANA_SWITCH_DESC_SIZE, OFF_STYLE_SIZE,
    OFF_WINDOW_ELEM_HASH_STACK, OFF_WINDOW_ELEM_ID_STACK, OFF_WINDOW_INVALIDATOR,
    OFF_APP_WINDOWS, OFF_INVALIDATOR_DIRTY, OFF_WINDOW_CONTENT_MASK_LEN, OFF_WINDOW_LAYOUT_FRAME_STACK, OFF_WINDOW_VIEW_STACK_LEN, RVA_A11Y_TREE_SNAPSHOT, RVA_ANY_DIV_PREPAINT,
    RVA_ANY_DIV_REQUEST_LAYOUT, RVA_ANY_ELEMENT_DROP, RVA_ANY_STATEFUL_DIV_PAINT,
    RVA_ASSET_SOURCE_LOAD, RVA_COMPOSER_APPS, RVA_COMPOSER_GIFT_MOUNT_RENDER,
    RVA_COMPOSER_STICKER, RVA_DCOMP_HDR_SWAPCHAIN, RVA_DCOMP_SDR_SWAPCHAIN,
    RVA_DISCORD_BOUNDS_TREE, RVA_DISCORD_CACHED_VIEWS_A, RVA_DISCORD_CACHED_VIEWS_B,
    RVA_DISCORD_DAMAGE_DIFF, RVA_DIV_LAYOUT_CORE, RVA_DIV_SET_ID_STR, RVA_DIV_SET_TEXT,
    RVA_DIV_SET_TOOLTIP, RVA_DWRITE_INIT, RVA_ELEM_ID_AS_SLICE, RVA_ELEM_ID_GUARD_DROP,
    RVA_ELEM_ID_PUSH, RVA_GATEWAY_DISPATCH_SINGLE, RVA_GATEWAY_LOOKUP,
    RVA_GATEWAY_REGISTRY_BUILDER, RVA_GPUI_APP_REFRESH_WINDOWS, RVA_GPUI_DIV_INTO_ANY,
    RVA_GPUI_DIV_NEW, RVA_GPUI_DIV_REQUEST_LAYOUT, RVA_GPUI_STYLE_DEBUG_FMT,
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
    RVA_WINDOW_NOTIFY_NEXT_FRAME, SignedFallbackManifest,
    StyleOffsetMap,
};
pub use proto::{
    CommandDef, CommandInvocation, CommandOption, CommandOptionType, CommandResult, DispatchPhase,
    EndpointRuleAction, EndpointRuleSpec, GatewayEvent, GatewayInterceptOutcome, HttpMethod,
    KeybindDef, RestRequest, RestResponse, SyntheticReplayRequest, is_sensitive_header,
    matches_endpoint_path_pattern, normalize_endpoint_path,
};
pub use sandbox::{
    BLOCKED_HKCU_SUBKEYS, FORBIDDEN_SANDBOX_FILES, REQUIRED_SANDBOX_FLAGS, SANDBOX_ENV_VAR,
    SandboxGuardEvent, SandboxPaths, build_sandbox_args, is_blocked_registry_subkey,
    is_path_inside, is_sandbox_isolated,
};
pub use store::{
    ActivityRecord, ChannelRecord, GuildRecord, HydrationLevel, MemberRecord, MessageEdit,
    MessageRecord, PresenceRecord, ReadStateRecord, RelationshipRecord, RoleRecord,
    ShadowStoreReader, ShadowStoreStats, Snowflake, TypingRecord, UserRecord, VoiceStateRecord,
};
pub use ui::{
    BindTarget, CANONICAL_SLOTS, ChatbarAnchor, ChatbarButtonSpec, ColorValue, ContextMenuItemSpec,
    Edges, ExprValue, FlexDir, GuiMutationAction, GuiMutationRule, GuiSelector, HandlerId,
    IntrinsicSize, ModalSize, ModalSpec, MotionPreset, NodeId, OwnedUiEvent,
    PluginSettingsSectionSpec, SLOT_CHANNEL_LIST_DECORATOR, SLOT_CHATBAR_BUTTON, SLOT_CONTEXT_MENU,
    SLOT_HEADERBAR_ACTION, SLOT_MEMBER_LIST_DECORATOR, SLOT_MESSAGE_ACCESSORY, SLOT_MESSAGE_AUTHOR,
    SLOT_MESSAGE_HEADER, SLOT_MESSAGE_POPOVER, SLOT_MESSAGE_ROW, SLOT_MESSAGE_TIME,
    SLOT_PROFILE_BADGE, SLOT_SERVER_LIST_ITEM, SLOT_SETTINGS_PAGE, SLOT_USER_AREA_BUTTON,
    SLOT_USER_AREA_PANEL, SLOT_USERNAME_BADGES, ScrollPolicy, SlotCommitBatch, SlotDiagnostics,
    SlotStatus, StyleProps, TabItemSpec, TemplateChildSpec, TemplateDef, TemplateExpr, UiEvent,
    UiNode, UiOp, WidgetType, parse_snowflake_element_id,
};
pub use watchdog::{
    BOOT_STATE_MAGIC, BOOT_STATE_SIZE, BOOT_STATE_VERSION, BootPhase, BootStage, BootState,
    EARLY_CRASH_WINDOW_MS, FAILURE_THRESHOLD_MINIMAL, FAILURE_THRESHOLD_PARTIAL,
    FAILURE_THRESHOLD_VANILLA, HOOK_NAME_CAP, MAX_QUARANTINED_HOOKS, QUARANTINE_NAME_CAP,
};
