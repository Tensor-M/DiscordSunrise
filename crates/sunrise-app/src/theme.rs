use gpui::{Pixels, Rgba, px, rgba};

pub const FONT: &str = "Onest";

pub const WINDOW_WIDTH: Pixels = px(440.);
pub const WINDOW_HEIGHT: Pixels = px(484.);
pub const BANNER_HEIGHT: Pixels = px(132.);
pub const TITLE_BAR_HEIGHT: Pixels = px(32.);
pub const AVATAR_SIZE: Pixels = px(88.);
pub const AVATAR_RING: Pixels = px(6.);
pub const DOT_SIZE: Pixels = px(18.);
pub const DOT_RING: Pixels = px(5.);
pub const BUTTON_HEIGHT: Pixels = px(40.);
pub const EDGE: Pixels = px(20.);
pub const CORNER: Pixels = px(8.);

macro_rules! colors {
    ($($name:ident = $value:literal;)*) => {
        $(pub fn $name() -> Rgba { rgba($value) })*
    };
}

colors! {
    background = 0x1a1a1eff;
    panel = 0x202024ff;
    panel_border = 0x97979f1f;
    dialog = 0x28282dff;
    scrim = 0x000000b3;
    text_strong = 0xfbfbfbff;
    text = 0xefeff1ff;
    text_subtle = 0xabacb2ff;
    text_critical = 0xf87e7aff;
    critical_fill = 0xd22d3929;
    focus_ring = 0x4d96eeff;
    primary = 0x5865f2ff;
    primary_hover = 0x4452bbff;
    primary_active = 0x3a48a3ff;
    secondary = 0x35353bff;
    secondary_hover = 0x3a3a3fff;
    secondary_active = 0x3e3e44ff;
    quiet = 0x29292eff;
    quiet_hover = 0x2e2e33ff;
    quiet_active = 0x333338ff;
    critical = 0xd22d39ff;
    critical_hover = 0xa9232eff;
    critical_active = 0x971d28ff;
    button_border = 0xffffff14;
    checkbox_border = 0x97979fa3;
    dot_online = 0x43a25aff;
    dot_idle = 0xca9654ff;
    dot_busy = 0xd83a42ff;
    dot_offline = 0x82838bff;
    title_hover = 0xffffff24;
}
