use parking_lot::Mutex;
use rustc_hash::FxHashMap;
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use sunrise_abi::{
    ColorValue, Edges, EffectPatch, KeyframeDef, LengthValue, MotionPreset, TaffyPatch,
    TransitionSpec, VisualStylePatch,
};

use crate::dcomp::ClipRectF;

pub const PHOENIX_TOOLBAR_SPRING_STIFFNESS: f32 = 800.0;
pub const PHOENIX_TOOLBAR_SPRING_DAMPING: f32 = 24.0;
pub const PHOENIX_TOOLBAR_SPRING_MASS: f32 = 1.0;

pub const PHOENIX_RAIL_SPRING_STIFFNESS: f32 = 700.0;
pub const PHOENIX_RAIL_SPRING_DAMPING: f32 = 26.0;
pub const PHOENIX_POPOUT_SPRING_STIFFNESS: f32 = 900.0;
pub const PHOENIX_POPOUT_SPRING_DAMPING: f32 = 45.0;

const FIXED_SUBSTEP_SECS: f32 = 0.001;
const MAX_FRAME_STEP_SECS: f32 = 0.05;
/// Surfaces that disappear without a final render leave their settled channels behind.
const MAX_IDLE_CHANNELS: usize = 2048;
const CARD_INSTALL_MIN_DURATION_SECS: f32 = 0.28;
const CARD_INSTALL_TIMEOUT_SECS: f32 = 45.0;

static MOTION_ENGINE: OnceLock<Mutex<MotionTrackEngine>> = OnceLock::new();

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

    pub const fn phoenix_rail(initial: f32) -> Self {
        Self::new(
            initial,
            PHOENIX_RAIL_SPRING_STIFFNESS,
            PHOENIX_RAIL_SPRING_DAMPING,
            1.0,
        )
    }

    pub const fn phoenix_popout(initial: f32) -> Self {
        Self::new(
            initial,
            PHOENIX_POPOUT_SPRING_STIFFNESS,
            PHOENIX_POPOUT_SPRING_DAMPING,
            1.0,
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
        (self.value - self.target).abs() < 0.001 && self.velocity.abs() < 0.01
    }

    pub fn step_respecting_motion(&mut self, dt_secs: f32, reduced_motion: bool) -> bool {
        if reduced_motion {
            self.value = self.target;
            self.velocity = 0.0;
            return false;
        }
        self.step(dt_secs)
    }

    pub fn step(&mut self, dt_secs: f32) -> bool {
        let mut remaining = dt_secs.clamp(0.0, 0.1);
        if remaining <= 0.0 {
            return !self.is_settled();
        }
        let inv_mass = 1.0 / self.mass.max(0.01);
        let full_steps = ((remaining / FIXED_SUBSTEP_SECS).floor() as usize).min(100);
        for _ in 0..full_steps {
            let force = -self.stiffness * (self.value - self.target) - self.damping * self.velocity;
            self.velocity += force * inv_mass * FIXED_SUBSTEP_SECS;
            self.value += self.velocity * FIXED_SUBSTEP_SECS;
            remaining -= FIXED_SUBSTEP_SECS;
        }
        if remaining > 1e-6 {
            let force = -self.stiffness * (self.value - self.target) - self.damping * self.velocity;
            self.velocity += force * inv_mass * remaining;
            self.value += self.velocity * remaining;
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
    pub const CHECKBOX_IN: Self = Self {
        x1: 0.65,
        y1: 0.0,
        x2: 0.83,
        y2: 0.83,
    };
    pub const CHECKBOX_OUT: Self = Self {
        x1: 0.65,
        y1: 0.0,
        x2: 0.83,
        y2: 0.84,
    };
    pub const OVERLAY_EXPO_OUT: Self = Self {
        x1: 0.16,
        y1: 1.0,
        x2: 0.3,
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
        let mut t = x;
        for _ in 0..8 {
            let cx = cubic_axis(t, self.x1, self.x2) - x;
            if cx.abs() < 1e-6 {
                return cubic_axis(t, self.y1, self.y2);
            }
            let d = cubic_deriv(t, self.x1, self.x2);
            if d.abs() < 1e-6 {
                break;
            }
            t = (t - cx / d).clamp(0.0, 1.0);
        }
        let mut lo = 0.0f32;
        let mut hi = 1.0f32;
        t = x;
        for _ in 0..16 {
            let cx = cubic_axis(t, self.x1, self.x2);
            if (cx - x).abs() < 1e-6 {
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

fn cubic_deriv(t: f32, p1: f32, p2: f32) -> f32 {
    let inv = 1.0 - t;
    3.0 * inv * inv * p1 + 6.0 * inv * t * (p2 - p1) + 3.0 * t * t * (1.0 - p2)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MotionCurve {
    Linear,
    Ease,
    EaseIn,
    EaseOut,
    EaseInOut,
    Bezier(CubicBezier),
    Keyframes(&'static [(f32, f32)]),
    QuadOut,
    /// Starts at rest, with a mass of 1.
    Spring {
        stiffness: f32,
        damping: f32,
        seconds: f32,
    },
}

impl MotionCurve {
    pub fn sample(self, x: f32) -> f32 {
        let t = x.clamp(0.0, 1.0);
        match self {
            Self::Linear => t,
            Self::Ease => CubicBezier::EASE.sample(t),
            Self::EaseIn => CubicBezier::EASE_IN.sample(t),
            Self::EaseOut => CubicBezier::EASE_OUT.sample(t),
            Self::EaseInOut => CubicBezier::EASE_IN_OUT.sample(t),
            Self::Bezier(b) => b.sample(t),
            Self::Keyframes(stops) => sample_piecewise_stops(stops, t),
            Self::QuadOut => 1.0 - (1.0 - t) * (1.0 - t),
            Self::Spring { stiffness, damping, seconds } => {
                sample_spring(stiffness, damping, t * seconds)
            }
        }
    }
}

fn sample_spring(stiffness: f32, damping: f32, secs: f32) -> f32 {
    let half = damping / 2.0;
    let inside = half * half - stiffness;
    let left = if inside < 0.0 {
        let speed = (-inside).sqrt();
        let turn = speed * secs;
        (-half * secs).exp() * (turn.cos() + half / speed * turn.sin())
    } else {
        let speed = inside.sqrt().max(1e-3);
        let (slow, fast) = (half - speed, half + speed);
        (fast * (-slow * secs).exp() - slow * (-fast * secs).exp()) / (fast - slow)
    };
    1.0 - left
}

fn sample_piecewise_stops(stops: &[(f32, f32)], t: f32) -> f32 {
    if stops.is_empty() {
        return t;
    }
    if t <= stops[0].0 {
        return stops[0].1;
    }
    for pair in stops.windows(2) {
        if t <= pair[1].0 {
            let span = (pair[1].0 - pair[0].0).max(1e-6);
            let u = ((t - pair[0].0) / span).clamp(0.0, 1.0);
            return pair[0].1 + (pair[1].1 - pair[0].1) * u;
        }
    }
    stops[stops.len() - 1].1
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PhoenixTimingSpec {
    pub enter_ms: f32,
    pub exit_ms: f32,
    pub enter_curve: MotionCurve,
    pub exit_curve: MotionCurve,
}

impl PhoenixTimingSpec {
    pub const fn both_ways(ms: f32, curve: MotionCurve) -> Self {
        Self {
            enter_ms: ms,
            exit_ms: ms,
            enter_curve: curve,
            exit_curve: curve,
        }
    }
}

/// Discord's own dialogs.
pub const DIALOG_TIMING: PhoenixTimingSpec = PhoenixTimingSpec {
    enter_ms: 300.0,
    exit_ms: 250.0,
    enter_curve: MotionCurve::Spring { stiffness: 1000.0, damping: 48.0, seconds: 0.3 },
    exit_curve: MotionCurve::Spring { stiffness: 1200.0, damping: 80.0, seconds: 0.25 },
};

/// Mana buttons, rows and icon buttons: colours ease in on hover or press and drop out fast.
pub const HOVER_TIMING: PhoenixTimingSpec = PhoenixTimingSpec {
    enter_ms: 150.0,
    exit_ms: 50.0,
    enter_curve: MotionCurve::EaseOut,
    exit_curve: MotionCurve::EaseIn,
};

/// Input and select borders.
pub const FOCUS_TIMING: PhoenixTimingSpec = PhoenixTimingSpec::both_ways(100.0, MotionCurve::Ease);

/// The switch travels linearly; its thumb keyframes carry the easing.
pub const SWITCH_TIMING: PhoenixTimingSpec =
    PhoenixTimingSpec::both_ways(300.0, MotionCurve::Linear);

/// Mana's floating layer in "slide" mode, used for pages and modals.
pub const LAYER_SLIDE_TIMING: PhoenixTimingSpec =
    PhoenixTimingSpec::both_ways(200.0, MotionCurve::EaseOut);

/// Select lists and menus.
pub const MENU_TIMING: PhoenixTimingSpec = PhoenixTimingSpec::both_ways(100.0, MotionCurve::Ease);

pub const SWING_TIMING: PhoenixTimingSpec = PhoenixTimingSpec::both_ways(720.0, MotionCurve::Linear);
const SWING: MotionCurve = MotionCurve::Keyframes(&[
    (0.0, 0.0),
    (0.07, 3.6),
    (0.28, 5.0),
    (0.37, 4.4),
    (0.46, 0.0),
    (0.53, -3.1),
    (0.63, -4.2),
    (0.72, -4.8),
    (0.86, -1.5),
    (1.0, 0.0),
]);

pub fn swing_angle_deg(progress: f32) -> f32 {
    SWING.sample(progress)
}

pub fn preset_timing(preset: &MotionPreset) -> PhoenixTimingSpec {
    match preset {
        MotionPreset::Switch => SWITCH_TIMING,
        MotionPreset::Checkbox => PhoenixTimingSpec {
            enter_ms: 300.0,
            exit_ms: 120.0,
            enter_curve: MotionCurve::Bezier(CubicBezier::CHECKBOX_IN),
            exit_curve: MotionCurve::Bezier(CubicBezier::CHECKBOX_OUT),
        },
        MotionPreset::Radio => PhoenixTimingSpec {
            enter_ms: 333.0,
            exit_ms: 250.0,
            enter_curve: MotionCurve::EaseOut,
            exit_curve: MotionCurve::EaseOut,
        },
        MotionPreset::Snappy => HOVER_TIMING,
        MotionPreset::Popout => PhoenixTimingSpec {
            enter_ms: 120.0,
            exit_ms: 200.0,
            enter_curve: MotionCurve::EaseOut,
            exit_curve: MotionCurve::EaseOut,
        },
        MotionPreset::Tab | MotionPreset::Modal => LAYER_SLIDE_TIMING,
        MotionPreset::Overlay | MotionPreset::Drawer => PhoenixTimingSpec {
            enter_ms: 260.0,
            exit_ms: 220.0,
            enter_curve: MotionCurve::Bezier(CubicBezier::OVERLAY_EXPO_OUT),
            exit_curve: MotionCurve::EaseOut,
        },
        MotionPreset::Spinner => PhoenixTimingSpec::both_ways(1400.0, MotionCurve::Linear),
        MotionPreset::CustomSpring { .. } => {
            PhoenixTimingSpec::both_ways(220.0, MotionCurve::EaseOut)
        }
        MotionPreset::CustomBezier {
            p1x,
            p1y,
            p2x,
            p2y,
            duration_ms,
        } => PhoenixTimingSpec::both_ways(
            (*duration_ms as f32).max(16.0),
            MotionCurve::Bezier(CubicBezier {
                x1: p1x.clamp(0.0, 1.0),
                y1: *p1y,
                x2: p2x.clamp(0.0, 1.0),
                y2: *p2y,
            }),
        ),
    }
}

#[derive(Debug, Clone, Copy)]
pub struct CurveTrack {
    pub value: f32,
    pub from: f32,
    pub target: f32,
    pub elapsed_ms: f32,
    pub duration_ms: f32,
    pub curve: MotionCurve,
    pub settled: bool,
}

impl CurveTrack {
    pub fn new(initial: f32) -> Self {
        Self {
            value: initial,
            from: initial,
            target: initial,
            elapsed_ms: 0.0,
            duration_ms: 0.0,
            curve: MotionCurve::EaseOut,
            settled: true,
        }
    }

    pub fn set_target(
        &mut self,
        target: f32,
        duration_ms: f32,
        curve: MotionCurve,
        reduced_motion: bool,
    ) {
        if (self.target - target).abs() <= 1e-4 {
            return;
        }
        if reduced_motion || duration_ms <= 1.0 {
            *self = Self::new(target);
            return;
        }
        self.from = self.value;
        self.target = target;
        self.elapsed_ms = 0.0;
        self.duration_ms = duration_ms;
        self.curve = curve;
        self.settled = false;
    }

    pub fn step(&mut self, dt_ms: f32, reduced_motion: bool) -> bool {
        if self.settled {
            return false;
        }
        if reduced_motion || self.duration_ms <= 1.0 {
            *self = Self::new(self.target);
            return false;
        }
        self.elapsed_ms = (self.elapsed_ms + dt_ms.max(0.0)).min(self.duration_ms);
        let raw = (self.elapsed_ms / self.duration_ms).clamp(0.0, 1.0);
        if raw >= 1.0 {
            self.value = self.target;
            self.settled = true;
            return false;
        }
        self.value = self.from + (self.target - self.from) * self.curve.sample(raw);
        true
    }
}

#[derive(Debug, Clone, Copy)]
pub struct CardInstallProgress {
    pub elapsed: f32,
    pub total_elapsed: f32,
    pub duration: f32,
    pub completed_in_snapshot: bool,
}

impl CardInstallProgress {
    pub fn progress(&self) -> f32 {
        if self.duration <= 0.0 {
            return if self.completed_in_snapshot { 1.0 } else { 0.85 };
        }
        let u = (self.elapsed / self.duration).clamp(0.0, 1.0);
        let eased = 1.0 - (1.0 - u).powi(3);
        if self.completed_in_snapshot {
            eased
        } else {
            (eased * 0.85).min(0.85)
        }
    }

    pub fn is_done(&self) -> bool {
        (self.completed_in_snapshot && self.elapsed >= self.duration)
            || (!self.completed_in_snapshot && self.total_elapsed >= CARD_INSTALL_TIMEOUT_SECS)
    }
}

#[derive(Debug)]
struct MotionChannel {
    track: CurveTrack,
    surface: String,
    last_pass: u64,
}

#[derive(Debug)]
struct RenderPassState {
    surface: String,
    id: u64,
    reduced: bool,
    live: bool,
    wake: Option<Duration>,
}

/// Animation state for everything Sunrise renders into Phoenix.
///
/// Rendering drives it: a pass over a surface advances the clock, elements sample their channels
/// by key, and if any sampled channel is still moving the pass asks for one more frame. Nothing
/// ticks in the background, so an animation can neither stall nor run twice as fast.
///
/// A channel exists while its element is rendered. When a pass finishes, channels the surface no
/// longer sampled are dropped, so an element that comes back later starts fresh.
#[derive(Debug, Default)]
pub struct MotionTrackEngine {
    channels: FxHashMap<String, MotionChannel>,
    installs: FxHashMap<String, CardInstallProgress>,
    passes: Vec<RenderPassState>,
    pass_counter: u64,
    last_step: Option<Instant>,
    loop_epoch: Option<Instant>,
}

impl MotionTrackEngine {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn begin_pass(&mut self, surface: &str) {
        self.step_now();
        self.pass_counter += 1;
        self.passes.push(RenderPassState {
            surface: surface.to_owned(),
            id: self.pass_counter,
            reduced: crate::theme_tokens::is_reduced_motion_enabled(),
            live: false,
            wake: None,
        });
    }

    /// Returns true if something the pass sampled is still moving. An aborted pass keeps every
    /// channel, because it may not have reached all of them.
    pub fn end_pass(&mut self, completed: bool) -> bool {
        let Some(pass) = self.passes.pop() else {
            return false;
        };
        if completed {
            self.channels
                .retain(|_, c| c.surface != pass.surface || c.last_pass == pass.id);
            if self.channels.len() > MAX_IDLE_CHANNELS {
                self.channels
                    .retain(|_, c| c.last_pass == pass.id || !c.track.settled);
            }
        }
        pass.live
    }

    fn sample(
        &mut self,
        key: &str,
        target: f32,
        value_on_mount: f32,
        timing: PhoenixTimingSpec,
    ) -> f32 {
        let (surface, pass_id, reduced) = match self.passes.last() {
            Some(p) => (p.surface.as_str(), p.id, p.reduced),
            None => ("", 0, crate::theme_tokens::is_reduced_motion_enabled()),
        };
        let channel = match self.channels.get_mut(key) {
            Some(c) => c,
            None => self
                .channels
                .entry(key.to_owned())
                .or_insert_with(|| MotionChannel {
                    track: CurveTrack::new(if reduced { target } else { value_on_mount }),
                    surface: surface.to_owned(),
                    last_pass: pass_id,
                }),
        };
        if channel.surface != surface {
            channel.surface = surface.to_owned();
        }
        channel.last_pass = pass_id;
        let (ms, curve) = if target >= channel.track.target {
            (timing.enter_ms, timing.enter_curve)
        } else {
            (timing.exit_ms, timing.exit_curve)
        };
        channel.track.set_target(target, ms, curve, reduced);
        let value = channel.track.value;
        if !channel.track.settled {
            self.mark_live();
        }
        value
    }

    /// Asks for another frame although nothing is moving, because the look changes by itself.
    pub(crate) fn keep_rendering(&mut self) {
        self.mark_live();
    }

    fn mark_live(&mut self) {
        if let Some(pass) = self.passes.last_mut() {
            pass.live = true;
        }
        self.last_step.get_or_insert_with(Instant::now);
    }

    pub(crate) fn wake_after(&mut self, delay: Duration) {
        if let Some(pass) = self.passes.last_mut() {
            pass.wake = Some(pass.wake.map_or(delay, |wake| wake.min(delay)));
        }
    }

    pub(crate) fn next_wake(&self) -> Option<Duration> {
        self.passes.last()?.wake
    }

    /// Follows `target`. An element that was just mounted starts on its target.
    pub fn drive(&mut self, key: &str, target: f32, timing: PhoenixTimingSpec) -> f32 {
        self.sample(key, target, target, timing)
    }

    /// Follows `target`, but an element that was just mounted starts at 0.
    pub fn open(&mut self, key: &str, target: f32, timing: PhoenixTimingSpec) -> f32 {
        self.sample(key, target, 0.0, timing)
    }

    /// Runs from 0 to 1 when the element is mounted.
    pub fn enter(&mut self, key: &str, timing: PhoenixTimingSpec) -> f32 {
        self.sample(key, 1.0, 0.0, timing)
    }

    pub fn drive_preset(&mut self, key: &str, preset: &MotionPreset, active: bool) -> f32 {
        self.drive(key, if active { 1.0 } else { 0.0 }, preset_timing(preset))
    }

    pub fn start_install(&mut self, plugin_id: &str) {
        self.installs.insert(
            plugin_id.to_owned(),
            CardInstallProgress {
                elapsed: 0.0,
                total_elapsed: 0.0,
                duration: CARD_INSTALL_MIN_DURATION_SECS,
                completed_in_snapshot: false,
            },
        );
        self.last_step.get_or_insert_with(Instant::now);
    }

    pub fn mark_install_completed(&mut self, plugin_id: &str) {
        if let Some(anim) = self.installs.get_mut(plugin_id) {
            anim.completed_in_snapshot = true;
            self.last_step.get_or_insert_with(Instant::now);
        }
    }

    pub fn cancel_install(&mut self, plugin_id: &str) {
        self.installs.remove(plugin_id);
    }

    pub fn install_progress(&mut self, plugin_id: &str) -> Option<f32> {
        let progress = self.installs.get(plugin_id)?.progress();
        self.mark_live();
        Some(progress)
    }

    pub fn loop_phase(&mut self, period_ms: f32) -> f32 {
        self.mark_live();
        let now = Instant::now();
        let origin = *self.loop_epoch.get_or_insert(now);
        let elapsed_ms = now.duration_since(origin).as_secs_f32() * 1000.0;
        (elapsed_ms / period_ms.max(16.0)).fract()
    }

    pub fn has_active_tracks(&self) -> bool {
        self.channels.values().any(|c| !c.track.settled) || !self.installs.is_empty()
    }

    pub fn step_dt(&mut self, dt_secs: f32) -> bool {
        let track_dt_ms = dt_secs.clamp(0.0, MAX_FRAME_STEP_SECS) * 1000.0;
        let reduced = match self.passes.last() {
            Some(p) => p.reduced,
            None => {
                self.has_active_tracks() && crate::theme_tokens::is_reduced_motion_enabled()
            }
        };
        let mut active = false;
        for channel in self.channels.values_mut() {
            active |= channel.track.step(track_dt_ms, reduced);
        }
        self.installs.retain(|_, anim| {
            anim.total_elapsed += dt_secs.max(0.0);
            anim.elapsed = (anim.elapsed + dt_secs.max(0.0)).min(anim.duration);
            !anim.is_done()
        });
        active |= !self.installs.is_empty();
        if !active {
            self.last_step = None;
        }
        active
    }

    pub fn step_now(&mut self) -> bool {
        let now = Instant::now();
        match self.last_step.replace(now) {
            Some(prev) => self.step_dt(now.duration_since(prev).as_secs_f32()),
            None => self.step_dt(0.0),
        }
    }

    pub fn forget_surface(&mut self, surface: &str) {
        self.channels.retain(|_, c| c.surface != surface);
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

pub fn global_motion_engine() -> &'static Mutex<MotionTrackEngine> {
    MOTION_ENGINE.get_or_init(|| Mutex::new(MotionTrackEngine::new()))
}

/// One render of a Sunrise surface. Dropping it closes the pass and, if anything is still
/// moving, asks Phoenix to render the same view again on the next frame.
pub struct MotionPass {
    window: *mut c_void,
    completed: bool,
}

impl MotionPass {
    pub fn begin(surface: &str, window: *mut c_void) -> Self {
        global_motion_engine().lock().begin_pass(surface);
        Self {
            window,
            completed: false,
        }
    }

    pub fn complete(mut self) {
        self.completed = true;
    }
}

impl Drop for MotionPass {
    fn drop(&mut self) {
        let (still_moving, wake) = {
            let mut engine = global_motion_engine().lock();
            let wake = engine.next_wake();
            (engine.end_pass(self.completed), wake)
        };
        if still_moving {
            if !crate::redraw::request_next_frame(self.window) {
                crate::wndproc::request_chatbar_anim_timer_start();
            }
        } else if let Some(delay) = wake {
            crate::redraw::request_frame_after(self.window, delay);
        }
    }
}

/// Re-renders the views Sunrise draws into after input changed something on them.
pub fn request_animation_frame_pace() {
    if crate::redraw::redraw_sunrise_views() {
        return;
    }
    if let Some(seams) = crate::seams::global_seam_coordinator() {
        let hwnd = crate::wndproc::subclassed_hwnd();
        seams.invalidation.invalidate_all_three_layers(&[], &[], hwnd, None);
    }
    crate::wndproc::request_chatbar_anim_timer_start();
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
        let reduced = crate::theme_tokens::is_reduced_motion_enabled();

        let mut remaining_transitions = Vec::with_capacity(self.transitions.len());
        for tr in self.transitions.drain(..) {
            let raw_t = if reduced {
                1.0
            } else {
                let elapsed = now_ms.saturating_sub(tr.start_ms) as f32;
                if elapsed <= tr.delay_ms {
                    0.0
                } else {
                    ((elapsed - tr.delay_ms) / tr.duration_ms).clamp(0.0, 1.0)
                }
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
            let done = reduced
                || (anim.iterations.is_finite()
                    && anim.iterations < f32::MAX * 0.5
                    && cycles >= anim.iterations);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dialogs_move_on_discords_springs() {
        for (curve, ms) in [
            (DIALOG_TIMING.enter_curve, DIALOG_TIMING.enter_ms),
            (DIALOG_TIMING.exit_curve, DIALOG_TIMING.exit_ms),
        ] {
            let MotionCurve::Spring { stiffness, damping, seconds } = curve else {
                panic!("not a spring");
            };
            assert!((seconds * 1000.0 - ms).abs() < 0.01);
            let mut spring = Spring1D::new(0.0, stiffness, damping, 1.0);
            spring.set_target(1.0);
            for step in 1..=20 {
                spring.step(seconds / 20.0);
                let shown = curve.sample(step as f32 / 20.0);
                assert!((spring.value - shown).abs() < 0.02, "{} {shown}", spring.value);
            }
            assert!((curve.sample(1.0) - 1.0).abs() < 0.02);
        }
    }

    #[test]
    fn what_was_just_opened_starts_hidden() {
        crate::theme_tokens::set_reduced_motion_override_for_tests(Some(false));
        let mut engine = MotionTrackEngine::new();
        assert!(engine.open("dialog", 1.0, DIALOG_TIMING) < 0.01);
        engine.step_dt(0.1);
        let shown = engine.open("dialog", 1.0, DIALOG_TIMING);
        assert!(shown > 0.5, "{shown}");
    }
}
