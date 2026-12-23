use bitflags::bitflags;
use serde::{Deserialize, Serialize};

bitflags! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
    pub struct SunriseCaps: u64 {
        const OVERLAY_DCOMP      = 1 << 0;
        const UNDERLAY_WALLPAPER = 1 << 1;
        const FONT_OVERRIDE      = 1 << 2;
        const WINDOW_SUBCLASS    = 1 << 3;
        const SANDBOX_SHIELD     = 1 << 4;
        const LOCAL_PROXY_NET    = 1 << 5;

        const TRACKING_ALLOC     = 1 << 10;
        const GATEWAY_DISPATCH   = 1 << 11;
        const HTTP_TRANSPORT     = 1 << 12;
        const THEME_TOKENS       = 1 << 13;
        const CUSTOM_ACTIONS     = 1 << 14;
        const TAFFY_LAYOUT       = 1 << 15;
        const ELEMENT_ID_STACK   = 1 << 16;

        const GPUI_STYLE_PATCH   = 1 << 20;
        const NATIVE_DIV_SPLICE  = 1 << 21;
        const LEYLINE_MENUS      = 1 << 22;
        const LEYLINE_MODALS     = 1 << 23;
        const SETTINGS_PAGE      = 1 << 24;
        const MESSAGE_SLOTS      = 1 << 25;
        const SHELL_SLOTS        = 1 << 26;
        const WEB_STUDIO         = 1 << 27;

        const GPUI_TEXT_STYLE     = 1 << 28;
        const MANA_PALETTE_TOKENS = 1 << 29;
        const ANY_ELEMENT_DROP    = 1 << 30;
        const INVALIDATOR_PACING  = 1 << 31;
        const MANA_SWITCH         = 1 << 32;
        const MANA_CHECKBOX       = 1 << 33;
        const MANA_RADIO          = 1 << 34;
        const LEY_PROGRESS_BAR    = 1 << 35;
        const LEY_SPINNER         = 1 << 36;
        const LEY_TOOLTIP         = 1 << 37;
        const MANA_ICON           = 1 << 38;
        const CHAT_COMMANDS       = 1 << 39;
        const COMMAND_LIST        = 1 << 40;
        const TITLE_BAR_UPDATE    = 1 << 41;
        const CHAT_REPLY          = 1 << 42;
        const CHAT_EDITS          = 1 << 44;
        const SHOW_ACTIVITY       = 1 << 45;
        const MARK_READ           = 1 << 46;
        const LOADED_MESSAGES     = 1 << 48;
        const NODE_RENDER         = 1 << 49;
        const VOICE_VOLUME        = 1 << 47;
        const GATEWAY_LOGIN       = 1 << 50;
    }
}

impl SunriseCaps {
    pub fn tier0() -> Self {
        Self::OVERLAY_DCOMP
            | Self::UNDERLAY_WALLPAPER
            | Self::FONT_OVERRIDE
            | Self::WINDOW_SUBCLASS
            | Self::SANDBOX_SHIELD
            | Self::LOCAL_PROXY_NET
    }

    pub fn tier1() -> Self {
        Self::TRACKING_ALLOC
            | Self::GATEWAY_DISPATCH
            | Self::HTTP_TRANSPORT
            | Self::THEME_TOKENS
            | Self::CUSTOM_ACTIONS
            | Self::TAFFY_LAYOUT
            | Self::ELEMENT_ID_STACK
    }

    pub fn tier2() -> Self {
        Self::GPUI_STYLE_PATCH
            | Self::NATIVE_DIV_SPLICE
            | Self::LEYLINE_MENUS
            | Self::LEYLINE_MODALS
            | Self::SETTINGS_PAGE
            | Self::MESSAGE_SLOTS
            | Self::SHELL_SLOTS
            | Self::WEB_STUDIO
    }

    pub fn tier_components() -> Self {
        Self::GPUI_TEXT_STYLE
            | Self::MANA_PALETTE_TOKENS
            | Self::ANY_ELEMENT_DROP
            | Self::INVALIDATOR_PACING
            | Self::MANA_SWITCH
            | Self::MANA_CHECKBOX
            | Self::MANA_RADIO
            | Self::LEY_PROGRESS_BAR
            | Self::LEY_SPINNER
            | Self::LEY_TOOLTIP
            | Self::MANA_ICON
            | Self::CHAT_COMMANDS
            | Self::COMMAND_LIST
            | Self::TITLE_BAR_UPDATE
            | Self::CHAT_REPLY
            | Self::CHAT_EDITS
            | Self::SHOW_ACTIVITY
            | Self::MARK_READ
            | Self::LOADED_MESSAGES
            | Self::NODE_RENDER
            | Self::VOICE_VOLUME
            | Self::GATEWAY_LOGIN
    }

    pub fn all_verified() -> Self {
        Self::tier0() | Self::tier1() | Self::tier2() | Self::tier_components()
    }

    pub fn names(self) -> Vec<&'static str> {
        self.iter_names().map(|(name, _)| name).collect()
    }
}
