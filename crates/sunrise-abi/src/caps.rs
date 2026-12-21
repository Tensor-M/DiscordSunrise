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

    pub fn names(self) -> Vec<&'static str> {
        self.iter_names().map(|(name, _)| name).collect()
    }
}
