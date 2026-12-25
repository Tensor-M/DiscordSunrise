//! Discord's select: a field, the list below it, and what the keyboard does with both.
//!
//! Sizes, colours and motion were measured on the selects in Discord's notification settings.

use parking_lot::Mutex;
use rustc_hash::FxHashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use sunrise_abi::{AlignValue, ColorValue, Edges, JustifyValue, LengthValue};
use windows::Win32::UI::WindowsAndMessaging::WHEEL_DELTA;

use super::{RetainedNode, UiContent, UiStyle, col, fill_col, icon_svg, inherited_text, row, text};
use crate::animations::{MotionCurve, PhoenixTimingSpec, global_motion_engine};
use crate::interaction::PaintLayer;
use crate::theme_tokens::{ColorToken, mana};

const ROW_HEIGHT: f32 = 40.0;
const ROWS_IN_VIEW: usize = 5;
const LIST_PADDING: f32 = 4.0;
const CHECK_SIZE: f32 = 20.0;
/// What the list needs besides its rows: its padding and its border.
const LIST_FRAME: f32 = 2.0 * (LIST_PADDING + 1.0);
const CHEVRON_TIMING: PhoenixTimingSpec =
    PhoenixTimingSpec::both_ways(150.0, MotionCurve::EaseInOut);
const TYPE_AHEAD_PAUSE: Duration = Duration::from_secs(1);
const KEYBOARD_RING: ColorValue = ColorValue::Rgba(0, 176, 244, 255);
const KEYBOARD_RING_PX: f32 = 4.0;

/// Fades and grows in. When it closes it is gone at once.
pub const LIST_TIMING: PhoenixTimingSpec = PhoenixTimingSpec {
    enter_ms: 100.0,
    exit_ms: 0.0,
    enter_curve: MotionCurve::QuadOut,
    exit_curve: MotionCurve::Linear,
};
const LIST_SCALE_FROM: f32 = 0.93;

#[derive(Debug, Clone, PartialEq)]
pub struct SelectOption {
    pub id: String,
    pub label: String,
}

#[derive(Debug, Clone)]
pub struct Select {
    pub id: String,
    pub label: String,
    pub options: Vec<SelectOption>,
    pub selected: Option<usize>,
    pub is_open: bool,
}

/// The select that was clicked last. It takes the keyboard until something else is clicked.
#[derive(Default)]
struct Focus {
    id: String,
    /// The keyboard was used on it, and not only the pointer.
    has_keyboard: bool,
    highlighted: Option<usize>,
    /// Set once the keyboard is used in the open list.
    first_in_view: Option<usize>,
    rows_in_view: usize,
    /// What the wheel has turned towards the next row.
    wheel: i32,
    typed: String,
    typed_at: Option<Instant>,
}

#[derive(Default)]
struct Selects {
    drawn: FxHashMap<String, Select>,
    focus: Option<Focus>,
}

static SELECTS: Mutex<Option<Selects>> = Mutex::new(None);
static SELECTS_VERSION: AtomicU64 = AtomicU64::new(1);

#[inline]
fn bump_selects_version() {
    SELECTS_VERSION.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn selects_version() -> u64 {
    SELECTS_VERSION.load(Ordering::Acquire)
}

fn with_selects<T>(run: impl FnOnce(&mut Selects) -> T) -> T {
    run(SELECTS.lock().get_or_insert_with(Selects::default))
}

impl Selects {
    /// The next key can come before the change is drawn.
    fn set_open(&mut self, id: &str, is_open: bool) {
        if let Some(select) = self.drawn.get_mut(id) {
            select.is_open = is_open;
        }
        if !is_open {
            self.forget_place_in(id);
        }
    }

    fn forget_place_in(&mut self, id: &str) {
        if let Some(focus) = self.focus.as_mut().filter(|focus| focus.id == id) {
            focus.highlighted = None;
            focus.first_in_view = None;
            focus.wheel = 0;
        }
    }
}

impl Select {
    pub fn field(&self) -> RetainedNode {
        let (is_focused, has_ring) = with_selects(|selects| {
            let was_open = selects
                .drawn
                .insert(self.id.clone(), self.clone())
                .is_some_and(|select| select.is_open);
            if was_open && !self.is_open {
                selects.forget_place_in(&self.id);
            }
            let focus = selects.focus.as_ref().filter(|focus| focus.id == self.id);
            focus.map_or((false, false), |focus| {
                (true, focus.has_keyboard && !self.is_open)
            })
        });
        let (border_px, border) = if is_focused || self.is_open {
            (2.0, ColorToken::Brand.to_color_value())
        } else {
            (1.0, mana("input_border_default"))
        };
        let flip = global_motion_engine().lock().drive(
            &format!("select:{}", self.id),
            if self.is_open { 1.0 } else { 0.0 },
            CHEVRON_TIMING,
        );
        row()
            .with_id(self.id.as_str())
            .with_style(|s| {
                s.w_full()
                    .min_size(Some(0.0), Some(ROW_HEIGHT))
                    .align(AlignValue::Center)
                    .justify(JustifyValue::SpaceBetween)
                    .gap(8.0)
                    .pad(Edges {
                        top: 8.0 - border_px,
                        right: 9.0 - border_px,
                        bottom: 8.0 - border_px,
                        left: 13.0 - border_px,
                    })
                    .radius(8.0)
                    .bg(mana("input_background_default"))
                    .border(border_px, border)
                    .cursor_pointer()
            })
            .child(fill_col().child(text(self.label.as_str()).with_style(|s| {
                s.text_lg()
                    .font_weight(400)
                    .fg(mana("input_text_default"))
                    .truncate()
            })))
            .child(icon_svg(
                "",
                self.chevron(flip),
                24.0,
                Some(mana("input_text_default")),
            ))
            .child_opt(has_ring.then(|| keyboard_ring(border_px, 8.0)))
    }

    fn chevron(&self, flip: f32) -> String {
        const DOWN: &str = "icons/ChevronSmallDown.svg";
        if crate::assets::is_composite_asset_hook_installed() {
            crate::assets::flipped_icon_path(DOWN, flip)
        } else if self.is_open {
            "icons/ChevronSmallUp.svg".to_owned()
        } else {
            DOWN.to_owned()
        }
    }

    pub fn list_height(&self) -> f32 {
        self.options.len().min(ROWS_IN_VIEW) as f32 * ROW_HEIGHT + LIST_FRAME
    }

    /// The panel with the options. It scrolls if `height` is not enough for all of them.
    /// `finish` gets every row and can add what a click on it does.
    pub fn list(
        &self,
        id: impl Into<String>,
        height: f32,
        finish: impl Fn(usize, RetainedNode) -> RetainedNode,
    ) -> RetainedNode {
        let rows_height = height - LIST_FRAME;
        let rows_in_view = ((rows_height / ROW_HEIGHT) as usize).max(1);
        let (highlighted, first_in_view) = with_selects(|selects| {
            let focus = selects.focus.as_mut().filter(|focus| focus.id == self.id);
            let Some(focus) = focus else {
                return (None, None);
            };
            focus.rows_in_view = rows_in_view;
            if let (Some(first), Some(highlighted)) = (focus.first_in_view, focus.highlighted) {
                let lowest = (highlighted + 1).saturating_sub(rows_in_view);
                focus.first_in_view = Some(first.clamp(lowest, highlighted));
            }
            (focus.highlighted, focus.first_in_view)
        });
        // Phoenix does not let us scroll its boxes, so the keyboard changes which rows are there.
        let shown = match first_in_view {
            Some(first) => first..(first + rows_in_view).min(self.options.len()),
            None => 0..self.options.len(),
        };
        let needs_scrolling = shown.len() as f32 * ROW_HEIGHT > rows_height;
        let rows = shown.map(|index| finish(index, self.row(index, highlighted == Some(index))));
        col()
            .with_id(id)
            .with_layer(PaintLayer::FloatingPopover)
            .blocks_clicks()
            .with_style(|s| {
                s.p(LIST_PADDING)
                    .radius(8.0)
                    .bg(ColorToken::SurfaceHigher.to_color_value())
                    .border(1.0, ColorToken::BorderSubtle.to_color_value())
                    .shadow_high()
            })
            .child(
                col()
                    .with_id(format!("{}-options", self.id))
                    .with_style(|s| {
                        let s = s.w_full().flex_shrink(0.0);
                        if needs_scrolling {
                            s.h(rows_height).scroll_y()
                        } else {
                            s
                        }
                    })
                    .children(rows.collect()),
            )
    }

    fn row(&self, index: usize, is_highlighted: bool) -> RetainedNode {
        let option = &self.options[index];
        let ring_px = if is_highlighted { 2.0 } else { 0.0 };
        let hovered = mana("background_mod_normal");
        let check = (self.selected == Some(index))
            .then(|| icon_svg("", "icons/CheckmarkSmallBold.svg", CHECK_SIZE, None));
        row()
            .with_id(option.id.as_str())
            .with_style(|s| {
                let s = s
                    .w_full()
                    .min_size(None, Some(ROW_HEIGHT))
                    .flex_shrink(0.0)
                    .align(AlignValue::Center)
                    .gap(4.0)
                    .pad(Edges {
                        top: 3.0 - ring_px,
                        right: 4.0 - ring_px,
                        bottom: 3.0 - ring_px,
                        left: 8.0 - ring_px,
                    })
                    .radius(4.0)
                    .fg(mana("input_text_default"))
                    .cursor_pointer();
                if is_highlighted {
                    s.bg(hovered)
                        .border(ring_px, ColorToken::BorderFocus.to_color_value())
                } else {
                    s.hover(UiStyle::default().bg(hovered))
                }
            })
            .child(
                fill_col().child(
                    inherited_text(option.label.as_str())
                        .with_style(|s| s.text_lg().font_weight(400).truncate()),
                ),
            )
            .child(
                row()
                    .with_style(|s| s.w(CHECK_SIZE).flex_shrink(0.0))
                    .child_opt(check),
            )
    }
}

/// Discord's ring around the element that the keyboard is on. It lies outside of the element,
/// which has a border and rounded corners of this size.
fn keyboard_ring(border_px: f32, radius: f32) -> RetainedNode {
    let outside = Some(-border_px - KEYBOARD_RING_PX);
    row().with_style(|s| {
        s.absolute(outside, outside, outside, outside)
            .radius(radius + KEYBOARD_RING_PX)
            .border(KEYBOARD_RING_PX, KEYBOARD_RING)
    })
}

/// A list that is still opening. It grows out of the edge that touches the field.
pub fn growing(list: RetainedNode, shown: f32, is_below_field: bool) -> RetainedNode {
    let scale = LIST_SCALE_FROM + (1.0 - LIST_SCALE_FROM) * shown;
    let taffy = &list.style.taffy;
    let (
        Some(
            [
                Some(LengthValue::Px(top)),
                _,
                _,
                Some(LengthValue::Px(left)),
            ],
        ),
        Some(width),
    ) = (taffy.inset, taffy.width)
    else {
        return list.with_style(|s| s.opacity(shown));
    };
    let (LengthValue::Px(width), Some(LengthValue::Px(height))) = (width, taffy.height) else {
        return list.with_style(|s| s.opacity(shown));
    };
    let top = if is_below_field {
        top
    } else {
        top + height * (1.0 - scale)
    };
    scaled(list, scale).with_style(|s| {
        s.absolute(
            Some(top),
            None,
            None,
            Some(left + width * (1.0 - scale) / 2.0),
        )
        .opacity(shown)
    })
}

fn scaled(mut node: RetainedNode, scale: f32) -> RetainedNode {
    let edges = |edges: Edges| Edges {
        top: edges.top * scale,
        right: edges.right * scale,
        bottom: edges.bottom * scale,
        left: edges.left * scale,
    };
    let taffy = &mut node.style.taffy;
    let sides = taffy.padding.iter_mut().flatten().flatten();
    let sizes = [
        &mut taffy.gap_x,
        &mut taffy.gap_y,
        &mut taffy.width,
        &mut taffy.height,
        &mut taffy.min_width,
        &mut taffy.min_height,
    ];
    for length in sizes.into_iter().flatten().chain(sides) {
        if let LengthValue::Px(px) = length {
            *px *= scale;
        }
    }
    let visual = &mut node.style.visual;
    visual.corner_radii = visual.corner_radii.map(edges);
    visual.font_size = visual.font_size.map(|px| px * scale);
    visual.line_height = visual.line_height.map(|px| px * scale);
    if let UiContent::Svg { size, .. } = &mut node.content {
        *size *= scale;
    }
    node.children = node
        .children
        .into_iter()
        .map(|child| scaled(child, scale))
        .collect();
    node
}

/// Call for every press, with the element it hit.
pub(crate) fn focus_pressed(hit: Option<&str>) {
    let changed = with_selects(|selects| {
        let old = selects.focus.as_ref().map(|focus| focus.id.as_str());
        let is_same = match (hit, old.and_then(|id| selects.drawn.get(id))) {
            (Some(hit), Some(select)) => {
                hit == select.id || select.options.iter().any(|option| option.id == hit)
            }
            _ => false,
        };
        if is_same {
            let focus = selects.focus.as_mut();
            return focus.is_some_and(|focus| std::mem::take(&mut focus.has_keyboard));
        }
        let had_focus = old.is_some();
        selects.focus = hit
            .filter(|hit| selects.drawn.contains_key(*hit))
            .map(|hit| Focus {
                id: hit.to_owned(),
                ..Default::default()
            });
        had_focus || selects.focus.is_some()
    });
    if changed {
        bump_selects_version();
        crate::animations::request_animation_frame_pace();
    }
}

/// Call before a click on the element does its work.
pub(crate) fn note_click(id: &str) {
    with_selects(|selects| {
        if let Some(select) = selects.drawn.get(id) {
            let is_open = select.is_open;
            selects.set_open(id, !is_open);
            bump_selects_version();
            return;
        }
        let picked_from = selects
            .drawn
            .values()
            .find(|select| select.is_open && select.options.iter().any(|option| option.id == id))
            .map(|select| select.id.clone());
        if let Some(field) = picked_from {
            selects.set_open(&field, false);
            bump_selects_version();
        }
    });
}

/// The pointer takes over again from the keyboard.
pub(crate) fn forget_highlight() {
    let had_highlight = with_selects(|selects| {
        let highlighted = selects.focus.as_mut().map(|focus| focus.highlighted.take());
        highlighted.flatten().is_some()
    });
    if had_highlight {
        bump_selects_version();
        crate::animations::request_animation_frame_pace();
    }
}

/// The wheel, while the keyboard decides which rows are there.
pub(crate) fn scroll_rows(wheel_delta: i16) -> bool {
    if !takes_keyboard() {
        return false;
    }
    let scrolled = with_selects(|selects| {
        let focus = selects.focus.as_mut()?;
        let select = selects
            .drawn
            .get(&focus.id)
            .filter(|select| select.is_open)?;
        let first = focus.first_in_view.as_mut()?;
        let delta = i32::from(wheel_delta);
        if focus.wheel.signum() != delta.signum() {
            focus.wheel = 0;
        }
        focus.wheel += delta;
        let rows = focus.wheel / WHEEL_DELTA as i32;
        focus.wheel %= WHEEL_DELTA as i32;
        if rows != 0 {
            let last_first = select.options.len().saturating_sub(focus.rows_in_view);
            *first = first.saturating_add_signed(-rows as isize).min(last_first);
            focus.highlighted = None;
        }
        Some(())
    });
    if scrolled.is_some() {
        bump_selects_version();
        crate::animations::request_animation_frame_pace();
    }
    scrolled.is_some()
}

pub(crate) fn forget_selects() {
    *SELECTS.lock() = None;
    bump_selects_version();
}

/// Only on Sunrise's page. A select that a plugin has put into the chat must not take away what
/// is typed into the message box.
pub(crate) fn takes_keyboard() -> bool {
    crate::settings_shell::is_sunrise_settings_page_active()
        && with_selects(|selects| selects.focus.as_ref().map(|focus| focus.id.clone()))
            .is_some_and(|id| {
                crate::prepaint::has_hitbox(&id) && !crate::interaction::is_disabled(&id)
            })
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Step {
    By(isize),
    First,
    Last,
}

/// Returns false for keys a select does not use.
pub(crate) fn handle_key_down(vk: u32) -> bool {
    match vk {
        0x26 => highlight(|_, from| from.step(Step::By(-1))),
        0x28 => highlight(|_, from| from.step(Step::By(1))),
        0x21 => highlight(|_, from| from.step(Step::By(-(ROWS_IN_VIEW as isize)))),
        0x22 => highlight(|_, from| from.step(Step::By(ROWS_IN_VIEW as isize))),
        0x24 => highlight(|_, from| from.step(Step::First)),
        0x23 => highlight(|_, from| from.step(Step::Last)),
        // Enter and Space
        0x0D | 0x20 => choose(),
        // Escape. If the list is closed, it closes what is around it.
        0x1B => close(),
        0x09 => {
            close();
            focus_pressed(None);
            false
        }
        _ => false,
    }
}

/// Typing goes to the first option that starts with what was typed.
pub(crate) fn handle_char(codepoint: u32) {
    let Some(typed) = char::from_u32(codepoint).filter(|ch| !ch.is_control()) else {
        return;
    };
    let typed_so_far = with_selects(|selects| {
        let focus = selects.focus.as_mut()?;
        if focus
            .typed_at
            .is_none_or(|at| at.elapsed() > TYPE_AHEAD_PAUSE)
        {
            focus.typed.clear();
        }
        focus.typed_at = Some(Instant::now());
        focus.typed.extend(typed.to_lowercase());
        Some(focus.typed.clone())
    });
    if let Some(prefix) = typed_so_far {
        highlight(|options, _| {
            options
                .iter()
                .position(|option| option.label.to_lowercase().starts_with(&prefix))
        });
    }
}

/// Where the keyboard is when it moves on.
#[derive(Clone, Copy)]
struct Position {
    highlighted: Option<usize>,
    selected: Option<usize>,
    is_open: bool,
    count: usize,
}

impl Position {
    fn step(self, step: Step) -> Option<usize> {
        let last = self.count.checked_sub(1)?;
        let from = self.highlighted.or(self.selected);
        Some(match (step, from) {
            (Step::First, _) => 0,
            (Step::Last, _) => last,
            // The first key opens the list where it is.
            (Step::By(_), from) if !self.is_open => from.unwrap_or(0),
            (Step::By(_), None) => 0,
            (Step::By(by), Some(from)) => from.saturating_add_signed(by).min(last),
        })
    }
}

fn highlight(find: impl FnOnce(&[SelectOption], Position) -> Option<usize>) -> bool {
    let opens = with_selects(|selects| {
        let focus = selects.focus.as_mut()?;
        let select = selects.drawn.get(&focus.id)?;
        let from = Position {
            highlighted: focus.highlighted,
            selected: select.selected,
            is_open: select.is_open,
            count: select.options.len(),
        };
        let next = find(&select.options, from)?;
        focus.has_keyboard = true;
        focus.highlighted = Some(next);
        focus.first_in_view.get_or_insert(0);
        let closed = (!select.is_open).then(|| select.id.clone());
        if let Some(id) = &closed {
            selects.set_open(id, true);
        }
        Some(closed)
    });
    if opens.is_some() {
        bump_selects_version();
    }
    match opens {
        Some(Some(id)) => {
            crate::prepaint::dispatch_native_hitbox_by_id(&id);
        }
        Some(None) => crate::animations::request_animation_frame_pace(),
        None => {}
    }
    true
}

/// Opens the list, or picks what is highlighted in it.
fn choose() -> bool {
    let target = with_selects(|selects| {
        let focus = selects.focus.as_mut()?;
        focus.has_keyboard = true;
        let (field, highlighted) = (focus.id.clone(), focus.highlighted);
        let select = selects.drawn.get_mut(&field)?;
        let was_open = select.is_open;
        let picked = highlighted.filter(|index| was_open && *index < select.options.len());
        let target = match picked {
            Some(index) => {
                select.selected = picked;
                select.options[index].id.clone()
            }
            None => field.clone(),
        };
        selects.set_open(&field, !was_open);
        Some(target)
    });
    if let Some(id) = target {
        bump_selects_version();
        crate::prepaint::dispatch_native_hitbox_by_id(&id);
    }
    true
}

fn close() -> bool {
    let open = with_selects(|selects| {
        let focus = selects.focus.as_mut()?;
        let select = selects.drawn.get(&focus.id)?;
        focus.has_keyboard |= focus.first_in_view.is_some();
        let open = select.is_open.then(|| select.id.clone())?;
        selects.set_open(&open, false);
        Some(open)
    });
    let Some(id) = open else {
        return false;
    };
    bump_selects_version();
    crate::prepaint::dispatch_native_hitbox_by_id(&id);
    true
}
