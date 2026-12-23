//! Builds component trees from the nodes plugins send.
//!
//! Slots in Discord's own UI and plugin modals both go through [`vnode_to_retained`], so a plugin
//! gets the same Mana controls everywhere. The style a plugin sets on a node goes on top of the
//! component's own.

use rustc_hash::{FxHashMap, FxHasher};
use std::ffi::c_void;
use std::hash::{Hash, Hasher};
use sunrise_abi::{
    AlignValue, BindTarget, ClockSpec, HandlerId, JustifyValue, LengthValue, NodeId, StyleProps,
    UiEvent, UiNode, WidgetType,
};

use super::{
    MONOSPACE_FONT, RetainedNode, Select, SelectOption, SwitchStyleMode, THIN_SLIDER_HEIGHT,
    UiContent, UiStyle, badge, button, card, checkbox, clock_text, clock_value, code_block, col, divider, field_label,
    fill_col, icon_svg, inherited_text, next_clock_change, picture, progress_bar, radio, row,
    seek_bar, slider, spinner, switch, tabs, text_input, thin_slider, unix_ms,
};
use crate::animations::{MotionPass, global_motion_engine};
use crate::error::GpuiError;
use crate::interaction::{
    ControlValue, PaintLayer, apply_bind_target_event, emit_owned_ui_event, get_local_bind_bool,
    get_local_bind_number, get_local_bind_string, open_select_overlay_id, set_open_select_overlay,
    set_pending_value, shown_bool, shown_number, shown_text,
};
use crate::pictures::is_picture_path;
use crate::redraw::{RedrawSurface, record_surface_view};
use crate::seams::StyleRefinementPatcher;
use crate::splicer::{PhoenixAnyElement, PhoenixHostOps, style_props_to_patches};
use crate::theme_tokens::{ManaThemeTokens, mana};

const MAX_VNODE_DEPTH: usize = 64;
/// Local state for whether a collapsible card is open, kept under the card's element id.
const CARD_STATE_SURFACE: &str = "sunrise-card-open";

/// Where a plugin's tree is shown.
#[derive(Debug, Clone, Default)]
pub struct VnodeContext {
    /// Prefix for element ids. Slots leave it empty and get the ids Sunrise recognises as slots,
    /// with the plugin in them because all plugins number their handlers and nodes alike.
    pub id_prefix: Option<String>,
    pub plugin_id: Option<String>,
    pub surface_id: Option<String>,
    pub layer: PaintLayer,
}

/// Renders a plugin's tree into a slot of Discord's own UI.
pub fn materialize_vnode_tree(
    host: &dyn PhoenixHostOps,
    patcher: &StyleRefinementPatcher,
    tokens: &ManaThemeTokens,
    nodes: &[UiNode],
    root_id: NodeId,
    owner: Option<&str>,
    window: *mut c_void,
    app: *mut c_void,
) -> Result<(PhoenixAnyElement, usize), GpuiError> {
    let map: FxHashMap<NodeId, &UiNode> = nodes.iter().map(|n| (n.id, n)).collect();
    let mut visited = 0usize;
    let ctx = VnodeContext {
        plugin_id: owner.map(str::to_owned),
        ..Default::default()
    };
    let pass = MotionPass::begin(&surface_name(nodes, root_id, owner), window);
    record_surface_view(RedrawSurface::PluginSlots, window);
    let tree = vnode_to_retained(&map, root_id, &ctx, &mut visited)?;
    let elem = super::materialize_retained_node(host, patcher, tokens, &tree, window, app)?;
    pass.complete();
    Ok((elem, visited))
}

/// Slots have no name of their own, so their animations are kept under what identifies the tree.
fn surface_name(nodes: &[UiNode], root_id: NodeId, owner: Option<&str>) -> String {
    let mut hasher = FxHasher::default();
    owner.hash(&mut hasher);
    root_id.hash(&mut hasher);
    for node in nodes {
        node.id.hash(&mut hasher);
        node.on_click.hash(&mut hasher);
        node.on_change.hash(&mut hasher);
    }
    format!("slot:{:016x}", hasher.finish())
}

pub fn vnode_to_retained(
    map: &FxHashMap<NodeId, &UiNode>,
    root_id: NodeId,
    ctx: &VnodeContext,
    visited: &mut usize,
) -> Result<RetainedNode, GpuiError> {
    Builder { map, ctx }.build(root_id, 0, visited)
}

struct Builder<'a> {
    map: &'a FxHashMap<NodeId, &'a UiNode>,
    ctx: &'a VnodeContext,
}

/// Where a control's events go.
#[derive(Clone)]
struct EventRoute {
    plugin_id: Option<String>,
    surface_id: Option<String>,
    handler: Option<HandlerId>,
    bind: Option<BindTarget>,
    element_id: String,
}

impl EventRoute {
    fn send(&self, event: UiEvent) {
        if let Some(bind) = &self.bind {
            apply_bind_target_event(bind, &event);
        }
        if let Some(handler) = self.handler {
            emit_owned_ui_event(
                self.plugin_id.as_deref(),
                handler,
                self.surface_id.as_deref(),
                Some(&self.element_id),
                event,
            );
        }
    }

    /// Shows the new value at once. Values bound to local state are up to date without this.
    fn send_value(&self, value: ControlValue, event: UiEvent) {
        if !matches!(self.bind, Some(BindTarget::Local { .. })) {
            set_pending_value(&self.element_id, value);
        }
        self.send(event);
    }
}

impl Builder<'_> {
    fn build(
        &self,
        node_id: NodeId,
        depth: usize,
        visited: &mut usize,
    ) -> Result<RetainedNode, GpuiError> {
        if depth > MAX_VNODE_DEPTH {
            return Err(GpuiError::Slot(format!(
                "VNode tree exceeded max depth {MAX_VNODE_DEPTH}"
            )));
        }
        let node = self
            .map
            .get(&node_id)
            .copied()
            .ok_or_else(|| GpuiError::Slot(format!("missing UiNode {node_id}")))?;
        *visited += 1;

        let id = self.element_id(node);
        let mut children = Vec::with_capacity(node.children.len());
        for &child in &node.children {
            children.push(self.build(child, depth + 1, visited)?);
        }

        let mut out = self.component(node, &id, children);
        if out.id.is_empty() {
            out.id = id;
        }
        out.layer = self.ctx.layer;
        out.disabled |= node.disabled;
        out.plugin_id = self.ctx.plugin_id.clone();
        out.surface_id = self.ctx.surface_id.clone();
        if let Some(tip) = &node.tooltip {
            out.tooltip = Some(tip.clone());
        }
        apply_style_props(&mut out, node);
        out.show_on_hover = node.style.show_on_hover;
        // Its gaps count as well, or the parts would come and go on the way across it.
        out.blocks_clicks |= out.style.hover.is_some() && out.has_hover_parts();
        Ok(out)
    }

    fn element_id(&self, node: &UiNode) -> String {
        if let Some(prefix) = &self.ctx.id_prefix {
            return match &node.key {
                Some(key) => format!("{prefix}-{key}"),
                None => format!("{prefix}-{}", node.id),
            };
        }
        let plugin = match &self.ctx.plugin_id {
            Some(id) => format!("{id}-"),
            None => String::new(),
        };
        if let Some(key) = &node.key {
            return format!("sunrise-vnode-{plugin}key-{key}");
        }
        if let Some(handler) = node.on_click {
            return format!("sunrise-click-{plugin}{handler}");
        }
        // Every tree counts its nodes from the start, so the number alone says too little.
        match (&node.bind, node.on_change) {
            (_, Some(handler)) => format!("sunrise-vnode-{plugin}{handler}-{}", node.id),
            (Some(BindTarget::Setting { plugin_id: owner, key }), None)
            | (Some(BindTarget::Local { surface_id: owner, key }), None) => {
                format!("sunrise-vnode-{plugin}{owner}-{key}-{}", node.id)
            }
            (None, None) => format!("sunrise-vnode-{plugin}{}", node.id),
        }
    }

    fn route(&self, node: &UiNode, id: &str) -> EventRoute {
        EventRoute {
            plugin_id: self.ctx.plugin_id.clone(),
            surface_id: self.ctx.surface_id.clone(),
            handler: node.on_change.or(node.on_click),
            bind: node.bind.clone(),
            element_id: id.to_owned(),
        }
    }

    fn component(&self, node: &UiNode, id: &str, children: Vec<RetainedNode>) -> RetainedNode {
        let route = self.route(node, id);
        match &node.widget_type {
            WidgetType::Toggle(checked) => {
                let reported = bound_bool(node, *checked);
                let on = shown_bool(id, reported);
                switch(id, on, node.disabled, SwitchStyleMode::Drawn)
                    .on_click(move || send_toggle(&route, on))
            }
            WidgetType::Checkbox {
                checked,
                label,
                disabled,
            } => {
                let on = shown_bool(id, bound_bool(node, *checked));
                checkbox(id, on, *disabled, label.clone())
                    .on_click(move || send_toggle(&route, on))
            }
            WidgetType::Radio {
                selected,
                value,
                label,
                disabled,
            } => {
                let is_selected = match &node.bind {
                    Some(BindTarget::Local { surface_id, key }) => {
                        get_local_bind_string(surface_id, key).map_or(*selected, |v| v == *value)
                    }
                    _ => *selected,
                };
                let value = value.clone();
                radio(id, is_selected, *disabled, label.clone())
                    .on_click(move || route.send(UiEvent::Radio(value.clone())))
            }
            WidgetType::Select { selected, options } => {
                let current = shown_text(id, &bound_string(node, selected));
                self.select(id, &current, options, route)
            }
            WidgetType::Input {
                value,
                placeholder,
                password,
            } => {
                let current = bound_string(node, value);
                let mut field = text_input(id, id, current, placeholder, *password, false);
                field.bind = node.bind.clone();
                field.handler_id = route.handler;
                field
            }
            WidgetType::Slider {
                value,
                min,
                max,
                step,
            } => {
                let current = shown_number(id, bound_number(node, *value));
                let mut track = slider(id, current, *min, *max, *step);
                if let Some(height) = node.style.height.filter(|height| *height < THIN_SLIDER_HEIGHT) {
                    track = thin(thin_slider(track, None), node, height);
                }
                track.bind = node.bind.clone();
                track.handler_id = route.handler;
                track
            }
            WidgetType::Tabs { active, items } => {
                let current = shown_text(id, &bound_string(node, active));
                let mut bar = tabs(id, &format!("{id}-tab-"), &current, items);
                bar.children = std::mem::take(&mut bar.children)
                    .into_iter()
                    .zip(items)
                    .map(|(tab, item)| {
                        let (route, value) = (route.clone(), item.id.clone());
                        tab.on_click(move || {
                            route.send_value(
                                ControlValue::Text(value.clone()),
                                UiEvent::TabChange(value.clone()),
                            );
                        })
                    })
                    .collect();
                bar
            }
            WidgetType::Card {
                title,
                subtitle,
                collapsible,
                open,
            } => {
                if *collapsible {
                    collapsible_card(id, title.as_deref(), subtitle.as_deref(), *open, children)
                } else {
                    card(id, title.as_deref(), subtitle.as_deref(), children)
                }
            }
            WidgetType::Button {
                label,
                variant,
                disabled,
            } => {
                let mut b = button(id, label, variant, *disabled || node.disabled);
                b.handler_id = node.on_click;
                b.bind = node.bind.clone();
                b.children(children)
            }
            WidgetType::Progress {
                value,
                indeterminate,
                label,
            } => {
                let mut bar =
                    progress_bar(*value, *indeterminate, node.style.width.unwrap_or(0.0));
                if let UiContent::ProgressBar { height, color, .. } = &mut bar.content {
                    *height = node.style.height.unwrap_or(*height);
                    *color = node.style.fg.clone();
                }
                bar.id = format!("{id}-bar");
                col()
                    .with_style(|s| s.gap(8.0).min_size(Some(120.0), None))
                    .child_opt(label.as_ref().map(|l| field_label(l, None)))
                    .child(bar)
            }
            WidgetType::Spinner { size } => {
                let mut dots = spinner(size.unwrap_or(16.0));
                if let UiContent::Spinner { color, .. } = &mut dots.content {
                    *color = node.style.fg.clone();
                }
                dots
            }
            WidgetType::Badge(label) => {
                badge(label, node.style.bg.clone(), node.style.fg.clone()).children(children)
            }
            WidgetType::CodeBlock { code, .. } => code_block(code),
            WidgetType::Divider => divider(),
            WidgetType::Icon(name) => icon_svg(
                id,
                icon_path(name),
                node.style.width.unwrap_or(16.0),
                node.style.fg.clone(),
            ),
            WidgetType::Image { url, width, .. } => {
                let size = node.style.width.or(*width).unwrap_or(24.0);
                if is_picture_path(url) {
                    picture(url, size)
                } else {
                    icon_svg(id, url, size, None)
                }
            }
            WidgetType::Markdown(source) => col()
                .with_style(|s| s.w_full().gap(8.0))
                .children(crate::markdown::build_markdown_nodes(source)),
            WidgetType::Text(content) => clickable(inherited_text(content), node, children),
            WidgetType::Clock(clock) => {
                let now = unix_ms();
                keep_time(clock, now);
                clickable(inherited_text(clock_text(clock, now)), node, children)
            }
            WidgetType::TimeBar { clock, length_ms } => {
                time_bar(node, id, route, clock, *length_ms)
            }
            WidgetType::Tooltip(tip) => clickable(row().with_tooltip(tip), node, children),
            WidgetType::ScrollView => {
                clickable(col().with_style(|s| s.scroll_y()), node, children)
            }
            WidgetType::Column => clickable(col(), node, children),
            WidgetType::Spacer => clickable(row().with_style(|s| s.flex_grow(1.0)), node, children),
            WidgetType::Box | WidgetType::Row => clickable(row(), node, children),
        }
    }

    /// The list opens below the trigger and pushes what follows down, so it is never cut off by
    /// the element the plugin's UI sits in.
    fn select(
        &self,
        id: &str,
        current: &str,
        options: &[(String, String)],
        route: EventRoute,
    ) -> RetainedNode {
        let selected = options.iter().position(|(value, _)| value == current);
        let select = Select {
            id: id.to_owned(),
            label: selected
                .map_or(current, |index| &options[index].1)
                .to_owned(),
            options: options
                .iter()
                .map(|(value, label)| SelectOption {
                    id: format!("{id}-opt-{value}"),
                    label: label.clone(),
                })
                .collect(),
            selected,
            is_open: open_select_overlay_id().as_deref() == Some(id),
        };
        let trigger_id = id.to_owned();
        let trigger = select.field().on_click(move || {
            let is_open = open_select_overlay_id().as_deref() == Some(trigger_id.as_str());
            set_open_select_overlay((!is_open).then_some(trigger_id.as_str()));
        });
        let list = select.is_open.then(|| {
            let height = select.list_height();
            let list = select.list(format!("{id}-list"), height, |index, option| {
                let (route, picked) = (route.clone(), options[index].0.clone());
                option.on_click(move || {
                    set_open_select_overlay(None);
                    route.send_value(
                        ControlValue::Text(picked.clone()),
                        UiEvent::Select(picked.clone()),
                    );
                })
            });
            list.with_style(|s| s.w_full())
        });
        col()
            .with_id(format!("{id}-select"))
            .with_style(|s| s.w_full().gap(4.0))
            .child(trigger)
            .child_opt(list)
    }
}

/// Has the view drawn again when the clock shows something else.
fn keep_time(clock: &ClockSpec, now_ms: f64) {
    if let Some(delay) = next_clock_change(clock, now_ms) {
        global_motion_engine().lock().wake_after(delay);
    }
}

fn time_bar(
    node: &UiNode,
    id: &str,
    route: EventRoute,
    clock: &ClockSpec,
    length_ms: f64,
) -> RetainedNode {
    let now = unix_ms();
    keep_time(clock, now);
    let value = clock_value(clock, now) as f32;
    let length = length_ms as f32;
    let has_length = length.is_finite() && length > 0.0;
    if node.on_change.is_none() || node.disabled || !has_length {
        let ratio = if has_length { value / length } else { 0.0 };
        let mut bar = progress_bar(Some(ratio), false, 0.0);
        if let UiContent::ProgressBar { height, color, .. } = &mut bar.content {
            *height = node.style.height.unwrap_or(4.0);
            *color = node.style.fg.clone();
        }
        // The bar has no id, because with one it would glide to each new second.
        return col().with_style(|s| s.w_full()).child(bar);
    }
    let bar = seek_bar(id, shown_number(id, value), length);
    let bar = thin(bar, node, node.style.height.unwrap_or(4.0));
    // Only where the user lets go counts, not every step on the way there.
    bar.on_change(move |event| route.send(event))
}

/// `height` is that of the bar one sees. The part that can be hit is taller.
fn thin(mut bar: RetainedNode, node: &UiNode, height: f32) -> RetainedNode {
    if let UiContent::ThinSlider {
        height: shown,
        color,
        ..
    } = &mut bar.content
    {
        *shown = height;
        *color = node.style.fg.clone();
    }
    bar
}

fn send_toggle(route: &EventRoute, was_on: bool) {
    // A second click can come before the first one was drawn.
    let next = match &route.bind {
        Some(BindTarget::Local { surface_id, key }) => {
            !get_local_bind_bool(surface_id, key).unwrap_or(was_on)
        }
        _ => !shown_bool(&route.element_id, was_on),
    };
    route.send_value(ControlValue::Bool(next), UiEvent::Toggle(next));
}

fn clickable(out: RetainedNode, node: &UiNode, children: Vec<RetainedNode>) -> RetainedNode {
    let mut out = out.children(children);
    if node.on_click.is_some() {
        out.handler_id = node.on_click;
        out.bind = node.bind.clone();
        out.style = out.style.cursor_pointer();
    }
    out
}

fn collapsible_card(
    id: &str,
    title: Option<&str>,
    subtitle: Option<&str>,
    open_at_first: bool,
    children: Vec<RetainedNode>,
) -> RetainedNode {
    let is_open = get_local_bind_bool(CARD_STATE_SURFACE, id).unwrap_or(open_at_first);
    let state = BindTarget::Local {
        surface_id: CARD_STATE_SURFACE.to_owned(),
        key: id.to_owned(),
    };
    let chevron = if is_open {
        "icons/ChevronSmallUp.svg"
    } else {
        "icons/ChevronSmallDown.svg"
    };
    let header = row()
        .with_id(format!("{id}-header"))
        .with_style(|s| {
            s.w_full()
                .align(AlignValue::Center)
                .justify(JustifyValue::SpaceBetween)
                .gap(16.0)
                .fg(mana("interactive_text_default"))
                .hover(UiStyle::default().fg(mana("interactive_text_hover")))
        })
        .on_click(move || apply_bind_target_event(&state, &UiEvent::Toggle(!is_open)))
        .child(fill_col().child(field_label(title.unwrap_or_default(), subtitle)))
        .child(icon_svg("", chevron, 20.0, None));
    let mut content = vec![header];
    if is_open {
        content.extend(children);
    }
    card(id, None, None, content)
}

fn icon_path(name: &str) -> String {
    if name.contains('/') || name.ends_with(".svg") {
        name.to_owned()
    } else {
        format!("icons/{name}.svg")
    }
}

fn bound_bool(node: &UiNode, reported: bool) -> bool {
    match &node.bind {
        Some(BindTarget::Local { surface_id, key }) => {
            get_local_bind_bool(surface_id, key).unwrap_or(reported)
        }
        _ => reported,
    }
}

fn bound_string(node: &UiNode, reported: &str) -> String {
    match &node.bind {
        Some(BindTarget::Local { surface_id, key }) => {
            get_local_bind_string(surface_id, key).unwrap_or_else(|| reported.to_owned())
        }
        _ => reported.to_owned(),
    }
}

fn bound_number(node: &UiNode, reported: f32) -> f32 {
    match &node.bind {
        Some(BindTarget::Local { surface_id, key }) => {
            get_local_bind_number(surface_id, key).unwrap_or(reported)
        }
        _ => reported,
    }
}

fn apply_style_props(out: &mut RetainedNode, node: &UiNode) {
    let props = &node.style;
    let (mut taffy, mut visual) = style_props_to_patches(props, &node.widget_type);
    // Components choose their own layout and colours unless the plugin says otherwise.
    taffy.display = None;
    taffy.flex_direction = props.direction;
    visual.background = props.bg.clone();
    if let WidgetType::Icon(_) | WidgetType::Image { .. } | WidgetType::Spinner { .. } =
        &node.widget_type
    {
        taffy.width = None;
        taffy.height = None;
    }
    let is_bar = matches!(out.content, UiContent::ThinSlider { .. })
        || matches!(node.widget_type, WidgetType::Progress { .. } | WidgetType::TimeBar { .. });
    if is_bar {
        taffy.height = None;
        visual.text_color = None;
    }

    if let UiContent::Svg { hover_motion, .. } = &mut out.content {
        *hover_motion = props.hover_motion;
    }

    let is_container = matches!(
        node.widget_type,
        WidgetType::Box
            | WidgetType::Row
            | WidgetType::Column
            | WidgetType::ScrollView
            | WidgetType::Spacer
            | WidgetType::Text(_)
            | WidgetType::Clock(_)
            | WidgetType::Tooltip(_)
    );
    let style = &mut out.style;
    if is_container && style.taffy.min_width.is_none() {
        style.taffy.min_width = Some(LengthValue::Px(0.0));
    }

    // A plugin that recolours a control without saying what it looks like when hovered gets a
    // slight fade in place of Mana's own hover colour.
    if props.bg.is_some() && props.hover.is_none() && style.hover.is_some() {
        style.hover = Some(Box::new(UiStyle::default().opacity(0.85)));
        style.pressed = Some(Box::new(UiStyle::default().opacity(0.7)));
    }
    let mut over = UiStyle {
        taffy,
        visual,
        ..Default::default()
    };
    over.extra.flex_wrap = props.flex_wrap;
    if props.monospace == Some(true) {
        over.visual.font_family = Some(MONOSPACE_FONT.to_owned());
    }
    if props.cursor.as_deref() == Some("pointer") {
        over = over.cursor_pointer();
    }
    style.extra.truncate |= props.overflow.as_deref() == Some("ellipsis");
    if props.font_size.is_some() && over.visual.line_height.is_none() {
        over.visual.line_height = props.font_size.map(|px| (px * 1.3).round());
    }
    merge_style(style, over);
    if let Some(hover) = &props.hover {
        style.hover = Some(Box::new(state_style(hover)));
    }
    if props.motion.is_some() && style.hover.is_some() && is_container {
        style.motion = props.motion.clone();
    }
}

fn state_style(props: &StyleProps) -> UiStyle {
    let (_, visual) = style_props_to_patches(props, &WidgetType::Box);
    UiStyle {
        visual,
        ..Default::default()
    }
}

fn merge_style(base: &mut UiStyle, over: UiStyle) {
    macro_rules! take {
        ($part:ident: $($field:ident),+ $(,)?) => {
            $(if over.$part.$field.is_some() {
                base.$part.$field = over.$part.$field.clone();
            })+
        };
    }
    take!(taffy: position, overflow_x, overflow_y, flex_direction, flex_grow, flex_shrink,
        align_items, justify_content, gap_x, gap_y, width, height, min_width, min_height,
        max_width, max_height, padding, margin, inset);
    take!(visual: background, text_color, border_color, border_widths, corner_radii, opacity,
        font_family, font_size, font_weight, line_height);
    take!(extra: flex_wrap, mouse_cursor);
}
