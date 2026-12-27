//! Turns a component tree into Phoenix elements.
//!
//! This happens in two steps. [`resolve_node_tree`] works out what every element looks like right
//! now: it registers the interactive ones, blends hover and press colours, advances value
//! animations and breaks switches, sliders and other controls down into plain boxes. The second
//! step hands those boxes to Phoenix.

use std::ffi::c_void;
use std::rc::Rc;
use sunrise_abi::{
    AlignValue, ColorValue, Edges, HoverMotion, JustifyValue, LengthValue, OverflowValue,
    PositionValue, ShadowSpec, SunriseCaps,
};

use super::{
    InputView, RetainedNode, SLIDER_THUMB_INSET, SwitchStyleMode, THIN_SLIDER_HEIGHT, UiContent,
    UiStyle, icon_svg, row, text,
};
use crate::animations::{
    FOCUS_TIMING, HOVER_TIMING, MotionCurve, PhoenixTimingSpec, SWING_TIMING, SWITCH_TIMING,
    global_motion_engine, preset_timing, swing_angle_deg,
};
use crate::assets::{quantize_svg_angle_deg, resolve_rotated_svg_asset};
use crate::error::GpuiError;
use crate::interaction::{
    InteractiveTargetSpec, PaintLayer, dragged_slider_id, hovered_element_id, mark_pointer_sensitive, pressed_look,
    register_interactive_target, set_clip_container, set_disabled, set_inert,
};
use crate::seams::{StyleRefinementPatcher, srgba_to_hsla};
use crate::smooth_scroll::note_box;
use crate::splicer::{
    PHOENIX_DIV_SIZE, PhoenixAnyElement, PhoenixBoxShadow, PhoenixHostOps, patch_div_style_with,
    push_child_into_phoenix_div,
};
use crate::theme_tokens::{ManaThemeTokens, is_reduced_motion_enabled, mana};
use crate::zoom::zoomed;
use sunrise_abi::MotionPreset;

const MAX_DEPTH: usize = 128;
const DISABLED_OPACITY: f32 = 0.5;

const SLIDER_GROW_TIMING: PhoenixTimingSpec =
    PhoenixTimingSpec::both_ways(100.0, MotionCurve::Linear);
const RADIO_TIMING: PhoenixTimingSpec = PhoenixTimingSpec {
    enter_ms: 333.0,
    exit_ms: 250.0,
    enter_curve: MotionCurve::Linear,
    exit_curve: MotionCurve::Linear,
};
const PROGRESS_TIMING: PhoenixTimingSpec =
    PhoenixTimingSpec::both_ways(200.0, MotionCurve::EaseOut);

const PICTURE_PLACEHOLDER: &str = "icons/Music.svg";

const SWITCH_SIZE: (f32, f32) = (48.0, 24.0);
const SLIDER_HEIGHT: f32 = 24.0;

type Rgba = [u8; 4];

pub fn materialize_retained_node(
    host: &dyn PhoenixHostOps,
    patcher: &StyleRefinementPatcher,
    tokens: &ManaThemeTokens,
    node: &RetainedNode,
    window: *mut c_void,
    app: *mut c_void,
) -> Result<PhoenixAnyElement, GpuiError> {
    let resolved = resolve_node_tree(tokens, node.clone(), host.tier_a_caps());
    let emitter = Emitter {
        host,
        patcher,
        tokens,
        window,
        app,
    };
    emitter.emit(&resolved, 0)
}

/// The tree with every control broken down into boxes and every colour as it is at this moment.
/// Controls Phoenix can draw itself, going by `native`, stay as they are.
pub fn resolve_node_tree(
    tokens: &ManaThemeTokens,
    node: RetainedNode,
    native: SunriseCaps,
) -> RetainedNode {
    let (pressed, is_press_over) = pressed_look();
    let resolver = Resolver {
        tokens,
        native,
        reduced_motion: is_reduced_motion_enabled(),
        hovered: hovered_element_id(),
        dragged: dragged_slider_id(),
        pressed,
        is_press_over,
    };
    resolver.resolve(node, Scope::default())
}

/// What an element takes over from the ones around it.
#[derive(Clone, Default)]
struct Scope {
    layer: PaintLayer,
    disabled: bool,
    /// Something further out changes its look when the pointer is on this element.
    inside_hover_style: bool,
    is_under_pointer: bool,
    text_color: Option<Rgba>,
    button: Option<(bool, Option<Rgba>)>,
    /// The closest element around it that crops what does not fit.
    clip: Option<Rc<str>>,
}

/// How far the hover and press looks are blended in, 0 to 1.
#[derive(Clone, Copy, Default)]
struct Pointer {
    is_over: bool,
    is_down: bool,
    hover: f32,
    press: f32,
}

struct Resolver<'a> {
    tokens: &'a ManaThemeTokens,
    native: SunriseCaps,
    reduced_motion: bool,
    hovered: Option<String>,
    dragged: Option<String>,
    pressed: Option<String>,
    /// The pressed one has been let go of and only still looks pressed.
    is_press_over: bool,
}

impl Resolver<'_> {
    fn resolve(&self, mut node: RetainedNode, outer: Scope) -> RetainedNode {
        let mut scope = Scope {
            layer: outer.layer.max(node.layer),
            disabled: outer.disabled || node.disabled,
            inside_hover_style: outer.inside_hover_style
                || node.style.hover.is_some()
                || node.style.pressed.is_some(),
            is_under_pointer: outer.is_under_pointer,
            text_color: outer.text_color,
            button: outer.button,
            clip: outer.clip.clone(),
        };
        if node.style.hover.is_some() {
            scope.is_under_pointer = [&self.hovered, &self.dragged]
                .into_iter()
                .flatten()
                .any(|id| node.contains_id(id));
        }
        self.register(&node, &scope);
        if crops_children(&node) {
            scope.clip = Some(node.id.as_str().into());
        }
        let pointer = self.pointer_on(&node, &scope);

        match std::mem::take(&mut node.content) {
            UiContent::ManaSwitch { checked, mode } => {
                if mode == SwitchStyleMode::ManaOfficial
                    && self.native.contains(SunriseCaps::MANA_SWITCH)
                {
                    node.content = UiContent::ManaSwitch { checked, mode };
                    return node;
                }
                self.build_switch(&mut node, checked, pointer);
            }
            UiContent::ManaCheckbox {
                checked,
                has_border,
                label,
            } => {
                if label.is_none() && self.native.contains(SunriseCaps::MANA_CHECKBOX) {
                    node.content = UiContent::ManaCheckbox {
                        checked,
                        has_border,
                        label,
                    };
                    return node;
                }
                self.build_checkbox(&mut node, checked, label, pointer);
            }
            UiContent::ManaRadio {
                checked,
                size,
                label,
            } => {
                if label.is_none() && self.native.contains(SunriseCaps::MANA_RADIO) {
                    node.content = UiContent::ManaRadio {
                        checked,
                        size,
                        label,
                    };
                    return node;
                }
                self.build_radio(&mut node, checked, size, label, pointer);
            }
            UiContent::ManaSlider { ratio, value_label } => {
                self.build_slider(&mut node, ratio, value_label, pointer);
            }
            UiContent::TextInput(view) => self.build_text_input(&mut node, view),
            UiContent::ProgressBar {
                ratio,
                indeterminate,
                width,
                height,
                color,
            } => self.build_progress(&mut node, ratio, indeterminate, width, height, color),
            UiContent::Spinner { size, color } => self.build_spinner(&mut node, size, color),
            UiContent::ThinSlider {
                ratio,
                label,
                height,
                color,
            } => self.build_thin_slider(&mut node, ratio, label, height, color, pointer),
            other => node.content = other,
        }

        if let Some(hover) = &node.style.hover {
            let rest = self.color(node.style.visual.text_color.as_ref()).or(scope.text_color);
            let over = self.color(hover.visual.text_color.as_ref()).or(rest);
            scope.button = Some((pointer.is_over, if pointer.is_over { over } else { rest }));
        }
        self.blend_pointer_styles(&mut node.style, pointer, scope.text_color);
        if node.disabled && !outer.disabled {
            let opacity = node.style.visual.opacity.unwrap_or(1.0);
            node.style.visual.opacity = Some(opacity * DISABLED_OPACITY);
        }
        if let Some(rgba) = self.color(node.style.visual.text_color.as_ref()) {
            scope.text_color = Some(rgba);
        }
        if let UiContent::Svg {
            path,
            color,
            hover_motion: Some(HoverMotion::Swing),
            ..
        } = &mut node.content
        {
            let (is_over, button_color) = scope.button.unwrap_or_default();
            *path = resolve_rotated_svg_asset(path, self.swing(&node.id, is_over));
            *color = color.take().or(button_color.map(solid));
        }
        if let UiContent::Svg { color, .. } = &mut node.content {
            if color.is_none() {
                *color = Some(match scope.text_color {
                    Some(rgba) => solid(rgba),
                    None => mana("icon_default"),
                });
            }
        }
        node.children = std::mem::take(&mut node.children)
            .into_iter()
            .filter(|child| child.show_on_hover.is_none_or(|on| on == scope.is_under_pointer))
            .map(|child| self.resolve(child, scope.clone()))
            .collect();
        node
    }

    fn swing(&self, id: &str, is_over: bool) -> i16 {
        if !is_over {
            return 0;
        }
        let progress = global_motion_engine().lock().enter(&format!("swing:{id}"), SWING_TIMING);
        quantize_svg_angle_deg(swing_angle_deg(progress))
    }

    fn register(&self, node: &RetainedNode, scope: &Scope) {
        if node.id.is_empty() {
            return;
        }
        let is_clickable = node.is_clickable();
        let has_callback = node.on_click.is_some()
            || node.on_change.is_some()
            || node.handler_id.is_some()
            || node.bind.is_some()
            || node.slider.is_some()
            || node.focus_input.is_some();
        if has_callback || scope.layer != PaintLayer::Base {
            let (focus_key, focus_numeric, focus_secret, focus_value) = match &node.focus_input {
                Some((key, numeric, secret, value)) => {
                    (Some(key.clone()), *numeric, *secret, value.clone())
                }
                None => (None, false, false, None),
            };
            register_interactive_target(InteractiveTargetSpec {
                element_id: node.id.clone(),
                node_key: node.id.clone(),
                layer: scope.layer,
                plugin_id: node.plugin_id.clone(),
                surface_id: node.surface_id.clone(),
                handler_id: node.handler_id,
                bind: node.bind.clone(),
                on_click: node.on_click.clone(),
                on_change: node.on_change.clone(),
                slider: node.slider,
                focus_input_key: focus_key,
                focus_numeric,
                focus_secret,
                focus_initial_value: focus_value,
            });
        }
        set_clip_container(&node.id, scope.clip.as_deref());
        set_inert(&node.id, !is_clickable && !node.blocks_clicks);
        set_disabled(&node.id, scope.disabled && is_clickable);
        let is_control = matches!(
            node.content,
            UiContent::ManaSwitch { .. }
                | UiContent::ManaCheckbox { .. }
                | UiContent::ManaRadio { .. }
                | UiContent::ManaSlider { .. }
                | UiContent::ThinSlider { .. }
        );
        if scope.inside_hover_style || is_control {
            mark_pointer_sensitive(&node.id);
        }
    }

    fn pointer_on(&self, node: &RetainedNode, scope: &Scope) -> Pointer {
        let reacts = node.style.hover.is_some()
            || node.style.pressed.is_some()
            || matches!(
                node.content,
                UiContent::ManaSwitch { .. }
                    | UiContent::ManaCheckbox { .. }
                    | UiContent::ManaRadio { .. }
                    | UiContent::ManaSlider { .. }
                    | UiContent::ThinSlider { .. }
            );
        if !reacts || scope.disabled {
            return Pointer::default();
        }
        let is_over = node.hovered
            || self
                .hovered
                .as_deref()
                .is_some_and(|id| node.contains_id(id));
        let is_down = !node.id.is_empty() && self.pressed.as_deref() == Some(node.id.as_str());
        if is_down && self.is_press_over {
            global_motion_engine().lock().keep_rendering();
        }
        let timing = node.style.motion.as_ref().map_or(HOVER_TIMING, preset_timing);
        Pointer {
            is_over,
            is_down,
            hover: drive("hover", &node.id, is_over, timing),
            press: drive("press", &node.id, is_down, timing),
        }
    }

    fn color(&self, value: Option<&ColorValue>) -> Option<Rgba> {
        value.and_then(|c| self.tokens.resolve_color(c))
    }

    fn token(&self, name: &str) -> Rgba {
        self.tokens.resolve_color(&mana(name)).unwrap_or_default()
    }

    fn blend_pointer_styles(
        &self,
        style: &mut UiStyle,
        pointer: Pointer,
        outer_text: Option<Rgba>,
    ) {
        let layers = [
            (style.hover.take(), pointer.hover),
            (style.pressed.take(), pointer.press),
        ];
        for (over, amount) in layers {
            let Some(over) = over else { continue };
            if over.extra.mouse_cursor.is_some() {
                style.extra.mouse_cursor = over.extra.mouse_cursor;
            }
            if amount <= 0.0 {
                continue;
            }
            let visual = &mut style.visual;
            if let Some(to) = self.color(over.visual.background.as_ref()) {
                let from = self
                    .color(visual.background.as_ref())
                    .unwrap_or([to[0], to[1], to[2], 0]);
                visual.background = Some(solid(mix(from, to, amount)));
            }
            if let Some(to) = self.color(over.visual.border_color.as_ref()) {
                let from = self
                    .color(visual.border_color.as_ref())
                    .unwrap_or([to[0], to[1], to[2], 0]);
                visual.border_color = Some(solid(mix(from, to, amount)));
            }
            if let Some(to) = self.color(over.visual.text_color.as_ref()) {
                let from = self
                    .color(visual.text_color.as_ref())
                    .or(outer_text)
                    .unwrap_or(self.tokens.text_normal);
                visual.text_color = Some(solid(mix(from, to, amount)));
            }
            if let Some(to) = over.visual.opacity {
                let from = visual.opacity.unwrap_or(1.0);
                visual.opacity = Some(from + (to - from) * amount);
            }
        }
    }

    /// Mana's switch. One value runs from 0 (off) to 1 (on), stops a tenth short while the switch
    /// is held down, and every measure of the thumb follows it through its own keyframes.
    fn build_switch(&self, node: &mut RetainedNode, checked: bool, pointer: Pointer) {
        const STOPS_OFF: [f32; 6] = [0.0, 0.1, 0.2, 0.5, 0.7, 1.0];
        const STOPS_ON: [f32; 6] = [0.0, 0.3, 0.5, 0.8, 0.9, 1.0];
        const WIDTH: [f32; 6] = [16.0, 16.0, 19.0, 22.0, 19.0, 16.0];
        const HEIGHT: [f32; 6] = [16.0, 10.0, 19.0, 10.0, 19.0, 16.0];
        const TOP: [f32; 6] = [4.0, 7.0, 2.5, 7.0, 2.5, 4.0];
        const LEFT: [f32; 6] = [4.0, 4.0, 2.5, 1.0, 2.5, 4.0];
        const RADIUS: [f32; 6] = [8.0, 5.0, 9.5, 5.0, 9.5, 8.0];
        const TRAVEL_STOPS: [f32; 6] = [0.0, 0.1, 0.4, 0.6, 0.9, 1.0];
        const TRAVEL: [f32; 6] = [1.0, 1.0, 1.0, 24.0, 24.0, 24.0];

        let target = match (checked, pointer.is_down) {
            (false, false) => 0.0,
            (false, true) => 0.1,
            (true, true) => 0.9,
            (true, false) => 1.0,
        };
        let v = drive_to("switch", &node.id, target, SWITCH_TIMING);
        let shape = |values: [f32; 6]| {
            if self.reduced_motion {
                values[0]
            } else if checked {
                let mut reversed = values;
                reversed.reverse();
                keyframes(&STOPS_ON, &reversed, v)
            } else {
                keyframes(&STOPS_OFF, &values, v)
            }
        };
        let on = ((v - 0.1) / 0.8).clamp(0.0, 1.0);
        let blend = |off: &str, off_hover: &str, sel: &str, sel_hover: &str| {
            let rest = mix(self.token(off), self.token(off_hover), pointer.hover);
            let selected = mix(self.token(sel), self.token(sel_hover), pointer.hover);
            solid(mix(rest, selected, on))
        };
        let track = blend(
            "switch_background_default",
            "switch_background_hover",
            "switch_background_selected_default",
            "switch_background_selected_hover",
        );
        let border = blend(
            "switch_border_default",
            "switch_border_hover",
            "switch_border_selected_default",
            "switch_border_selected_default",
        );
        let thumb = solid(mix(
            self.token("switch_thumb_background_default"),
            self.token("switch_thumb_background_selected_default"),
            on,
        ));

        // Offsets are measured from inside the one pixel border.
        let left = keyframes(&TRAVEL_STOPS, &TRAVEL, v) + shape(LEFT) - 1.0;
        let top = shape(TOP) - 1.0;
        let (w, h, radius) = (shape(WIDTH), shape(HEIGHT), shape(RADIUS));
        node.style = std::mem::take(&mut node.style)
            .size(SWITCH_SIZE.0, SWITCH_SIZE.1)
            .radius(16.0)
            .bg(track)
            .border(1.0, border);
        node.style.taffy.position = Some(PositionValue::Relative);
        node.children = vec![
            RetainedNode::default().with_style(|s| {
                s.absolute(Some(top), None, None, Some(left))
                    .size(w, h)
                    .radius(radius)
                    .bg(thumb)
            }),
        ];
    }

    fn build_checkbox(
        &self,
        node: &mut RetainedNode,
        checked: bool,
        label: Option<String>,
        pointer: Pointer,
    ) {
        let timing = preset_timing(&MotionPreset::Checkbox);
        let v = drive("check", &node.id, checked, timing);
        let rest = mix(
            self.token("checkbox_background_default"),
            self.token("checkbox_background_hover"),
            pointer.hover,
        );
        let selected = mix(
            self.token("checkbox_background_selected_default"),
            self.token("checkbox_background_selected_hover"),
            pointer.hover,
        );
        let rest_border = mix(
            self.token("checkbox_border_default"),
            self.token("checkbox_border_hover"),
            pointer.hover,
        );
        let fill = if checked { (v / 0.25).min(1.0) } else { v };
        let mark = if checked && v < 0.26 {
            // The check starts as a growing dot.
            let dot = 2.2 * keyframes(&[0.0, 0.25], &[1.0, 3.0], v);
            (v > 0.0).then(|| {
                RetainedNode::default().with_style(|s| {
                    s.size(dot, dot)
                        .radius(dot * 0.5)
                        .bg(mana("checkbox_icon_active"))
                })
            })
        } else {
            let scale = if checked {
                keyframes(&[0.26, 0.75, 1.0], &[0.7, 1.1, 1.0], v)
            } else {
                keyframes(&[0.74, 1.0], &[0.7, 1.0], v)
            };
            (checked || v > 0.74).then(|| {
                icon_svg(
                    "",
                    "icons/CheckmarkSmallBold.svg",
                    18.0 * scale,
                    Some(mana("checkbox_icon_active")),
                )
            })
        };
        let square = row()
            .with_style(|s| {
                s.size(20.0, 20.0)
                    .flex_shrink(0.0)
                    .align(AlignValue::Center)
                    .justify(JustifyValue::Center)
                    .radius(4.0)
                    .bg(solid(mix(rest, selected, fill)))
                    .border(
                        1.0,
                        solid(mix(
                            rest_border,
                            self.token("checkbox_border_selected_default"),
                            fill,
                        )),
                    )
            })
            .child_opt(mark);
        self.finish_labelled_control(node, square, label);
    }

    fn build_radio(
        &self,
        node: &mut RetainedNode,
        checked: bool,
        size: f32,
        label: Option<String>,
        pointer: Pointer,
    ) {
        let v = drive("radio", &node.id, checked, RADIO_TIMING);
        let disc_scale = if checked {
            let u = (v * RADIO_TIMING.enter_ms / 225.0).min(1.0);
            keyframes(&[0.0, 0.35, 0.4, 1.0], &[0.0, 0.33, 1.15, 1.0], u)
        } else {
            v
        };
        let dot_scale = if checked {
            keyframes(&[0.0, 0.4, 0.75, 1.0], &[0.0, 1.2, 1.0, 1.0], v)
        } else {
            v
        };
        let centred = |d: f32| {
            // One pixel of border on each side is outside the positioning box.
            let inset = (size - d) * 0.5 - 1.0;
            UiStyle::default()
                .absolute(Some(inset), None, None, Some(inset))
                .size(d, d)
                .radius(d * 0.5)
        };
        let selected = mix(
            self.token("radio_background_selected_default"),
            self.token("radio_background_selected_hover"),
            pointer.hover,
        );
        let disc = (disc_scale > 0.01).then(|| RetainedNode {
            style: centred((size + 1.0) * disc_scale)
                .bg(solid(selected))
                .border(1.0, mana("radio_border_selected_default")),
            ..Default::default()
        });
        let dot = (dot_scale > 0.01).then(|| RetainedNode {
            style: centred(size * 0.4 * dot_scale).bg(mana("radio_thumb_background_active")),
            ..Default::default()
        });
        let border = mix(
            self.token("radio_border_default"),
            self.token("radio_border_hover"),
            pointer.hover,
        );
        let circle = row()
            .with_style(|mut s| {
                s = s
                    .size(size, size)
                    .flex_shrink(0.0)
                    .radius(size * 0.5)
                    .bg(mana("radio_background_default"))
                    .border(1.0, solid(border));
                s.taffy.position = Some(PositionValue::Relative);
                s
            })
            .child_opt(disc)
            .child_opt(dot);
        self.finish_labelled_control(node, circle, label);
    }

    fn finish_labelled_control(
        &self,
        node: &mut RetainedNode,
        control: RetainedNode,
        label: Option<String>,
    ) {
        node.style = std::mem::take(&mut node.style)
            .row()
            .align(AlignValue::Start)
            .gap(12.0);
        node.children = vec![control];
        node.children.extend(label.map(|l| {
            text(l).with_style(|s| s.text_lg().min_size(Some(0.0), None).fg(mana("text_strong")))
        }));
    }

    fn build_slider(
        &self,
        node: &mut RetainedNode,
        ratio: f32,
        value_label: Option<String>,
        pointer: Pointer,
    ) {
        let is_dragged = crate::interaction::is_slider_dragged(&node.id);
        let grow = drive(
            "slide",
            &node.id,
            pointer.is_over || is_dragged,
            SLIDER_GROW_TIMING,
        );
        let ratio = ratio.clamp(0.0, 1.0);
        let rail_h = 4.0 + 2.0 * grow;
        let thumb_d = 16.0 + 4.0 * grow;
        let rail = slider_rail(
            (SLIDER_HEIGHT, rail_h),
            ratio,
            mana("slider_track_background"),
            mana("slider_indicator_background"),
        );
        let bubble = value_label.filter(|_| is_dragged);
        node.style.taffy.position = Some(PositionValue::Relative);
        node.children = vec![rail, slider_thumb(SLIDER_HEIGHT, thumb_d, ratio, bubble)];
    }

    fn build_thin_slider(
        &self,
        node: &mut RetainedNode,
        ratio: f32,
        label: String,
        height: f32,
        color: Option<ColorValue>,
        pointer: Pointer,
    ) {
        let is_dragged = crate::interaction::is_slider_dragged(&node.id);
        let grow = drive(
            "slide",
            &node.id,
            pointer.is_over || is_dragged,
            SLIDER_GROW_TIMING,
        );
        let rail = slider_rail(
            (THIN_SLIDER_HEIGHT, height),
            ratio,
            mana("progressbar_track_background"),
            color.unwrap_or_else(|| mana("progressbar_indicator_background")),
        );
        let bubble = is_dragged.then_some(label);
        node.style.taffy.position = Some(PositionValue::Relative);
        node.children = vec![rail];
        if grow > 0.0 {
            let thumb_d = THIN_SLIDER_HEIGHT * grow;
            node.children
                .push(slider_thumb(THIN_SLIDER_HEIGHT, thumb_d, ratio, bubble));
        }
    }

    fn build_text_input(&self, node: &mut RetainedNode, view: InputView) {
        let focus = drive("focus", &node.id, view.caret.is_some(), FOCUS_TIMING);
        let border = mix(
            self.token("input_border_default"),
            self.token("input_border_active"),
            focus,
        );
        let visual = &mut node.style.visual;
        visual
            .background
            .get_or_insert_with(|| mana("input_background_default"));
        visual.border_widths.get_or_insert(Edges::all(1.0));
        visual.border_color = Some(solid(border));

        let is_empty = view.value.is_empty();
        let show = |s: &str| {
            if view.password {
                "\u{2022}".repeat(s.chars().count())
            } else {
                s.to_owned()
            }
        };
        let piece = |content: String, token: &str| RetainedNode {
            content: UiContent::Text(content),
            style: UiStyle::default().flex_shrink(0.0).nowrap().fg(mana(token)),
            ..Default::default()
        };
        let line_height = node.style.visual.line_height.unwrap_or(20.0);
        let caret_bar = || {
            RetainedNode::default().with_style(|s| {
                s.size(1.0, line_height)
                    .flex_shrink(0.0)
                    .bg(mana("input_text_default"))
            })
        };

        let line = row().with_style(|s| {
            s.flex_grow(1.0)
                .flex_shrink(1.0)
                .flex_basis(LengthValue::Px(0.0))
                .min_size(Some(0.0), None)
                .align(AlignValue::Center)
                .overflow_hidden()
        });
        let content = match view.caret {
            Some(caret) if !is_empty => {
                let caret = caret.min(view.value.len());
                let (before, after) = view.value.split_at(caret);
                // The end of a long text matters while typing, the start after Home.
                let anchor = if caret * 2 >= view.value.len() {
                    JustifyValue::End
                } else {
                    JustifyValue::Start
                };
                let overflows = view.value.chars().count() > 24;
                line.with_style(|s| if overflows { s.justify(anchor) } else { s })
                    .child_opt(
                        (!before.is_empty()).then(|| piece(show(before), "input_text_default")),
                    )
                    .child(caret_bar())
                    .child_opt(
                        (!after.is_empty()).then(|| piece(show(after), "input_text_default")),
                    )
            }
            Some(_) => line.child(caret_bar()).child(piece(
                view.placeholder.clone(),
                "input_placeholder_text_default",
            )),
            None if is_empty => line.child(
                piece(view.placeholder.clone(), "input_placeholder_text_default")
                    .with_style(|s| s.flex_shrink(1.0).truncate()),
            ),
            None => line.child(
                piece(show(&view.value), "input_text_default")
                    .with_style(|s| s.flex_shrink(1.0).truncate()),
            ),
        };

        let trailing = std::mem::take(&mut node.children);
        node.children.extend(
            view.leading_icon
                .map(|path| icon_svg("", path, 16.0, Some(mana("input_icon_default")))),
        );
        node.children.push(content);
        node.children.extend(trailing);
    }

    fn build_progress(
        &self,
        node: &mut RetainedNode,
        ratio: Option<f32>,
        indeterminate: bool,
        width: Option<f32>,
        height: f32,
        color: Option<ColorValue>,
    ) {
        let (left, share) = if indeterminate {
            let phase = if self.reduced_motion {
                0.5
            } else {
                global_motion_engine().lock().loop_phase(1400.0)
            };
            // Runs in from the left and out on the right.
            (phase * 1.4 - 0.4, 0.4)
        } else {
            let target = ratio.unwrap_or(0.0).clamp(0.0, 1.0);
            (0.0, drive_to("progress", &node.id, target, PROGRESS_TIMING))
        };
        let fill = RetainedNode::default().with_style(|mut s| {
            s = s
                .radius(height * 0.5)
                .bg(color.unwrap_or_else(|| mana("progressbar_indicator_background")));
            s.taffy.position = Some(PositionValue::Absolute);
            s.taffy.inset = Some([
                Some(LengthValue::Px(0.0)),
                None,
                Some(LengthValue::Px(0.0)),
                Some(LengthValue::Percent(left * 100.0)),
            ]);
            s.taffy.width = Some(LengthValue::Percent(share * 100.0));
            s
        });
        let track = RetainedNode::default()
            .with_style(|mut s| {
                s = s
                    .h(height)
                    .radius(height * 0.5)
                    .overflow_hidden()
                    .bg(mana("progressbar_track_background"));
                s.taffy.position = Some(PositionValue::Relative);
                s.taffy.width = Some(match width {
                    Some(px) => LengthValue::Px(px),
                    None => LengthValue::Percent(100.0),
                });
                s
            })
            .child(fill);
        node.children.push(track);
    }

    /// Three dots that light up one after the other.
    fn build_spinner(&self, node: &mut RetainedNode, size: f32, color: Option<ColorValue>) {
        let phase = if self.reduced_motion {
            0.5
        } else {
            global_motion_engine().lock().loop_phase(1400.0)
        };
        let dot = (size * 0.3).max(4.0);
        let color = color.unwrap_or_else(|| mana("icon_subtle"));
        node.style = std::mem::take(&mut node.style)
            .row()
            .align(AlignValue::Center)
            .gap((dot * 0.66).round());
        node.children = (0..3)
            .map(|i| {
                let offset = (phase - i as f32 * 0.14).rem_euclid(1.0);
                let lit = 1.0 - (offset * 2.0 - 1.0).abs();
                RetainedNode::default().with_style(|s| {
                    s.size(dot, dot)
                        .radius(dot * 0.5)
                        .opacity(0.3 + 0.7 * lit)
                        .bg(color.clone())
                })
            })
            .collect();
    }
}

fn slider_rail(
    heights: (f32, f32),
    ratio: f32,
    track: ColorValue,
    fill: ColorValue,
) -> RetainedNode {
    let (control_h, rail_h) = heights;
    row()
        .with_style(|s| {
            s.absolute(Some((control_h - rail_h) * 0.5), Some(0.0), None, Some(0.0))
                .h(rail_h)
                .radius(4.0)
                .overflow_hidden()
                .bg(track)
        })
        .child(RetainedNode::default().with_style(|mut s| {
            s = s.h(rail_h).flex_shrink(0.0).radius(4.0).bg(fill);
            s.taffy.width = Some(LengthValue::Percent(ratio * 100.0));
            s
        }))
}

fn slider_thumb(control_h: f32, thumb_d: f32, ratio: f32, bubble: Option<String>) -> RetainedNode {
    let on_thumb = |mut s: UiStyle| {
        s.taffy.position = Some(PositionValue::Absolute);
        s.taffy.inset = Some([
            Some(LengthValue::Px(0.0)),
            None,
            None,
            Some(LengthValue::Percent(ratio * 100.0)),
        ]);
        s
    };
    let thumb = RetainedNode::default().with_style(|s| {
        let mut s = on_thumb(s)
            .size(thumb_d, thumb_d)
            .margin(Edges {
                top: (control_h - thumb_d) * 0.5,
                left: thumb_d * -0.5,
                ..Default::default()
            })
            .radius(thumb_d * 0.5)
            .bg(ColorValue::Rgba(255, 255, 255, 255))
            .border(1.0, ColorValue::Token("border_normal".to_owned()));
        s.visual.box_shadow = Some(vec![ShadowSpec {
            offset_x: 0.0,
            offset_y: 1.0,
            blur_radius: 4.0,
            spread_radius: 0.0,
            color: Some(ColorValue::Rgba(0, 0, 0, 36)),
        }]);
        s
    });
    let bubble = bubble.map(|label| {
        row()
            .with_style(|s| {
                on_thumb(s)
                    .w(0.0)
                    .h(0.0)
                    .justify(JustifyValue::Center)
                    .align(AlignValue::End)
            })
            .child(text(label).with_style(|s| {
                s.flex_shrink(0.0)
                    .margin(Edges {
                        bottom: 2.0,
                        ..Default::default()
                    })
                    .pad(Edges::symmetric(7.0, 11.0))
                    .radius(8.0)
                    .bg(ColorValue::Token("background_surface_highest".to_owned()))
                    .border(1.0, ColorValue::Token("border_subtle".to_owned()))
                    .font_weight(500)
                    .nowrap()
            }))
    });
    RetainedNode::default()
        .with_style(|s| {
            s.absolute(
                Some(0.0),
                Some(SLIDER_THUMB_INSET),
                Some(0.0),
                Some(SLIDER_THUMB_INSET),
            )
        })
        .child(thumb)
        .child_opt(bubble)
}

fn vertical_padding(style: &UiStyle) -> f32 {
    let [top, _, bottom, _] = style.taffy.padding.unwrap_or_default();
    let px = |side| match side {
        Some(LengthValue::Px(px)) => px,
        _ => 0.0,
    };
    px(top) + px(bottom)
}

/// Only elements with an id are measured, so only they can crop what is clickable.
fn crops_children(node: &RetainedNode) -> bool {
    let crops = |o: &Option<OverflowValue>| matches!(o, Some(v) if *v != OverflowValue::Visible);
    !node.id.is_empty() && (crops(&node.style.taffy.overflow_y) || crops(&node.style.taffy.overflow_x))
}

fn drive(kind: &str, id: &str, active: bool, timing: PhoenixTimingSpec) -> f32 {
    drive_to(kind, id, if active { 1.0 } else { 0.0 }, timing)
}

/// Follows `target` over time. Elements without an id have no state to animate from.
fn drive_to(kind: &str, id: &str, target: f32, timing: PhoenixTimingSpec) -> f32 {
    if id.is_empty() {
        return target;
    }
    global_motion_engine()
        .lock()
        .drive(&format!("{kind}:{id}"), target, timing)
}

fn solid(rgba: Rgba) -> ColorValue {
    ColorValue::Rgba(rgba[0], rgba[1], rgba[2], rgba[3])
}

/// Blends two colours by their premultiplied values, so that fading in from transparent does not
/// darken on the way.
fn mix(from: Rgba, to: Rgba, amount: f32) -> Rgba {
    let t = amount.clamp(0.0, 1.0);
    let (from_a, to_a) = (from[3] as f32 / 255.0, to[3] as f32 / 255.0);
    let alpha = from_a + (to_a - from_a) * t;
    if alpha <= 0.0 {
        return [to[0], to[1], to[2], 0];
    }
    let channel = |i: usize| {
        let premultiplied = from[i] as f32 * from_a * (1.0 - t) + to[i] as f32 * to_a * t;
        (premultiplied / alpha).round().clamp(0.0, 255.0) as u8
    };
    [
        channel(0),
        channel(1),
        channel(2),
        (alpha * 255.0).round() as u8,
    ]
}

fn keyframes(stops: &[f32], values: &[f32], at: f32) -> f32 {
    debug_assert_eq!(stops.len(), values.len());
    if at <= stops[0] {
        return values[0];
    }
    for i in 1..stops.len() {
        if at <= stops[i] {
            let u = (at - stops[i - 1]) / (stops[i] - stops[i - 1]).max(1e-6);
            return values[i - 1] + (values[i] - values[i - 1]) * u;
        }
    }
    values[values.len() - 1]
}

struct DivGuard<'a> {
    host: &'a dyn PhoenixHostOps,
    buf: [u8; PHOENIX_DIV_SIZE],
    active: bool,
}

impl<'a> DivGuard<'a> {
    fn new(host: &'a dyn PhoenixHostOps) -> Self {
        let mut buf = [0u8; PHOENIX_DIV_SIZE];
        host.gpui_div_new(&mut buf);
        Self {
            host,
            buf,
            active: true,
        }
    }

    fn push_child(&mut self, child: PhoenixAnyElement) -> Result<(), GpuiError> {
        if !child.is_valid() {
            return Ok(());
        }
        if let Err(err) = push_child_into_phoenix_div(self.host, &mut self.buf, child) {
            self.host.release_any_element(child);
            return Err(err);
        }
        Ok(())
    }

    fn into_any(mut self) -> PhoenixAnyElement {
        self.active = false;
        self.host.gpui_div_into_any(&mut self.buf)
    }
}

impl Drop for DivGuard<'_> {
    fn drop(&mut self) {
        if self.active {
            let elem = self.host.gpui_div_into_any(&mut self.buf);
            self.host.release_any_element(elem);
        }
    }
}

struct Emitter<'a> {
    host: &'a dyn PhoenixHostOps,
    patcher: &'a StyleRefinementPatcher,
    tokens: &'a ManaThemeTokens,
    window: *mut c_void,
    app: *mut c_void,
}

impl Emitter<'_> {
    fn emit(&self, node: &RetainedNode, depth: usize) -> Result<PhoenixAnyElement, GpuiError> {
        let element = self.emit_still(node, depth)?;
        let popped = node
            .pop
            .and_then(|shown| self.host.mana_scale_fade_into_any(element, shown));
        Ok(popped.unwrap_or(element))
    }

    fn emit_still(
        &self,
        node: &RetainedNode,
        depth: usize,
    ) -> Result<PhoenixAnyElement, GpuiError> {
        if depth > MAX_DEPTH {
            return Err(GpuiError::Slot(format!(
                "element tree is deeper than {MAX_DEPTH} levels"
            )));
        }
        if matches!(
            node.content,
            UiContent::ManaSwitch { .. }
                | UiContent::ManaCheckbox { .. }
                | UiContent::ManaRadio { .. }
        ) {
            if let Some(control) = self.emit_native_control(node) {
                return Ok(control);
            }
            let drawn = resolve_node_tree(self.tokens, node.clone(), SunriseCaps::empty());
            return self.emit(&drawn, depth + 1);
        }
        let mut div = DivGuard::new(self.host);
        if !node.id.is_empty() {
            self.host.gpui_div_set_id_str(&mut div.buf, &node.id);
        }
        if let Some(tip) = &node.tooltip {
            self.host.gpui_div_set_tooltip(&mut div.buf, tip);
        }
        if node.style.taffy.overflow_y == Some(OverflowValue::Scroll) {
            note_box(&node.id, zoomed(vertical_padding(&node.style)));
        }
        if node.blocks_clicks {
            self.host
                .gpui_div_block_mouse(&mut div.buf, node.blocks_scroll);
        }
        patch_div_style_with(
            self.host,
            &mut div.buf,
            self.patcher,
            self.tokens,
            &node.style.taffy,
            &node.style.visual,
            Some(&node.style.extra),
        );
        self.set_shadows(&mut div, node);

        match &node.content {
            UiContent::Text(s) | UiContent::WrappedText(s) => {
                self.host.gpui_div_set_text(&mut div.buf, s);
                if let Some(child) = self.host.gpui_shared_string_into_any(s) {
                    div.push_child(child)?;
                }
            }
            UiContent::Svg {
                path, size, color, ..
            } => {
                let rgba = color
                    .as_ref()
                    .and_then(|c| self.tokens.resolve_color(c))
                    .unwrap_or(self.tokens.interactive_hover);
                if let Some(svg) = self
                    .host
                    .gpui_svg_into_any(path, LengthValue::Px(*size), srgba_to_hsla(rgba))
                {
                    div.push_child(svg)?;
                }
            }
            UiContent::Picture { path, size } => {
                let radius = node.style.visual.corner_radii.map_or(0.0, |radii| radii.top);
                let picture = self
                    .host
                    .gpui_picture_into_any(path, *size, radius)
                    .or_else(|| self.picture_placeholder(*size));
                if let Some(picture) = picture {
                    div.push_child(picture)?;
                }
            }
            UiContent::ManaIcon {
                icon_id,
                size,
                active,
            } => {
                if let Some(icon) =
                    self.host
                        .mana_icon_into_any(&node.id, *icon_id, *size, *active, self.app)
                {
                    div.push_child(icon)?;
                }
            }
            _ => {}
        }
        for child in &node.children {
            let child = self.emit(child, depth + 1)?;
            div.push_child(child)?;
        }
        Ok(div.into_any())
    }

    fn picture_placeholder(&self, size: f32) -> Option<PhoenixAnyElement> {
        let color = self
            .tokens
            .resolve_color(&mana("icon_muted"))
            .unwrap_or(self.tokens.interactive_hover);
        self.host.gpui_svg_into_any(
            PICTURE_PLACEHOLDER,
            LengthValue::Px(size),
            srgba_to_hsla(color),
        )
    }

    fn emit_native_control(&self, node: &RetainedNode) -> Option<PhoenixAnyElement> {
        match &node.content {
            UiContent::ManaSwitch { checked, .. } => self.host.mana_switch_into_any(
                &node.id,
                *checked,
                node.disabled,
                0,
                is_reduced_motion_enabled(),
                self.window,
                self.app,
            ),
            UiContent::ManaCheckbox {
                checked,
                has_border,
                ..
            } => self.host.mana_checkbox_into_any(
                &node.id,
                *checked,
                node.disabled,
                *has_border,
                self.window,
                self.app,
            ),
            UiContent::ManaRadio { checked, size, .. } => self.host.mana_radio_into_any(
                (!node.id.is_empty()).then_some(node.id.as_str()),
                *checked,
                node.disabled,
                *size,
                *size * 0.4,
                self.window,
                self.app,
            ),
            _ => None,
        }
    }

    fn set_shadows(&self, div: &mut DivGuard<'_>, node: &RetainedNode) {
        let Some(specs) = &node.style.visual.box_shadow else {
            return;
        };
        let Some(offset) = self.patcher.map().field("box_shadow") else {
            return;
        };
        let shadows: Vec<PhoenixBoxShadow> = specs
            .iter()
            .map(|spec| PhoenixBoxShadow {
                color: srgba_to_hsla(
                    spec.color
                        .as_ref()
                        .and_then(|c| self.tokens.resolve_color(c))
                        .unwrap_or([0, 0, 0, 61]),
                ),
                offset: [zoomed(spec.offset_x), zoomed(spec.offset_y)],
                blur_radius: zoomed(spec.blur_radius),
                spread_radius: zoomed(spec.spread_radius),
                inset: 0,
            })
            .collect();
        self.host
            .gpui_div_set_box_shadow(&mut div.buf, offset, &shadows);
    }
}
