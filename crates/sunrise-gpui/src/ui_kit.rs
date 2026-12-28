//! Discord's Mana design system for Sunrise's own pages and for plugin UI.
//!
//! A page is a tree of [`RetainedNode`]s built from the component functions below. The sizes,
//! colours and timings are the ones Phoenix's `mana-gpui` uses, so a Sunrise page looks like the
//! Discord page next to it. [`materialize_retained_node`] turns a tree into Phoenix elements,
//! and [`materialize_vnode_tree`] does the same for the trees plugins send.
//!
//! Hover, press, focus and value changes animate on their own as long as the element has an id
//! and the render runs inside a `MotionPass`.

mod clock;
mod paint;
pub(crate) mod select;
mod vnode;

pub use clock::{clock_text, clock_value, format_clock, next_clock_change, unix_ms};
pub use paint::{materialize_retained_node, resolve_node_tree};
pub use select::{Select, SelectOption};
pub use vnode::{VnodeContext, materialize_vnode_tree, vnode_to_retained};

use std::sync::Arc;
use sunrise_abi::{
    AlignValue, BindTarget, ColorValue, DisplayValue, Edges, FlexDir, HandlerId, HoverMotion,
    JustifyValue, LengthValue, MotionPreset, OverflowValue, PositionValue, ShadowSpec, TabItemSpec, TaffyPatch,
    UiEvent, VisualStylePatch,
};

use crate::interaction::{PaintLayer, SliderDragSpec, hovered_element_id, text_input_caret};
use crate::seams::StyleExtraPatch;
use crate::splicer::{CURSOR_STYLE_IBEAM, CURSOR_STYLE_POINTING_HAND};
use crate::theme_tokens::{ColorToken, ManaThemeTokens, mana};

pub const MONOSPACE_FONT: &str = "gg sans mono";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SwitchStyleMode {
    /// Mana's switch drawn by Sunrise, so that hover and press states work.
    #[default]
    Drawn,
    /// Phoenix's own switch element where this build of Discord has it.
    ManaOfficial,
}

/// Mana's control heights.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ControlSize {
    Small,
    #[default]
    Medium,
    Large,
}

#[derive(Debug, Clone, Default)]
pub struct UiStyle {
    pub taffy: TaffyPatch,
    pub visual: VisualStylePatch,
    pub extra: StyleExtraPatch,
    /// Colours, border and opacity to blend to while the pointer is over the element.
    pub hover: Option<Box<UiStyle>>,
    /// The same while the primary button is held down on it, on top of `hover`.
    pub pressed: Option<Box<UiStyle>>,
    /// Timing of the two blends. Mana's button timing if not set.
    pub motion: Option<MotionPreset>,
}

impl UiStyle {
    pub fn row(mut self) -> Self {
        self.taffy.display = Some(DisplayValue::Flex);
        self.taffy.flex_direction = Some(FlexDir::Row);
        self
    }

    pub fn col(mut self) -> Self {
        self.taffy.display = Some(DisplayValue::Flex);
        self.taffy.flex_direction = Some(FlexDir::Column);
        self
    }

    pub fn flex_grow(mut self, v: f32) -> Self {
        self.taffy.flex_grow = Some(v);
        self
    }

    pub fn flex_shrink(mut self, v: f32) -> Self {
        self.taffy.flex_shrink = Some(v);
        self
    }

    pub fn flex_basis(mut self, v: LengthValue) -> Self {
        self.extra.flex_basis = Some(v);
        self
    }

    pub fn wrap(mut self) -> Self {
        self.extra.flex_wrap = Some(true);
        self
    }

    pub fn w_full(mut self) -> Self {
        self.taffy.width = Some(LengthValue::Percent(100.0));
        self
    }

    pub fn gap(mut self, px: f32) -> Self {
        self.taffy.gap_x = Some(LengthValue::Px(px));
        self.taffy.gap_y = Some(LengthValue::Px(px));
        self
    }

    pub fn gap_xy(mut self, x: f32, y: f32) -> Self {
        self.taffy.gap_x = Some(LengthValue::Px(x));
        self.taffy.gap_y = Some(LengthValue::Px(y));
        self
    }

    pub fn p(mut self, px: f32) -> Self {
        self.taffy.padding = Some([Some(LengthValue::Px(px)); 4]);
        self
    }

    pub fn px(mut self, px: f32) -> Self {
        let cur = self.taffy.padding.unwrap_or([None; 4]);
        self.taffy.padding = Some([
            cur[0],
            Some(LengthValue::Px(px)),
            cur[2],
            Some(LengthValue::Px(px)),
        ]);
        self
    }

    pub fn py(mut self, px: f32) -> Self {
        let cur = self.taffy.padding.unwrap_or([None; 4]);
        self.taffy.padding = Some([
            Some(LengthValue::Px(px)),
            cur[1],
            Some(LengthValue::Px(px)),
            cur[3],
        ]);
        self
    }

    pub fn pad(mut self, edges: Edges) -> Self {
        self.taffy.padding = Some([
            Some(LengthValue::Px(edges.top)),
            Some(LengthValue::Px(edges.right)),
            Some(LengthValue::Px(edges.bottom)),
            Some(LengthValue::Px(edges.left)),
        ]);
        self
    }

    pub fn margin(mut self, edges: Edges) -> Self {
        self.taffy.margin = Some([
            Some(LengthValue::Px(edges.top)),
            Some(LengthValue::Px(edges.right)),
            Some(LengthValue::Px(edges.bottom)),
            Some(LengthValue::Px(edges.left)),
        ]);
        self
    }

    pub fn w(mut self, px: f32) -> Self {
        self.taffy.width = Some(LengthValue::Px(px));
        self
    }

    pub fn h(mut self, px: f32) -> Self {
        self.taffy.height = Some(LengthValue::Px(px));
        self
    }

    pub fn size(mut self, w: f32, h: f32) -> Self {
        self.taffy.width = Some(LengthValue::Px(w));
        self.taffy.height = Some(LengthValue::Px(h));
        self
    }

    pub fn min_size(mut self, w: Option<f32>, h: Option<f32>) -> Self {
        self.taffy.min_width = w.map(LengthValue::Px);
        self.taffy.min_height = h.map(LengthValue::Px);
        self
    }

    pub fn max_w(mut self, px: f32) -> Self {
        self.taffy.max_width = Some(LengthValue::Px(px));
        self
    }

    pub fn radius(mut self, px: f32) -> Self {
        self.visual.corner_radii = Some(Edges::all(px));
        self
    }

    pub fn border(mut self, width: f32, color: ColorValue) -> Self {
        self.visual.border_widths = Some(Edges::all(width));
        self.visual.border_color = Some(color);
        self
    }

    pub fn bg(mut self, color: ColorValue) -> Self {
        self.visual.background = Some(color);
        self
    }

    pub fn fg(mut self, color: ColorValue) -> Self {
        self.visual.text_color = Some(color);
        self
    }

    pub fn opacity(mut self, a: f32) -> Self {
        self.visual.opacity = Some(a.clamp(0.0, 1.0));
        self
    }

    pub fn font_size(mut self, px: f32) -> Self {
        self.visual.font_size = Some(px);
        self
    }

    pub fn font_weight(mut self, weight: u16) -> Self {
        self.visual.font_weight = Some(weight);
        self
    }

    pub fn line_height(mut self, px: f32) -> Self {
        self.visual.line_height = Some(px);
        self
    }

    pub fn font_family(mut self, fam: impl Into<String>) -> Self {
        self.visual.font_family = Some(fam.into());
        self
    }

    pub fn text_sm(self) -> Self {
        self.font_size(12.0).line_height(16.0)
    }

    pub fn text_md(self) -> Self {
        self.font_size(14.0).line_height(18.0)
    }

    pub fn text_lg(self) -> Self {
        self.font_size(16.0).line_height(20.0)
    }

    pub fn nowrap(mut self) -> Self {
        self.extra.nowrap = true;
        self
    }

    /// One line that ends in an ellipsis when the parent is too narrow.
    pub fn truncate(mut self) -> Self {
        self.extra.truncate = true;
        self.taffy.min_width = Some(LengthValue::Px(0.0));
        self.overflow_hidden()
    }

    pub fn max_lines(mut self, lines: u32) -> Self {
        self.extra.max_lines = Some(lines);
        self.taffy.min_width = Some(LengthValue::Px(0.0));
        self.overflow_hidden()
    }

    pub fn align(mut self, align: AlignValue) -> Self {
        self.taffy.align_items = Some(align);
        self
    }

    pub fn justify(mut self, justify: JustifyValue) -> Self {
        self.taffy.justify_content = Some(justify);
        self
    }

    pub fn overflow_hidden(mut self) -> Self {
        self.taffy.overflow_x = Some(OverflowValue::Hidden);
        self.taffy.overflow_y = Some(OverflowValue::Hidden);
        self
    }

    /// Scrolls vertically. Needs an id on the element and a limited height.
    pub fn scroll_y(mut self) -> Self {
        self.taffy.overflow_x = Some(OverflowValue::Hidden);
        self.taffy.overflow_y = Some(OverflowValue::Scroll);
        self
    }

    pub fn cursor_pointer(mut self) -> Self {
        self.extra.mouse_cursor = Some(CURSOR_STYLE_POINTING_HAND);
        self
    }

    pub fn absolute(
        mut self,
        top: Option<f32>,
        right: Option<f32>,
        bottom: Option<f32>,
        left: Option<f32>,
    ) -> Self {
        self.taffy.position = Some(PositionValue::Absolute);
        self.taffy.inset = Some([
            top.map(LengthValue::Px),
            right.map(LengthValue::Px),
            bottom.map(LengthValue::Px),
            left.map(LengthValue::Px),
        ]);
        self
    }

    /// Moves the element without moving anything around it.
    pub fn shift(mut self, x: f32, y: f32) -> Self {
        self.taffy.position = Some(PositionValue::Relative);
        self.taffy.inset = Some([
            Some(LengthValue::Px(y)),
            None,
            None,
            Some(LengthValue::Px(x)),
        ]);
        self
    }

    pub fn border_edges(mut self, edges: Edges, color: ColorValue) -> Self {
        let edge = |px: f32| (px > 0.0).then_some(px);
        self.extra.border_widths_opt = Some([
            edge(edges.top),
            edge(edges.right),
            edge(edges.bottom),
            edge(edges.left),
        ]);
        self.visual.border_color = Some(color);
        self
    }

    /// Mana's `shadow-high`, for things that float above the page.
    pub fn shadow_high(mut self) -> Self {
        self.visual.box_shadow = Some(vec![ShadowSpec {
            offset_x: 0.0,
            offset_y: 12.0,
            blur_radius: 24.0,
            spread_radius: 0.0,
            color: Some(ColorValue::Rgba(0, 0, 0, 61)),
        }]);
        self
    }

    pub fn hover(mut self, hover_style: UiStyle) -> Self {
        self.hover = Some(Box::new(hover_style));
        self
    }

    pub fn pressed(mut self, pressed_style: UiStyle) -> Self {
        self.pressed = Some(Box::new(pressed_style));
        self
    }

    pub fn motion(mut self, preset: MotionPreset) -> Self {
        self.motion = Some(preset);
        self
    }
}

/// What a text field shows. `caret` is a byte offset into `value` and is only set while the
/// field has the focus.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct InputView {
    pub value: String,
    pub placeholder: String,
    pub caret: Option<usize>,
    pub password: bool,
    pub leading_icon: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub enum UiContent {
    #[default]
    None,
    Text(String),
    WrappedText(String),
    /// Drawn in the text colour around it when `color` is not set.
    Svg {
        path: String,
        size: f32,
        color: Option<ColorValue>,
        hover_motion: Option<HoverMotion>,
    },
    Picture {
        path: String,
        size: f32,
    },
    ManaIcon {
        icon_id: u16,
        size: f32,
        active: bool,
    },
    ManaSwitch {
        checked: bool,
        mode: SwitchStyleMode,
    },
    ManaCheckbox {
        checked: bool,
        has_border: bool,
        label: Option<String>,
    },
    ManaRadio {
        checked: bool,
        size: f32,
        label: Option<String>,
    },
    /// `ratio` is the position along the track, 0 to 1.
    ManaSlider {
        ratio: f32,
        value_label: Option<String>,
    },
    TextInput(InputView),
    ProgressBar {
        ratio: Option<f32>,
        indeterminate: bool,
        /// Fills the parent if not set.
        width: Option<f32>,
        height: f32,
        color: Option<ColorValue>,
    },
    Spinner {
        size: f32,
        color: Option<ColorValue>,
    },
    ThinSlider {
        ratio: f32,
        label: String,
        height: f32,
        color: Option<ColorValue>,
    },
}

#[derive(Clone, Default)]
pub struct RetainedNode {
    pub id: String,
    pub layer: PaintLayer,
    pub style: UiStyle,
    pub content: UiContent,
    pub children: Vec<RetainedNode>,
    pub tooltip: Option<String>,
    pub disabled: bool,
    pub hovered: bool,
    /// Takes clicks without reacting to them, so nothing behind the element does.
    pub blocks_clicks: bool,
    pub blocks_scroll: bool,
    pub show_on_hover: Option<bool>,
    /// How far it has popped up, from 0 to 1, the way Discord's own dialogs do.
    pub pop: Option<f32>,
    pub handler_id: Option<HandlerId>,
    pub plugin_id: Option<String>,
    pub surface_id: Option<String>,
    pub bind: Option<BindTarget>,
    pub slider: Option<SliderDragSpec>,
    pub focus_input: Option<(String, bool, bool, Option<String>)>,
    pub on_click: Option<Arc<dyn Fn() + Send + Sync>>,
    pub on_change: Option<Arc<dyn Fn(UiEvent) + Send + Sync>>,
}

impl RetainedNode {
    pub fn with_id(mut self, id: impl Into<String>) -> Self {
        self.id = id.into();
        self
    }

    pub fn with_layer(mut self, layer: PaintLayer) -> Self {
        self.layer = layer;
        self
    }

    pub fn with_tooltip(mut self, tip: impl Into<String>) -> Self {
        let s = tip.into();
        if !s.is_empty() {
            self.tooltip = Some(s);
        }
        self
    }

    pub fn with_disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn with_hovered(mut self, hovered: bool) -> Self {
        self.hovered = hovered;
        self
    }

    pub fn with_style(mut self, f: impl FnOnce(UiStyle) -> UiStyle) -> Self {
        self.style = f(self.style);
        self
    }

    pub fn blocks_clicks(mut self) -> Self {
        self.blocks_clicks = true;
        self
    }

    pub fn blocks_mouse(mut self) -> Self {
        self.blocks_scroll = true;
        self.blocks_clicks()
    }

    pub fn child(mut self, child: RetainedNode) -> Self {
        self.children.push(child);
        self
    }

    pub fn child_opt(mut self, child: Option<RetainedNode>) -> Self {
        self.children.extend(child);
        self
    }

    pub fn children(mut self, kids: Vec<RetainedNode>) -> Self {
        self.children.extend(kids);
        self
    }

    pub fn on_click(mut self, cb: impl Fn() + Send + Sync + 'static) -> Self {
        self.style = self.style.cursor_pointer();
        self.on_click = Some(Arc::new(cb));
        self
    }

    pub fn on_change(mut self, cb: impl Fn(UiEvent) + Send + Sync + 'static) -> Self {
        self.on_change = Some(Arc::new(cb));
        self
    }

    pub fn bind_to(mut self, bind: BindTarget) -> Self {
        self.bind = Some(bind);
        self
    }

    /// Whether the pointer can do something with this element. The pointer goes through
    /// anything else, whether it has an id or not.
    pub fn is_clickable(&self) -> bool {
        self.style.extra.mouse_cursor.is_some()
            || self.on_click.is_some()
            || self.on_change.is_some()
            || self.handler_id.is_some()
            || self.bind.is_some()
            || self.slider.is_some()
            || self.focus_input.is_some()
    }

    fn has_hover_parts(&self) -> bool {
        self.children
            .iter()
            .any(|child| child.show_on_hover.is_some() || child.has_hover_parts())
    }

    pub fn contains_id(&self, id: &str) -> bool {
        self.id == id || self.children.iter().any(|c| c.contains_id(id))
    }
}

pub fn row() -> RetainedNode {
    RetainedNode::default().with_style(|s| s.row())
}

pub fn col() -> RetainedNode {
    RetainedNode::default().with_style(|s| s.col())
}

/// Takes the space its siblings leave free and lets its content shrink with it.
pub fn fill_col() -> RetainedNode {
    col().with_style(|s| {
        s.flex_grow(1.0)
            .flex_shrink(1.0)
            .flex_basis(LengthValue::Px(0.0))
            .min_size(Some(0.0), None)
    })
}

pub fn grid(items: Vec<RetainedNode>, gap_px: f32) -> RetainedNode {
    RetainedNode::default()
        .with_style(|s| s.row().wrap().gap(gap_px).w_full())
        .children(items)
}

pub fn scroll_box(id: impl Into<String>, children: Vec<RetainedNode>) -> RetainedNode {
    col()
        .with_id(id)
        .with_style(|s| s.w_full().scroll_y().gap(8.0))
        .children(children)
}

pub fn text(content: impl Into<String>) -> RetainedNode {
    RetainedNode {
        content: UiContent::Text(content.into()),
        style: UiStyle::default()
            .text_md()
            .fg(ColorToken::TextPrimary.to_color_value()),
        ..Default::default()
    }
}

pub fn picture(path: impl Into<String>, size_px: f32) -> RetainedNode {
    RetainedNode {
        content: UiContent::Picture {
            path: path.into(),
            size: size_px,
        },
        style: UiStyle::default().size(size_px, size_px).flex_shrink(0.0),
        ..Default::default()
    }
}

/// Text in the colour and size of the element around it.
pub fn inherited_text(content: impl Into<String>) -> RetainedNode {
    RetainedNode {
        content: UiContent::Text(content.into()),
        ..Default::default()
    }
}

pub fn wrapped_text(content: impl Into<String>) -> RetainedNode {
    RetainedNode {
        content: UiContent::WrappedText(content.into()),
        style: UiStyle::default()
            .w_full()
            .flex_shrink(1.0)
            .min_size(Some(0.0), None)
            .text_md()
            .fg(mana("text_subtle")),
        ..Default::default()
    }
}

/// Level 1 is a page title, 2 the name of an item or card, 3 a label.
pub fn heading(content: impl Into<String>, level: u8) -> RetainedNode {
    let (size, line, weight) = match level {
        1 => (24.0, 32.0, 500),
        2 => (16.0, 20.0, 600),
        _ => (14.0, 18.0, 500),
    };
    text(content).with_style(|s| {
        s.font_size(size)
            .line_height(line)
            .font_weight(weight)
            .fg(mana("text_strong"))
    })
}

pub fn muted(content: impl Into<String>) -> RetainedNode {
    text(content).with_style(|s| s.text_sm().fg(ColorToken::TextMuted.to_color_value()))
}

pub fn divider() -> RetainedNode {
    RetainedNode::default().with_style(|s| {
        s.w_full()
            .h(1.0)
            .flex_shrink(0.0)
            .bg(ColorToken::BorderSubtle.to_color_value())
    })
}

pub fn icon_svg(
    id: impl Into<String>,
    path: impl Into<String>,
    size_px: f32,
    color: Option<ColorValue>,
) -> RetainedNode {
    RetainedNode {
        id: id.into(),
        content: UiContent::Svg {
            path: path.into(),
            size: size_px,
            color,
            hover_motion: None,
        },
        style: UiStyle::default().flex_shrink(0.0),
        ..Default::default()
    }
}

pub fn mana_icon(id: impl Into<String>, icon_id: u16, size_px: f32, active: bool) -> RetainedNode {
    RetainedNode {
        id: id.into(),
        content: UiContent::ManaIcon {
            icon_id,
            size: size_px,
            active,
        },
        style: UiStyle::default().flex_shrink(0.0),
        ..Default::default()
    }
}

/// Mana's text badge.
pub fn badge(
    label: impl Into<String>,
    bg: Option<ColorValue>,
    fg: Option<ColorValue>,
) -> RetainedNode {
    RetainedNode {
        content: UiContent::Text(label.into()),
        style: UiStyle::default()
            .row()
            .align(AlignValue::Center)
            .justify(JustifyValue::Center)
            .h(16.0)
            .flex_shrink(0.0)
            .px(6.0)
            .radius(8.0)
            .bg(bg.unwrap_or_else(|| mana("badge_secondary_background")))
            .fg(fg.unwrap_or_else(|| mana("badge_secondary_text")))
            .text_sm()
            .font_weight(600)
            .nowrap(),
        ..Default::default()
    }
}

struct ButtonMetrics {
    height: f32,
    pad_x: f32,
    min_width: f32,
    radius: f32,
    font: (f32, f32),
    icon: f32,
}

fn button_metrics(size: ControlSize) -> ButtonMetrics {
    match size {
        ControlSize::Small => ButtonMetrics {
            height: 24.0,
            pad_x: 7.0,
            min_width: 60.0,
            radius: 4.0,
            font: (12.0, 16.0),
            icon: 12.0,
        },
        ControlSize::Medium => ButtonMetrics {
            height: 32.0,
            pad_x: 11.0,
            min_width: 60.0,
            radius: 8.0,
            font: (14.0, 18.0),
            icon: 16.0,
        },
        ControlSize::Large => ButtonMetrics {
            height: 40.0,
            pad_x: 15.0,
            min_width: 100.0,
            radius: 8.0,
            font: (16.0, 20.0),
            icon: 20.0,
        },
    }
}

fn control_state_style(family: &str, state: &str) -> UiStyle {
    let token = |part: &str| mana(&format!("control_{family}_{part}_{state}"));
    UiStyle::default()
        .bg(token("background"))
        .border(1.0, token("border"))
        .fg(token("text"))
}

/// The three looks of a Mana button: at rest, hovered and pressed.
fn button_states(variant: &str) -> [UiStyle; 3] {
    let family = match variant {
        "primary" | "brand" => "primary",
        "danger" | "critical" | "critical-primary" => "critical_primary",
        "danger-secondary" | "critical-secondary" => "critical_secondary",
        "positive" | "success" | "connected" => "connected",
        "ghost" | "tertiary" | "link" => {
            return [
                UiStyle::default()
                    .border(1.0, ColorToken::Transparent.to_color_value())
                    .fg(mana("interactive_text_default")),
                UiStyle::default()
                    .bg(mana("interactive_background_hover"))
                    .fg(mana("interactive_text_hover")),
                UiStyle::default()
                    .bg(mana("interactive_background_active"))
                    .fg(mana("interactive_text_active")),
            ];
        }
        _ => "secondary",
    };
    [
        control_state_style(family, "default"),
        control_state_style(family, "hover"),
        control_state_style(family, "active"),
    ]
}

pub fn button(
    id: impl Into<String>,
    label: impl Into<String>,
    variant: &str,
    disabled: bool,
) -> RetainedNode {
    sized_button(id, label, variant, ControlSize::Medium, None, disabled)
}

pub fn sized_button(
    id: impl Into<String>,
    label: impl Into<String>,
    variant: &str,
    size: ControlSize,
    icon: Option<&str>,
    disabled: bool,
) -> RetainedNode {
    let m = button_metrics(size);
    let [rest, hover, pressed] = button_states(variant);
    RetainedNode {
        id: id.into(),
        disabled,
        style: rest
            .row()
            .align(AlignValue::Center)
            .justify(JustifyValue::Center)
            .gap(4.0)
            .h(m.height)
            .min_size(Some(m.min_width), None)
            .flex_shrink(0.0)
            .px(m.pad_x)
            .radius(m.radius)
            .cursor_pointer()
            .hover(hover)
            .pressed(pressed),
        ..Default::default()
    }
    .child_opt(icon.map(|path| icon_svg("", path, m.icon, None)))
    .child(inherited_text(label).with_style(|s| {
        s.flex_shrink(0.0)
            .font_size(m.font.0)
            .line_height(m.font.1)
            .font_weight(500)
            .nowrap()
    }))
}

/// A square button that only shows its background while the pointer is on it.
pub fn icon_button(
    id: impl Into<String>,
    svg_path: impl Into<String>,
    size_px: f32,
    tooltip: Option<&str>,
) -> RetainedNode {
    let (side, radius) = if size_px <= 12.0 {
        (24.0, 4.0)
    } else if size_px <= 16.0 {
        (32.0, 8.0)
    } else {
        (40.0, 8.0)
    };
    row()
        .with_id(id)
        .with_tooltip(tooltip.unwrap_or_default())
        .with_style(|s| {
            s.size(side, side)
                .flex_shrink(0.0)
                .align(AlignValue::Center)
                .justify(JustifyValue::Center)
                .radius(radius)
                .fg(mana("control_icon_only_icon_default"))
                .cursor_pointer()
                .hover(
                    UiStyle::default()
                        .bg(mana("control_icon_only_background_hover"))
                        .fg(mana("control_icon_only_icon_hover")),
                )
                .pressed(
                    UiStyle::default()
                        .bg(mana("control_icon_only_background_active"))
                        .fg(mana("control_icon_only_icon_active")),
                )
        })
        .child(icon_svg("", svg_path, size_px, None))
}

pub fn switch(
    id: impl Into<String>,
    checked: bool,
    disabled: bool,
    mode: SwitchStyleMode,
) -> RetainedNode {
    RetainedNode {
        id: id.into(),
        disabled,
        content: UiContent::ManaSwitch { checked, mode },
        style: UiStyle::default().flex_shrink(0.0).cursor_pointer(),
        ..Default::default()
    }
}

pub fn checkbox(
    id: impl Into<String>,
    checked: bool,
    disabled: bool,
    label: Option<String>,
) -> RetainedNode {
    RetainedNode {
        id: id.into(),
        disabled,
        content: UiContent::ManaCheckbox {
            checked,
            has_border: true,
            label,
        },
        style: UiStyle::default().cursor_pointer(),
        ..Default::default()
    }
}

pub fn radio(
    id: impl Into<String>,
    checked: bool,
    disabled: bool,
    label: Option<String>,
) -> RetainedNode {
    RetainedNode {
        id: id.into(),
        disabled,
        content: UiContent::ManaRadio {
            checked,
            size: 20.0,
            label,
        },
        style: UiStyle::default().cursor_pointer(),
        ..Default::default()
    }
}

/// A width of zero or less fills the parent.
pub fn progress_bar(ratio: Option<f32>, indeterminate: bool, width: f32) -> RetainedNode {
    RetainedNode {
        content: UiContent::ProgressBar {
            ratio,
            indeterminate,
            width: (width > 0.0).then_some(width),
            height: 6.0,
            color: None,
        },
        ..Default::default()
    }
}

pub fn spinner(size_px: f32) -> RetainedNode {
    RetainedNode {
        content: UiContent::Spinner {
            size: size_px.max(12.0),
            color: None,
        },
        style: UiStyle::default().flex_shrink(0.0),
        ..Default::default()
    }
}

/// The frame of a text field around an [`InputView`] the caller keeps.
pub fn input_field(id: impl Into<String>, view: InputView, size: ControlSize) -> RetainedNode {
    let height = match size {
        ControlSize::Small => 32.0,
        ControlSize::Medium => 40.0,
        ControlSize::Large => 44.0,
    };
    let mut style = UiStyle::default().row().w_full().gap(8.0).px(11.0).radius(8.0);
    style = if size == ControlSize::Small {
        style.text_md()
    } else {
        style.text_lg()
    };
    style = style
        .align(AlignValue::Center)
        .h(height)
        .min_size(Some(0.0), None);
    style.extra.mouse_cursor = Some(CURSOR_STYLE_IBEAM);
    RetainedNode {
        id: id.into(),
        style,
        content: UiContent::TextInput(view),
        ..Default::default()
    }
}

/// A text field whose text lives in the interaction store under `input_key`.
pub fn text_input(
    id: impl Into<String>,
    input_key: impl Into<String>,
    value: impl Into<String>,
    placeholder: impl Into<String>,
    password: bool,
    numeric: bool,
) -> RetainedNode {
    let value = value.into();
    let input_key = input_key.into();
    let (shown, caret) = match text_input_caret(&input_key) {
        Some((typed, caret)) => (typed, Some(caret)),
        None => (value.clone(), None),
    };
    let mut node = input_field(
        id,
        InputView {
            value: shown,
            placeholder: placeholder.into(),
            caret,
            password,
            ..Default::default()
        },
        ControlSize::Medium,
    );
    node.focus_input = Some((input_key, numeric, password, Some(value)));
    node
}

/// The thumb's centre stops this far from both ends of the track.
pub(crate) const SLIDER_THUMB_INSET: f32 = 5.0;
pub(crate) const THIN_SLIDER_HEIGHT: f32 = 12.0;

/// A slider track. The id covers exactly the part that can be dragged.
pub fn slider(
    id: impl Into<String>,
    value: f32,
    min: f32,
    max: f32,
    step: f32,
) -> RetainedNode {
    let min = if min.is_finite() { min } else { 0.0 };
    let max = if max.is_finite() { max.max(min) } else { min };
    let value = if value.is_finite() { value } else { min };
    let span = (max - min).max(1e-4);
    let step = step.max(1e-4);
    RetainedNode {
        id: id.into(),
        style: UiStyle::default()
            .w_full()
            .h(24.0)
            .min_size(Some(96.0), None)
            .cursor_pointer(),
        content: UiContent::ManaSlider {
            ratio: ((value - min) / span).clamp(0.0, 1.0),
            value_label: Some(format_slider_value(value, step)),
        },
        slider: Some(SliderDragSpec {
            min,
            max,
            step,
            value,
            numeric_only: false,
        }),
        ..Default::default()
    }
}

pub fn seek_bar(id: impl Into<String>, value_ms: f32, length_ms: f32) -> RetainedNode {
    let label = format_clock(f64::from(value_ms) / 1000.0);
    thin_slider(slider(id, value_ms, 0.0, length_ms, 1000.0), Some(label))
}

pub fn thin_slider(mut slider: RetainedNode, label: Option<String>) -> RetainedNode {
    if let UiContent::ManaSlider { ratio, value_label } = slider.content {
        slider.content = UiContent::ThinSlider {
            ratio,
            label: label.or(value_label).unwrap_or_default(),
            height: 4.0,
            color: None,
        };
    }
    slider.style = slider.style.h(THIN_SLIDER_HEIGHT).min_size(Some(24.0), None);
    slider
}

/// Shows as many decimals as the step needs.
pub fn format_slider_value(value: f32, step: f32) -> String {
    let decimals = (0..3usize)
        .find(|d| {
            let scaled = step * 10f32.powi(*d as i32);
            (scaled - scaled.round()).abs() < 1e-3
        })
        .unwrap_or(3);
    format!("{value:.decimals$}")
}

/// One row of a menu.
pub fn menu_row(
    id: impl Into<String>,
    label: impl Into<String>,
    icon: &str,
    danger: bool,
) -> RetainedNode {
    let (rest_fg, hover_fg, hover_bg) = if danger {
        (
            mana("text_feedback_critical"),
            mana("text_feedback_critical"),
            mana("background_feedback_mod_critical"),
        )
    } else {
        (
            mana("interactive_text_default"),
            mana("interactive_text_hover"),
            mana("interactive_background_hover"),
        )
    };
    row()
        .with_id(id)
        .with_style(|s| {
            s.w_full()
                .min_size(None, Some(32.0))
                .flex_shrink(0.0)
                .align(AlignValue::Center)
                .gap(8.0)
                .p(8.0)
                .radius(4.0)
                .fg(rest_fg)
                .hover(UiStyle::default().bg(hover_bg).fg(hover_fg))
                .cursor_pointer()
        })
        .child(icon_svg("", icon, 16.0, None))
        .child(
            fill_col().child(
                inherited_text(label).with_style(|s| s.text_md().font_weight(500).truncate()),
            ),
        )
}

/// The panel behind menus.
pub fn menu_panel(id: impl Into<String>, rows: Vec<RetainedNode>) -> RetainedNode {
    col()
        .with_id(id)
        .with_layer(PaintLayer::FloatingPopover)
        .blocks_clicks()
        .with_style(|s| {
            s.p(7.0)
                .radius(8.0)
                .bg(ColorToken::SurfaceHigher.to_color_value())
                .border(1.0, ColorToken::BorderSubtle.to_color_value())
                .shadow_high()
        })
        .children(rows)
}

/// Mana's underlined tab bar.
pub fn tabs(
    id: impl Into<String>,
    tab_prefix: &str,
    active: &str,
    items: &[TabItemSpec],
) -> RetainedNode {
    let hovered = hovered_element_id();
    let tab = |item: &TabItemSpec| {
        let tab_id = format!("{tab_prefix}{}", item.id);
        let is_active = item.id == active;
        let is_underlined = is_active || hovered.as_deref() == Some(tab_id.as_str());
        let (fg, hover_fg) = if is_active {
            ("interactive_text_active", "interactive_text_active")
        } else {
            ("text_subtle", "text_strong")
        };
        row()
            .with_id(tab_id)
            .with_style(|mut s| {
                s = s
                    .min_size(None, Some(40.0))
                    .flex_shrink(0.0)
                    .align(AlignValue::Center)
                    .gap(8.0)
                    .pad(Edges {
                        top: 8.0,
                        right: 0.0,
                        bottom: 16.0,
                        left: 0.0,
                    })
                    .margin(Edges {
                        bottom: -1.0,
                        ..Default::default()
                    })
                    .fg(mana(fg))
                    .cursor_pointer()
                    .hover(UiStyle::default().fg(mana(hover_fg)));
                s.taffy.position = Some(PositionValue::Relative);
                s
            })
            .child(inherited_text(&item.label).with_style(|s| {
                s.font_size(14.0).line_height(16.0).font_weight(600).nowrap()
            }))
            .child_opt(item.badge.as_ref().map(|b| badge(b, None, None)))
            .child_opt(is_underlined.then(tab_indicator))
    };
    row()
        .with_id(id)
        .with_style(|s| {
            s.w_full().gap(24.0).border_edges(
                Edges {
                    bottom: 1.0,
                    ..Default::default()
                },
                ColorToken::BorderSubtle.to_color_value(),
            )
        })
        .children(items.iter().map(tab).collect())
}

fn tab_indicator() -> RetainedNode {
    RetainedNode::default().with_style(|mut s| {
        s = s
            .absolute(None, Some(0.0), Some(0.0), Some(0.0))
            .h(2.0)
            .bg(mana("interactive_text_active"));
        // Corner radii go clockwise from the top left.
        s.visual.corner_radii = Some(Edges {
            top: 2.0,
            right: 2.0,
            bottom: 0.0,
            left: 0.0,
        });
        s
    })
}

pub fn card(
    id: impl Into<String>,
    title: Option<&str>,
    subtitle: Option<&str>,
    children: Vec<RetainedNode>,
) -> RetainedNode {
    let header = (title.is_some() || subtitle.is_some()).then(|| {
        col()
            .with_style(|s| s.w_full().gap(4.0))
            .child_opt(title.map(|t| heading(t, 2)))
            .child_opt(subtitle.map(wrapped_text))
    });
    col()
        .with_id(id)
        .with_style(|s| {
            s.w_full()
                .p(15.0)
                .gap(16.0)
                .radius(8.0)
                .bg(mana("background_mod_subtle"))
                .border(1.0, ColorToken::BorderSubtle.to_color_value())
        })
        .child_opt(header)
        .children(children)
}

/// The label of a setting, for use above a control that takes the whole width.
pub fn field_label(title: impl Into<String>, description: Option<&str>) -> RetainedNode {
    col()
        .with_style(|s| s.gap(4.0).min_size(Some(0.0), None))
        .child(wrapped_text(title).with_style(|s| {
            s.text_lg().font_weight(500).fg(mana("text_strong"))
        }))
        .child_opt(description.filter(|d| !d.is_empty()).map(wrapped_text))
}

/// A label with a description, with a control at the end of the line.
pub fn setting_row(
    id: impl Into<String>,
    title: impl Into<String>,
    description: Option<&str>,
    control: RetainedNode,
) -> RetainedNode {
    row()
        .with_id(id)
        .with_style(|s| {
            s.w_full()
                .min_size(None, Some(48.0))
                .py(8.0)
                .align(AlignValue::Center)
                .justify(JustifyValue::SpaceBetween)
                .gap(24.0)
        })
        .child(fill_col().child(field_label(title, description)))
        .child(control)
}

/// A message with an icon. `tone` is one of the status colours, anything else is neutral.
pub fn banner(id: impl Into<String>, tone: ColorToken, message: impl Into<String>) -> RetainedNode {
    let (kind, icon) = match tone {
        ColorToken::Danger => ("critical", "icons/CircleError.svg"),
        ColorToken::Warning => ("warning", "icons/Warning.svg"),
        ColorToken::Positive => ("positive", "icons/CircleCheck.svg"),
        _ => ("info", "icons/CircleInformation.svg"),
    };
    row()
        .with_id(id)
        .with_style(|s| {
            s.w_full()
                .align(AlignValue::Center)
                .gap(12.0)
                .pad(Edges::symmetric(11.0, 15.0))
                .radius(8.0)
                .bg(mana(&format!("background_feedback_mod_{kind}")))
                .border(1.0, mana(&format!("border_feedback_{kind}")))
        })
        .child(icon_svg(
            "",
            icon,
            20.0,
            Some(mana(&format!("icon_feedback_{kind}"))),
        ))
        .child(fill_col().child(wrapped_text(message).with_style(|s| s.fg(mana("text_strong")))))
}

/// The part of a page that is on screen, measured from the page's own top edge.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ModalStage {
    pub top: f32,
    pub height: f32,
    /// How far the pane around the page goes past each of the page's edges.
    pub margins: Edges,
}

impl ModalStage {
    /// Covers the page and the pane around it.
    pub fn cover(&self, node: RetainedNode) -> RetainedNode {
        let m = self.margins;
        node.with_style(|s| {
            s.absolute(Some(-m.top), Some(-m.right), Some(-m.bottom), Some(-m.left))
        })
    }
}

impl Default for ModalStage {
    fn default() -> Self {
        Self {
            top: 0.0,
            height: 720.0,
            margins: Edges::default(),
        }
    }
}

pub fn modal_shell(
    id: impl Into<String>,
    title: impl Into<String>,
    subtitle: Option<&str>,
    width_px: f32,
    stage: ModalStage,
    body: Vec<RetainedNode>,
    footer: Vec<RetainedNode>,
) -> RetainedNode {
    modal_shell_with_eyebrow(id, None, title, subtitle, width_px, stage, body, footer)
}

#[allow(clippy::too_many_arguments)]
pub fn modal_shell_with_eyebrow(
    id: impl Into<String>,
    eyebrow: Option<&str>,
    title: impl Into<String>,
    subtitle: Option<&str>,
    width_px: f32,
    stage: ModalStage,
    body: Vec<RetainedNode>,
    footer: Vec<RetainedNode>,
) -> RetainedNode {
    let header = row()
        .with_style(|s| {
            s.w_full()
                .flex_shrink(0.0)
                .align(AlignValue::Start)
                .justify(JustifyValue::SpaceBetween)
                .gap(16.0)
                .pad(Edges {
                    top: 24.0,
                    right: 16.0,
                    bottom: 16.0,
                    left: 24.0,
                })
        })
        .child(
            fill_col()
                .with_style(|s| s.gap(4.0))
                .child_opt(eyebrow.map(|label| {
                    wrapped_text(label)
                        .with_id("sunrise-modal-plugin-attribution")
                        .with_style(|s| s.text_sm().font_weight(600).fg(mana("text_subtle")))
                }))
                .child(wrapped_text(title).with_style(|s| {
                    s.font_size(20.0)
                        .line_height(24.0)
                        .font_weight(600)
                        .fg(mana("text_strong"))
                }))
                .child_opt(subtitle.map(wrapped_text)),
        )
        .child(icon_button(
            "sunrise-modal-close",
            "icons/XSmall.svg",
            16.0,
            Some("Close"),
        ));
    let content = col()
        .with_id("sunrise-modal-body")
        .with_style(|s| {
            s.w_full()
                .flex_shrink(1.0)
                .min_size(None, Some(0.0))
                .scroll_y()
                .gap(16.0)
                .pad(Edges {
                    top: 0.0,
                    right: 24.0,
                    bottom: 24.0,
                    left: 24.0,
                })
        })
        .children(
            body.into_iter()
                // What does not fit scrolls, it does not get squeezed.
                .map(|node| node.with_style(|s| s.flex_shrink(0.0)))
                .collect::<Vec<_>>(),
        );
    let actions = (!footer.is_empty()).then(|| {
        row()
            .with_style(|s| {
                s.w_full()
                    .flex_shrink(0.0)
                    .pad(Edges::symmetric(16.0, 24.0))
                    .gap(8.0)
                    .justify(JustifyValue::End)
                    .align(AlignValue::Center)
                    .border_edges(
                        Edges {
                            top: 1.0,
                            ..Default::default()
                        },
                        ColorToken::BorderSubtle.to_color_value(),
                    )
            })
            .children(footer)
    });
    let window = col()
        .with_id(id)
        .with_layer(PaintLayer::ModalContent)
        .blocks_clicks()
        .with_style(|mut s| {
            s = s
                .w(width_px)
                .flex_shrink(1.0)
                .radius(12.0)
                .bg(ColorToken::SurfaceHigh.to_color_value())
                .border(1.0, ColorToken::BorderSubtle.to_color_value())
                .overflow_hidden()
                .shadow_high();
            s.extra.max_width_relative_one = true;
            s.taffy.max_height = Some(LengthValue::Px((stage.height - 32.0).max(200.0)));
            s
        })
        .child(header)
        .child(content)
        .child_opt(actions);
    let mut centred = row()
        .with_style(|s| {
            let top = stage.top + stage.margins.top;
            s.absolute(Some(top), Some(0.0), None, Some(0.0))
                .h(stage.height)
                .p(16.0)
                .align(AlignValue::Center)
                .justify(JustifyValue::Center)
        })
        .child(window);
    // Also set while nothing moves, or what is inside forgets how far it was scrolled.
    centred.pop = Some(1.0);
    stage
        .cover(col())
        .with_id("sunrise-modal-scrim")
        .with_layer(PaintLayer::OverlayScrim)
        .blocks_mouse()
        .with_style(|s| s.bg(ColorToken::Scrim.to_color_value()))
        .child(centred)
}

pub fn code_block(code: impl Into<String>) -> RetainedNode {
    RetainedNode {
        content: UiContent::WrappedText(code.into()),
        style: UiStyle::default()
            .col()
            .w_full()
            .pad(Edges::symmetric(7.0, 11.0))
            .radius(4.0)
            .bg(ColorToken::BgBase.to_color_value())
            .border(1.0, ColorToken::BorderSubtle.to_color_value())
            .font_family(MONOSPACE_FONT)
            .font_size(12.0)
            .line_height(18.0)
            .fg(ColorToken::TextPrimary.to_color_value()),
        ..Default::default()
    }
}

pub fn render_retained_node_in_egui(
    ui: &mut egui::Ui,
    tokens: &ManaThemeTokens,
    node: &RetainedNode,
) {
    let rgba_to_c32 = |c: [u8; 4]| egui::Color32::from_rgba_unmultiplied(c[0], c[1], c[2], c[3]);
    let fg = node
        .style
        .visual
        .text_color
        .as_ref()
        .and_then(|c| tokens.resolve_color(c))
        .map(rgba_to_c32)
        .unwrap_or_else(|| rgba_to_c32(tokens.text_normal));

    match &node.content {
        UiContent::Text(t) | UiContent::WrappedText(t) => {
            let mut rich = egui::RichText::new(t).color(fg);
            if let Some(sz) = node.style.visual.font_size {
                rich = rich.size(sz);
            }
            if node.style.visual.font_weight.unwrap_or(400) >= 600 {
                rich = rich.strong();
            }
            let resp = ui.label(rich);
            if resp.clicked() {
                if let Some(ref cb) = node.on_click {
                    cb();
                }
            }
        }
        UiContent::TextInput(view) => {
            let shown = if view.value.is_empty() {
                &view.placeholder
            } else {
                &view.value
            };
            ui.label(egui::RichText::new(shown).color(fg));
        }
        UiContent::ManaSwitch { checked, .. } => {
            let mut val = *checked;
            if ui.checkbox(&mut val, "").changed() {
                if let Some(ref cb) = node.on_change {
                    cb(UiEvent::Toggle(val));
                } else if let Some(ref cb) = node.on_click {
                    cb();
                }
            }
        }
        UiContent::ManaCheckbox { checked, label, .. } => {
            let mut val = *checked;
            if ui.checkbox(&mut val, label.as_deref().unwrap_or("")).changed() {
                if let Some(ref cb) = node.on_change {
                    cb(UiEvent::Toggle(val));
                } else if let Some(ref cb) = node.on_click {
                    cb();
                }
            }
        }
        UiContent::ManaRadio { checked, label, .. } => {
            if ui.radio(*checked, label.as_deref().unwrap_or("")).clicked() {
                if let Some(ref cb) = node.on_click {
                    cb();
                }
            }
        }
        UiContent::ProgressBar { ratio, indeterminate, .. } => {
            let val = if *indeterminate { 0.5 } else { ratio.unwrap_or(0.0).clamp(0.0, 1.0) };
            ui.add(egui::ProgressBar::new(val));
        }
        UiContent::ThinSlider { ratio, .. } => {
            ui.add(egui::ProgressBar::new(*ratio));
        }
        UiContent::Spinner { .. } => {
            ui.spinner();
        }
        _ => {
            let bg = node
                .style
                .visual
                .background
                .as_ref()
                .and_then(|c| tokens.resolve_color(c))
                .map(rgba_to_c32);
            let mut frame = egui::Frame::none();
            if let Some(fill) = bg {
                frame = frame.fill(fill);
            }
            if let Some(r) = node.style.visual.corner_radii {
                frame = frame.rounding(r.top);
            }
            frame.show(ui, |ui| {
                if node.style.taffy.flex_direction == Some(FlexDir::Row) {
                    ui.horizontal(|ui| {
                        for c in &node.children {
                            render_retained_node_in_egui(ui, tokens, c);
                        }
                    });
                } else {
                    ui.vertical(|ui| {
                        for c in &node.children {
                            render_retained_node_in_egui(ui, tokens, c);
                        }
                    });
                }
            });
        }
    }
}
