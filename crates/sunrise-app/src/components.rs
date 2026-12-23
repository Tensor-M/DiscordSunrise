use gpui::{
    Animation, AnimationExt, BoxShadow, Div, FontWeight, Rgba, Role, SharedString, Stateful,
    Toggled, WindowControlArea, div, img, point, prelude::*, px, svg,
};
use std::time::Duration;

use crate::assets::{CHECK, CLOSE, MARK, MINIMIZE};
use crate::summary::Dot;
use crate::theme;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ButtonLook {
    Primary,
    Secondary,
    Critical,
    CriticalText,
}

impl ButtonLook {
    fn fills(self) -> [Rgba; 3] {
        match self {
            Self::Primary => [
                theme::primary(),
                theme::primary_hover(),
                theme::primary_active(),
            ],
            Self::Critical => [
                theme::critical(),
                theme::critical_hover(),
                theme::critical_active(),
            ],
            Self::Secondary => [
                theme::secondary(),
                theme::secondary_hover(),
                theme::secondary_active(),
            ],
            Self::CriticalText => [theme::quiet(), theme::quiet_hover(), theme::quiet_active()],
        }
    }

    fn text(self) -> Rgba {
        match self {
            Self::CriticalText => theme::text_critical(),
            _ => theme::text_strong(),
        }
    }
}

fn focus_ring() -> Vec<BoxShadow> {
    vec![BoxShadow {
        color: theme::focus_ring().into(),
        offset: point(px(0.), px(0.)),
        blur_radius: px(0.),
        spread_radius: px(2.),
        inset: false,
    }]
}

pub fn button(
    id: &'static str,
    label: &'static str,
    look: ButtonLook,
    busy: bool,
) -> Stateful<Div> {
    let [fill, hover, active] = look.fills();
    let base = div()
        .id(id)
        .role(Role::Button)
        .aria_label(label)
        .flex()
        .items_center()
        .justify_center()
        .h(theme::BUTTON_HEIGHT)
        .px_5()
        .rounded(theme::CORNER)
        .border_1()
        .border_color(theme::button_border())
        .bg(fill)
        .text_color(look.text())
        .text_size(px(15.))
        .font_weight(FontWeight::MEDIUM);
    if busy {
        return base.child(loading_dots());
    }
    base.tab_index(0)
        .cursor_pointer()
        .hover(move |style| style.bg(hover))
        .active(move |style| style.bg(active))
        .focus_visible(|style| style.shadow(focus_ring()))
        .child(label)
}

fn loading_dots() -> Div {
    let dot = |index: usize| {
        div()
            .size(px(7.))
            .rounded_full()
            .bg(theme::text_strong())
            .with_animation(
                ("loading-dot", index),
                Animation::new(Duration::from_millis(1200)).repeat(),
                move |dot, progress| {
                    let shifted = (progress - index as f32 * 0.16).rem_euclid(1.0);
                    let closeness = (1.0 - (shifted - 0.25).abs() * 4.0).max(0.0);
                    dot.opacity(0.35 + 0.65 * closeness)
                },
            )
    };
    div().flex().gap(px(5.)).children((0..3).map(dot))
}

pub fn checkbox(id: &'static str, label: &'static str, checked: bool) -> Stateful<Div> {
    let mut square = div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(22.))
        .rounded(px(6.))
        .border_1();
    if checked {
        square = square
            .bg(theme::primary())
            .border_color(theme::primary())
            .child(
                svg()
                    .path(CHECK)
                    .size(px(16.))
                    .text_color(theme::text_strong()),
            );
    } else {
        square = square.border_color(theme::checkbox_border());
    }
    div()
        .id(id)
        .role(Role::CheckBox)
        .aria_label(label)
        .aria_toggled(if checked {
            Toggled::True
        } else {
            Toggled::False
        })
        .tab_index(0)
        .flex()
        .items_center()
        .gap_3()
        .p_1()
        .rounded(theme::CORNER)
        .bg(theme::dialog())
        .focus_visible(|style| style.shadow(focus_ring()))
        .cursor_pointer()
        .child(square)
        .child(label)
}

pub fn detail_row(label: &'static str, value: impl Into<SharedString>) -> Div {
    div()
        .flex()
        .justify_between()
        .gap_4()
        .px_4()
        .py(px(11.))
        .child(div().text_color(theme::text_subtle()).child(label))
        .child(
            div()
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme::text())
                .child(value.into()),
        )
}

pub fn error_notice(error: SharedString) -> Stateful<Div> {
    div()
        .id("error")
        .role(Role::Alert)
        .aria_label(error.clone())
        .mx(theme::EDGE)
        .px_4()
        .py_3()
        .rounded(theme::CORNER)
        .bg(theme::critical_fill())
        .text_color(theme::text_critical())
        .child(error)
}

pub fn avatar(dot: Dot) -> Div {
    let ring = theme::AVATAR_RING;
    div()
        .relative()
        .size(theme::AVATAR_SIZE + ring * 2.)
        .rounded_full()
        .bg(theme::background())
        .p(ring)
        .child(
            div()
                .flex()
                .items_center()
                .justify_center()
                .size_full()
                .rounded_full()
                .bg(theme::panel())
                .child(img(MARK).size(px(56.))),
        )
        .child(
            div()
                .absolute()
                .right(px(4.))
                .bottom(px(4.))
                .child(status_dot(dot)),
        )
}

fn status_dot(dot: Dot) -> Div {
    let size = theme::DOT_SIZE;
    let base = div().relative().size(size).rounded_full().overflow_hidden();
    let shape = match dot {
        Dot::Online => base.bg(theme::dot_online()),
        Dot::Idle => base.bg(theme::dot_idle()).child(
            div()
                .absolute()
                .left(size * -0.18)
                .top(size * -0.18)
                .size(size * 0.76)
                .rounded_full()
                .bg(theme::background()),
        ),
        Dot::Busy => base
            .bg(theme::dot_busy())
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .w(size * 0.6)
                    .h(size * 0.24)
                    .rounded_full()
                    .bg(theme::background()),
            ),
        Dot::Offline => base.border_4().border_color(theme::dot_offline()),
    };
    div()
        .p(theme::DOT_RING)
        .rounded_full()
        .bg(theme::background())
        .child(shape)
}

fn window_button(
    id: &'static str,
    label: &'static str,
    icon: &'static str,
    area: WindowControlArea,
    hover: Rgba,
) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label)
        .window_control_area(area)
        .flex()
        .items_center()
        .justify_center()
        .w(px(44.))
        .h_full()
        .hover(move |style| style.bg(hover))
        .child(
            svg()
                .path(icon)
                .size(px(15.))
                .text_color(theme::text_strong()),
        )
}

pub fn title_bar() -> Div {
    div()
        .absolute()
        .top_0()
        .left_0()
        .flex()
        .w_full()
        .h(theme::TITLE_BAR_HEIGHT)
        .child(
            div()
                .flex_1()
                .h_full()
                .window_control_area(WindowControlArea::Drag),
        )
        .child(window_button(
            "minimize",
            "Minimize",
            MINIMIZE,
            WindowControlArea::Min,
            theme::title_hover(),
        ))
        .child(window_button(
            "close",
            "Close",
            CLOSE,
            WindowControlArea::Close,
            theme::critical(),
        ))
}
