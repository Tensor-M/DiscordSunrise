use rustc_hash::FxHashMap;
use std::collections::BTreeMap;
use sunrise_abi::{
    ColorValue, Edges, EffectPatch, KeyframeDef, LengthValue, TaffyPatch, TransitionSpec,
    VisualStylePatch,
};

use crate::dcomp::ClipRectF;

pub const PHOENIX_TOOLBAR_SPRING_STIFFNESS: f32 = 800.0;
pub const PHOENIX_TOOLBAR_SPRING_DAMPING: f32 = 24.0;
pub const PHOENIX_TOOLBAR_SPRING_MASS: f32 = 1.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spring1D {
    pub value: f32,
    pub velocity: f32,
    pub target: f32,
    pub stiffness: f32,
    pub damping: f32,
    pub mass: f32,
}

impl Spring1D {
    pub const fn new(initial: f32, stiffness: f32, damping: f32, mass: f32) -> Self {
        Self {
            value: initial,
            velocity: 0.0,
            target: initial,
            stiffness,
            damping,
            mass,
        }
    }

    pub const fn phoenix_toolbar(initial: f32) -> Self {
        Self::new(
            initial,
            PHOENIX_TOOLBAR_SPRING_STIFFNESS,
            PHOENIX_TOOLBAR_SPRING_DAMPING,
            PHOENIX_TOOLBAR_SPRING_MASS,
        )
    }

    pub fn set_target(&mut self, target: f32) {
        self.target = target;
    }

    pub fn impulse(&mut self, value: f32, velocity: f32) {
        self.value = value;
        self.velocity = velocity;
    }

    pub fn is_settled(&self) -> bool {
        (self.value - self.target).abs() < 0.0025 && self.velocity.abs() < 0.015
    }

    pub fn step(&mut self, dt_secs: f32) -> bool {
        let clamped_dt = dt_secs.clamp(0.0, 0.05);
        if clamped_dt <= 0.0 {
            return !self.is_settled();
        }
        let substeps = 4usize;
        let sub_dt = clamped_dt / substeps as f32;
        let inv_mass = 1.0 / self.mass.max(0.01);
        for _ in 0..substeps {
            let force =
                -self.stiffness * (self.value - self.target) - self.damping * self.velocity;
            self.velocity += force * inv_mass * sub_dt;
            self.value += self.velocity * sub_dt;
        }
        if self.is_settled() {
            self.value = self.target;
            self.velocity = 0.0;
            false
        } else {
            true
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CubicBezier {
    pub x1: f32,
    pub y1: f32,
    pub x2: f32,
    pub y2: f32,
}

impl CubicBezier {
    pub const LINEAR: Self = Self {
        x1: 0.0,
        y1: 0.0,
        x2: 1.0,
        y2: 1.0,
    };
    pub const EASE: Self = Self {
        x1: 0.25,
        y1: 0.1,
        x2: 0.25,
        y2: 1.0,
    };
    pub const EASE_IN: Self = Self {
        x1: 0.42,
        y1: 0.0,
        x2: 1.0,
        y2: 1.0,
    };
    pub const EASE_OUT: Self = Self {
        x1: 0.0,
        y1: 0.0,
        x2: 0.58,
        y2: 1.0,
    };
    pub const EASE_IN_OUT: Self = Self {
        x1: 0.42,
        y1: 0.0,
        x2: 0.58,
        y2: 1.0,
    };

    pub fn parse(spec: &str) -> Self {
        let s = spec.trim().to_ascii_lowercase();
        match s.as_str() {
            "linear" => Self::LINEAR,
            "ease" => Self::EASE,
            "ease-in" => Self::EASE_IN,
            "ease-out" => Self::EASE_OUT,
            "ease-in-out" => Self::EASE_IN_OUT,
            _ => {
                if let Some(inner) = s
                    .strip_prefix("cubic-bezier(")
                    .and_then(|v| v.strip_suffix(')'))
                {
                    let nums: Vec<f32> = inner
                        .split(',')
                        .filter_map(|p| p.trim().parse::<f32>().ok())
                        .collect();
                    if nums.len() == 4 {
                        return Self {
                            x1: nums[0].clamp(0.0, 1.0),
                            y1: nums[1],
                            x2: nums[2].clamp(0.0, 1.0),
                            y2: nums[3],
                        };
                    }
                }
                Self::EASE
            }
        }
    }

    pub fn sample(self, x: f32) -> f32 {
        let x = x.clamp(0.0, 1.0);
        if x <= 0.0 {
            return 0.0;
        }
        if x >= 1.0 {
            return 1.0;
        }
        if (self.x1 - self.y1).abs() < 1e-5 && (self.x2 - self.y2).abs() < 1e-5 {
            return x;
        }
        let mut lo = 0.0f32;
        let mut hi = 1.0f32;
        let mut t = x;
        for _ in 0..12 {
            let cx = cubic_axis(t, self.x1, self.x2);
            if (cx - x).abs() < 1e-5 {
                break;
            }
            if cx < x {
                lo = t;
            } else {
                hi = t;
            }
            t = 0.5 * (lo + hi);
        }
        cubic_axis(t, self.y1, self.y2)
    }
}

fn cubic_axis(t: f32, p1: f32, p2: f32) -> f32 {
    let inv = 1.0 - t;
    3.0 * inv * inv * t * p1 + 3.0 * inv * t * t * p2 + t * t * t
}

#[derive(Debug, Clone)]
pub enum AnimatedPropertyValue {
    Scalar(f32),
    Rgba([u8; 4]),
}

#[derive(Debug, Clone)]
pub struct ActiveTransition {
    pub node_id: u64,
    pub property: String,
    pub from: AnimatedPropertyValue,
    pub to: AnimatedPropertyValue,
    pub start_ms: u64,
    pub delay_ms: f32,
    pub duration_ms: f32,
    pub timing: CubicBezier,
    pub bounds: ClipRectF,
}

#[derive(Debug, Clone)]
pub struct ActiveKeyframeAnim {
    pub node_id: u64,
    pub name: String,
    pub start_ms: u64,
    pub duration_ms: f32,
    pub iterations: f32,
    pub bounds: ClipRectF,
}

#[derive(Debug, Clone, Default)]
pub struct AnimatedNodeOverride {
    pub visual: VisualStylePatch,
    pub taffy: TaffyPatch,
    pub effect: EffectPatch,
}

#[derive(Debug, Clone, Default)]
pub struct AnimationTickOutput {
    pub has_active: bool,
    pub overrides: FxHashMap<u64, AnimatedNodeOverride>,
    pub dirty_rects: Vec<ClipRectF>,
}

#[derive(Debug, Default)]
pub struct AnimationClock {
    keyframes: BTreeMap<String, KeyframeDef>,
    transitions: Vec<ActiveTransition>,
    active_keyframes: FxHashMap<(u64, String), ActiveKeyframeAnim>,
}

impl AnimationClock {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_keyframes(&mut self, defs: BTreeMap<String, KeyframeDef>) {
        self.keyframes = defs;
    }

    pub fn start_transition(
        &mut self,
        node_id: u64,
        spec: &TransitionSpec,
        from: AnimatedPropertyValue,
        to: AnimatedPropertyValue,
        now_ms: u64,
        bounds: ClipRectF,
    ) {
        self.transitions
            .retain(|t| !(t.node_id == node_id && t.property == spec.property));
        self.transitions.push(ActiveTransition {
            node_id,
            property: spec.property.clone(),
            from,
            to,
            start_ms: now_ms,
            delay_ms: spec.delay_ms.max(0.0),
            duration_ms: spec.duration_ms.max(1.0),
            timing: CubicBezier::parse(&spec.timing_function),
            bounds,
        });
    }

    pub fn sync_keyframe_from_effect(
        &mut self,
        node_id: u64,
        effect: &EffectPatch,
        now_ms: u64,
        bounds: ClipRectF,
    ) {
        let Some(name) = &effect.animation_name else {
            return;
        };
        if !self.keyframes.contains_key(name) {
            return;
        }
        let key = (node_id, name.clone());
        let duration_ms = effect.animation_duration_ms.unwrap_or(1000.0).max(16.0);
        let iterations = effect.animation_iterations.unwrap_or(1.0).max(0.0);
        self.active_keyframes
            .entry(key)
            .and_modify(|existing| {
                existing.bounds = bounds;
                existing.duration_ms = duration_ms;
                existing.iterations = iterations;
            })
            .or_insert(ActiveKeyframeAnim {
                node_id,
                name: name.clone(),
                start_ms: now_ms,
                duration_ms,
                iterations,
                bounds,
            });
    }

    pub fn active_count(&self) -> usize {
        self.transitions.len() + self.active_keyframes.len()
    }

    pub fn tick(&mut self, now_ms: u64) -> AnimationTickOutput {
        let mut out = AnimationTickOutput::default();

        let mut remaining_transitions = Vec::with_capacity(self.transitions.len());
        for tr in self.transitions.drain(..) {
            let elapsed = now_ms.saturating_sub(tr.start_ms) as f32;
            let raw_t = if elapsed <= tr.delay_ms {
                0.0
            } else {
                ((elapsed - tr.delay_ms) / tr.duration_ms).clamp(0.0, 1.0)
            };
            let eased = tr.timing.sample(raw_t);
            let entry = out.overrides.entry(tr.node_id).or_default();
            apply_transition_value(entry, &tr.property, &tr.from, &tr.to, eased);
            if !tr.bounds.is_empty() {
                out.dirty_rects.push(tr.bounds);
            }
            if raw_t < 1.0 {
                remaining_transitions.push(tr);
            }
        }
        self.transitions = remaining_transitions;

        let mut finished_keys = Vec::new();
        for (key, anim) in &self.active_keyframes {
            let Some(def) = self.keyframes.get(&anim.name) else {
                finished_keys.push(key.clone());
                continue;
            };
            if def.stops.is_empty() {
                finished_keys.push(key.clone());
                continue;
            }
            let elapsed = now_ms.saturating_sub(anim.start_ms) as f32;
            let cycles = elapsed / anim.duration_ms;
            let done = anim.iterations.is_finite()
                && anim.iterations < f32::MAX * 0.5
                && cycles >= anim.iterations;
            let phase = if done {
                1.0
            } else {
                (cycles.fract() + 1.0).fract()
            };

            let entry = out.overrides.entry(anim.node_id).or_default();
            sample_keyframe_def(def, phase, entry);
            if !anim.bounds.is_empty() {
                out.dirty_rects.push(anim.bounds);
            }
            if done {
                finished_keys.push(key.clone());
            }
        }
        for key in finished_keys {
            self.active_keyframes.remove(&key);
        }

        out.has_active = !self.transitions.is_empty()
            || !self.active_keyframes.is_empty()
            || !out.overrides.is_empty();
        out
    }
}

fn lerp_f32(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn lerp_rgba(a: [u8; 4], b: [u8; 4], t: f32) -> [u8; 4] {
    [
        lerp_f32(a[0] as f32, b[0] as f32, t).round().clamp(0.0, 255.0) as u8,
        lerp_f32(a[1] as f32, b[1] as f32, t).round().clamp(0.0, 255.0) as u8,
        lerp_f32(a[2] as f32, b[2] as f32, t).round().clamp(0.0, 255.0) as u8,
        lerp_f32(a[3] as f32, b[3] as f32, t).round().clamp(0.0, 255.0) as u8,
    ]
}

fn apply_transition_value(
    out: &mut AnimatedNodeOverride,
    property: &str,
    from: &AnimatedPropertyValue,
    to: &AnimatedPropertyValue,
    t: f32,
) {
    match (from, to) {
        (AnimatedPropertyValue::Scalar(a), AnimatedPropertyValue::Scalar(b)) => {
            let val = lerp_f32(*a, *b, t);
            match property {
                "opacity" => out.visual.opacity = Some(val.clamp(0.0, 1.0)),
                "width" => out.taffy.width = Some(LengthValue::Px(val)),
                "height" => out.taffy.height = Some(LengthValue::Px(val)),
                "border-radius" => out.visual.corner_radii = Some(Edges::all(val.max(0.0))),
                "backdrop-filter" | "blur" => out.effect.backdrop_blur_px = Some(val.max(0.0)),
                _ => {}
            }
        }
        (AnimatedPropertyValue::Rgba(a), AnimatedPropertyValue::Rgba(b)) => {
            let rgba = lerp_rgba(*a, *b, t);
            let color = ColorValue::Rgba(rgba[0], rgba[1], rgba[2], rgba[3]);
            match property {
                "background" | "background-color" => out.visual.background = Some(color),
                "color" => out.visual.text_color = Some(color),
                "border-color" => out.visual.border_color = Some(color),
                _ => {}
            }
        }
        _ => {}
    }
}

fn sample_keyframe_def(def: &KeyframeDef, phase: f32, out: &mut AnimatedNodeOverride) {
    let mut stops = def.stops.clone();
    stops.sort_by(|a, b| a.offset.total_cmp(&b.offset));
    if stops.len() == 1 {
        apply_visual_patch(&mut out.visual, &stops[0].visual);
        return;
    }
    let mut lo = &stops[0];
    let mut hi = &stops[stops.len() - 1];
    for pair in stops.windows(2) {
        if phase >= pair[0].offset && phase <= pair[1].offset {
            lo = &pair[0];
            hi = &pair[1];
            break;
        }
    }
    let span = (hi.offset - lo.offset).max(1e-5);
    let local_t = ((phase - lo.offset) / span).clamp(0.0, 1.0);

    if let (Some(a), Some(b)) = (lo.visual.opacity, hi.visual.opacity) {
        out.visual.opacity = Some(lerp_f32(a, b, local_t).clamp(0.0, 1.0));
    } else if let Some(a) = lo.visual.opacity {
        out.visual.opacity = Some(a);
    }

    if let (Some(ColorValue::Rgba(r1, g1, b1, a1)), Some(ColorValue::Rgba(r2, g2, b2, a2))) =
        (&lo.visual.background, &hi.visual.background)
    {
        let c = lerp_rgba([*r1, *g1, *b1, *a1], [*r2, *g2, *b2, *a2], local_t);
        out.visual.background = Some(ColorValue::Rgba(c[0], c[1], c[2], c[3]));
    }

    if let (Some(LengthValue::Px(w1)), Some(LengthValue::Px(w2))) = (lo.taffy.width, hi.taffy.width)
    {
        out.taffy.width = Some(LengthValue::Px(lerp_f32(w1, w2, local_t)));
    }
    if let (Some(LengthValue::Px(h1)), Some(LengthValue::Px(h2))) =
        (lo.taffy.height, hi.taffy.height)
    {
        out.taffy.height = Some(LengthValue::Px(lerp_f32(h1, h2, local_t)));
    }
}

fn apply_visual_patch(dst: &mut VisualStylePatch, src: &VisualStylePatch) {
    if src.opacity.is_some() {
        dst.opacity = src.opacity;
    }
    if src.background.is_some() {
        dst.background = src.background.clone();
    }
    if src.text_color.is_some() {
        dst.text_color = src.text_color.clone();
    }
    if src.corner_radii.is_some() {
        dst.corner_radii = src.corner_radii;
    }
}
