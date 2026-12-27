//! Pointer tracking primitives: One-Euro smoothing, deadband, fixation/saccade
//! analysis, saccade hold-to-glide policy, post-blink reacquire, and physical
//! mouse preemption. Mirrors `docs/06-interaction-and-cursor.md` §3 and §6.

use crate::session::SessionEpoch;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

/// A point in logical desktop pixels (or any cartesian space).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

impl Point {
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }

    pub fn distance(self, other: Self) -> f32 {
        let dx = self.x - other.x;
        let dy = self.y - other.y;
        (dx * dx + dy * dy).sqrt()
    }

    pub fn lerp(self, other: Self, t: f32) -> Self {
        let t = t.clamp(0.0, 1.0);
        Self::new(self.x + (other.x - self.x) * t, self.y + (other.y - self.y) * t)
    }

    pub fn is_finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite()
    }
}

/// Logical rectangle of a display in the virtual desktop.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct DisplayRect {
    pub id: u32,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl DisplayRect {
    /// Half-open containment: `[x, x + w) x [y, y + h)`, matching `clamp`.
    pub fn contains(&self, point: Point) -> bool {
        point.x >= self.x
            && point.x < self.x + self.w
            && point.y >= self.y
            && point.y < self.y + self.h
    }

    /// Clamps a point into the display rectangle (inclusive bounds minus 1 px).
    pub fn clamp(&self, point: Point) -> Point {
        let max_x = (self.x + self.w - 1.0).max(self.x);
        let max_y = (self.y + self.h - 1.0).max(self.y);
        Point::new(point.x.clamp(self.x, max_x), point.y.clamp(self.y, max_y))
    }
}

/// Cursor smoothing algorithm selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SmoothingKind {
    OneEuro,
    /// Reserved; currently behaves like `OneEuro` until a Kalman implementation lands.
    Kalman,
    None,
}

/// What to do when the physical mouse is moved during a gaze session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MouseOverridePolicy {
    Suspend,
    Disarm,
    Ignore,
}

/// Where the pointer target came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PointerSource {
    Gaze,
    MouseOverride,
}

/// Outcome of a physical mouse movement event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MousePreemption {
    Ignore,
    Suspend,
    Disarm,
}

/// One-Euro filter tuning (docs/06 §3.3).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct OneEuroParams {
    pub min_cutoff_hz: f32,
    pub beta: f32,
    pub d_cutoff_hz: f32,
}

impl Default for OneEuroParams {
    fn default() -> Self {
        Self { min_cutoff_hz: 1.0, beta: 0.01, d_cutoff_hz: 1.0 }
    }
}

/// All tracker parameters with documented defaults.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrackerConfig {
    pub smoothing: SmoothingKind,
    pub one_euro: OneEuroParams,
    pub deadband_deg: f32,
    pub pixels_per_degree: f32,
    pub saccade_velocity_deg_s: f32,
    pub saccade_min_disp_deg: f32,
    pub fixation_dispersion_deg: f32,
    pub fixation_min_ms: u32,
    pub glide_ms: u32,
    pub post_blink_reacquire_ms: u32,
    pub mouse_preempt_px: f32,
    pub mouse_preempt_cooldown_ms: u32,
    pub mouse_override: MouseOverridePolicy,
}

impl Default for TrackerConfig {
    fn default() -> Self {
        Self {
            smoothing: SmoothingKind::OneEuro,
            one_euro: OneEuroParams::default(),
            deadband_deg: 0.4,
            pixels_per_degree: 38.0,
            saccade_velocity_deg_s: 30.0,
            saccade_min_disp_deg: 2.0,
            fixation_dispersion_deg: 1.2,
            fixation_min_ms: 120,
            glide_ms: 150,
            post_blink_reacquire_ms: 120,
            mouse_preempt_px: 15.0,
            mouse_preempt_cooldown_ms: 1500,
            mouse_override: MouseOverridePolicy::Suspend,
        }
    }
}

/// Pointer output emitted by the tracker.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PointerTarget {
    pub epoch: SessionEpoch,
    pub ts_ms: u64,
    pub display_id: u32,
    pub x: f32,
    pub y: f32,
    pub confidence: f32,
    pub fixation: bool,
    pub source: PointerSource,
}

/// One per-frame input to the tracker.
#[derive(Debug, Clone, PartialEq)]
pub struct TrackerSample {
    pub epoch: SessionEpoch,
    pub ts_ms: u64,
    pub display: DisplayRect,
    /// Calibrated screen coordinates in logical pixels, or `None` when no valid
    /// gaze sample exists this frame.
    pub position: Option<Point>,
    pub confidence: f32,
    /// False during any eye closure; the pointer is frozen at its held position.
    pub eyes_open: bool,
    pub quality_ok: bool,
}

/// One-Euro filter for a scalar signal.
#[derive(Debug, Clone)]
pub struct OneEuroFilter {
    params: OneEuroParams,
    last_ts_ms: Option<u64>,
    raw_prev: f32,
    filtered_prev: f32,
    dx_prev: f32,
    initialized: bool,
}

impl OneEuroFilter {
    pub fn new(params: OneEuroParams) -> Self {
        Self {
            params,
            last_ts_ms: None,
            raw_prev: 0.0,
            filtered_prev: 0.0,
            dx_prev: 0.0,
            initialized: false,
        }
    }

    pub fn reset(&mut self) {
        self.last_ts_ms = None;
        self.raw_prev = 0.0;
        self.filtered_prev = 0.0;
        self.dx_prev = 0.0;
        self.initialized = false;
    }

    pub fn params(&self) -> OneEuroParams {
        self.params
    }

    fn alpha(cutoff_hz: f32, dt_s: f32) -> f32 {
        let cutoff = cutoff_hz.max(1e-3);
        let tau = 1.0 / (2.0 * std::f32::consts::PI * cutoff);
        1.0 / (1.0 + tau / dt_s.max(1e-4))
    }

    /// Filters `value` sampled at `ts_ms` (monotonic milliseconds).
    pub fn filter(&mut self, value: f32, ts_ms: u64) -> f32 {
        if !self.initialized {
            self.initialized = true;
            self.last_ts_ms = Some(ts_ms);
            self.raw_prev = value;
            self.filtered_prev = value;
            self.dx_prev = 0.0;
            return value;
        }
        let dt_ms = ts_ms.saturating_sub(self.last_ts_ms.unwrap_or(ts_ms));
        let dt_s = (dt_ms as f32 / 1000.0).clamp(0.001, 0.25);
        let raw = value;
        let dx = (raw - self.raw_prev) / dt_s;
        let a_d = Self::alpha(self.params.d_cutoff_hz, dt_s);
        let dx_hat = a_d * dx + (1.0 - a_d) * self.dx_prev;
        let cutoff = self.params.min_cutoff_hz + self.params.beta * dx_hat.abs();
        let a = Self::alpha(cutoff, dt_s);
        let filtered = a * raw + (1.0 - a) * self.filtered_prev;
        self.raw_prev = raw;
        self.filtered_prev = filtered;
        self.dx_prev = dx_hat;
        self.last_ts_ms = Some(ts_ms);
        filtered
    }
}

/// Two independent scalar One-Euro filters for 2D points.
#[derive(Debug, Clone)]
pub struct OneEuro2D {
    x: OneEuroFilter,
    y: OneEuroFilter,
}

impl OneEuro2D {
    pub fn new(params: OneEuroParams) -> Self {
        Self { x: OneEuroFilter::new(params), y: OneEuroFilter::new(params) }
    }

    pub fn reset(&mut self) {
        self.x.reset();
        self.y.reset();
    }

    pub fn filter(&mut self, point: Point, ts_ms: u64) -> Point {
        Point::new(self.x.filter(point.x, ts_ms), self.y.filter(point.y, ts_ms))
    }
}

/// Radius-based deadband with hysteresis (docs/06 §3.3).
#[derive(Debug, Clone)]
pub struct Deadband {
    radius_px: f32,
    current: Option<Point>,
}

impl Deadband {
    pub fn new(radius_px: f32) -> Self {
        Self { radius_px: radius_px.max(0.0), current: None }
    }

    pub fn radius_px(&self) -> f32 {
        self.radius_px
    }

    pub fn reset(&mut self) {
        self.current = None;
    }

    pub fn set_current(&mut self, point: Point) {
        self.current = Some(point);
    }

    pub fn current(&self) -> Option<Point> {
        self.current
    }

    /// Returns the current pointer position when `desired` is within the band,
    /// otherwise adopts `desired` as the new position.
    pub fn apply(&mut self, desired: Point) -> Point {
        match self.current {
            None => {
                self.current = Some(desired);
                desired
            }
            Some(current) if current.distance(desired) > self.radius_px => {
                self.current = Some(desired);
                desired
            }
            Some(current) => current,
        }
    }
}

/// Fixation/saccade analysis tuning.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FixationConfig {
    pub velocity_deg_s: f32,
    pub min_disp_deg: f32,
    pub dispersion_deg: f32,
    pub window_ms: u32,
}

impl Default for FixationConfig {
    fn default() -> Self {
        Self { velocity_deg_s: 30.0, min_disp_deg: 2.0, dispersion_deg: 1.2, window_ms: 120 }
    }
}

/// Gaze motion classification for one sample.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum GazeMotion {
    /// Fast movement or not yet stable: hold the pointer at the previous fixation.
    Saccade,
    /// Stable fixation with its mean anchor position.
    Fixation { anchor: Point },
}

/// I-VT style fixation detector with a dispersion window.
#[derive(Debug, Clone)]
pub struct FixationDetector {
    cfg: FixationConfig,
    pixels_per_degree: f32,
    samples: VecDeque<(u64, Point)>,
    last: Option<(u64, Point)>,
}

impl FixationDetector {
    pub fn new(cfg: FixationConfig, pixels_per_degree: f32) -> Self {
        Self {
            cfg,
            pixels_per_degree: pixels_per_degree.max(1e-3),
            samples: VecDeque::new(),
            last: None,
        }
    }

    pub fn config(&self) -> FixationConfig {
        self.cfg
    }

    pub fn clear(&mut self) {
        self.samples.clear();
        self.last = None;
    }

    /// Feeds one sample. Returns `Fixation` once the window spans at least
    /// `window_ms` and its dispersion is within `dispersion_deg`.
    pub fn update(&mut self, ts_ms: u64, point: Point) -> GazeMotion {
        let ppd = self.pixels_per_degree;
        if let Some((last_ts, last_pt)) = self.last {
            let dt_s = (ts_ms.saturating_sub(last_ts).max(1) as f32) / 1000.0;
            let dist_px = last_pt.distance(point);
            let disp_deg = dist_px / ppd;
            let velocity = disp_deg / dt_s;
            if velocity > self.cfg.velocity_deg_s && disp_deg > self.cfg.min_disp_deg {
                self.last = Some((ts_ms, point));
                self.samples.clear();
                self.samples.push_back((ts_ms, point));
                return GazeMotion::Saccade;
            }
        }
        self.last = Some((ts_ms, point));
        self.samples.push_back((ts_ms, point));

        let window_ms = self.cfg.window_ms as u64;
        // Drop the oldest sample only while the second-oldest still covers a full window.
        while self.samples.len() > 2 {
            let second_ts = self.samples.get(1).map(|s| s.0).unwrap_or(ts_ms);
            if ts_ms.saturating_sub(second_ts) >= window_ms {
                self.samples.pop_front();
            } else {
                break;
            }
        }

        let oldest_ts = self.samples.front().map(|s| s.0).unwrap_or(ts_ms);
        let span = ts_ms.saturating_sub(oldest_ts);
        if self.samples.len() >= 2 && span >= window_ms {
            let n = self.samples.len() as f32;
            let mut sum = Point::new(0.0, 0.0);
            for &(_, p) in &self.samples {
                sum.x += p.x;
                sum.y += p.y;
            }
            let mean = Point::new(sum.x / n, sum.y / n);
            let max_disp_px =
                self.samples.iter().map(|&(_, p)| p.distance(mean)).fold(0.0_f32, f32::max);
            if max_disp_px / ppd <= self.cfg.dispersion_deg {
                return GazeMotion::Fixation { anchor: mean };
            }
        }
        GazeMotion::Saccade
    }
}

#[derive(Debug, Clone, Copy)]
struct Glide {
    from: Point,
    to: Point,
    start_ms: u64,
}

/// The pointer tracker: calibrated coordinates in, smoothed [`PointerTarget`] out.
#[derive(Debug, Clone)]
pub struct Tracker {
    cfg: TrackerConfig,
    detector: FixationDetector,
    filter: OneEuro2D,
    deadband: Deadband,
    output_pos: Option<Point>,
    active_fixation: Option<Point>,
    glide: Option<Glide>,
    held: Option<PointerTarget>,
    reacquire_until_ms: Option<u64>,
    mouse_override_until_ms: Option<u64>,
    epoch: Option<SessionEpoch>,
}

impl Tracker {
    pub fn new(cfg: TrackerConfig) -> Self {
        let fixation_cfg = FixationConfig {
            velocity_deg_s: cfg.saccade_velocity_deg_s,
            min_disp_deg: cfg.saccade_min_disp_deg,
            dispersion_deg: cfg.fixation_dispersion_deg,
            window_ms: cfg.fixation_min_ms,
        };
        let detector = FixationDetector::new(fixation_cfg, cfg.pixels_per_degree);
        let filter = OneEuro2D::new(cfg.one_euro);
        let deadband = Deadband::new(cfg.deadband_deg * cfg.pixels_per_degree);
        Self {
            cfg,
            detector,
            filter,
            deadband,
            output_pos: None,
            active_fixation: None,
            glide: None,
            held: None,
            reacquire_until_ms: None,
            mouse_override_until_ms: None,
            epoch: None,
        }
    }

    pub fn config(&self) -> &TrackerConfig {
        &self.cfg
    }

    pub fn update_config(&mut self, cfg: TrackerConfig) {
        self.cfg = cfg;
        let fixation_cfg = FixationConfig {
            velocity_deg_s: self.cfg.saccade_velocity_deg_s,
            min_disp_deg: self.cfg.saccade_min_disp_deg,
            dispersion_deg: self.cfg.fixation_dispersion_deg,
            window_ms: self.cfg.fixation_min_ms,
        };
        self.detector = FixationDetector::new(fixation_cfg, self.cfg.pixels_per_degree);
        self.filter = OneEuro2D::new(self.cfg.one_euro);
        self.deadband = Deadband::new(self.cfg.deadband_deg * self.cfg.pixels_per_degree);
        self.reset();
    }

    /// Clears all tracking state (call on arm/disarm/config change).
    pub fn reset(&mut self) {
        self.detector.clear();
        self.filter.reset();
        self.deadband.reset();
        self.output_pos = None;
        self.active_fixation = None;
        self.glide = None;
        self.held = None;
        self.reacquire_until_ms = None;
        self.mouse_override_until_ms = None;
        self.epoch = None;
    }

    fn clear_epoch_state(&mut self) {
        self.detector.clear();
        self.filter.reset();
        self.deadband.reset();
        self.output_pos = None;
        self.active_fixation = None;
        self.glide = None;
        self.held = None;
        self.reacquire_until_ms = None;
        self.mouse_override_until_ms = None;
    }

    fn cancel_motion(&mut self) {
        self.detector.clear();
        self.filter.reset();
        self.active_fixation = None;
        self.glide = None;
        self.deadband.reset();
        if let Some(pos) = self.output_pos {
            self.deadband.set_current(pos);
        }
    }

    pub fn held_target(&self) -> Option<&PointerTarget> {
        self.held.as_ref()
    }

    pub fn mouse_override_active(&self, now_ms: u64) -> bool {
        self.mouse_override_until_ms.map(|until| now_ms < until).unwrap_or(false)
    }

    /// Call when a closure begins. Drops the current fixation window without
    /// releasing the held pointer position, so the blink does not smear the
    /// pre-blink fixation into the post-blink gaze.
    pub fn on_blink_start(&mut self) {
        self.cancel_motion();
    }

    /// Call when eyes reopen after a closure. The tracker waits
    /// `post_blink_reacquire_ms`, drops the old fixation window, and reacquires
    /// from the next stable fixation (saccades made inside the blink are absorbed).
    pub fn on_blink_end(&mut self, ts_ms: u64) {
        self.reacquire_until_ms =
            Some(ts_ms.saturating_add(self.cfg.post_blink_reacquire_ms as u64));
        self.cancel_motion();
        if let Some(pos) = self.output_pos {
            self.deadband.set_current(pos);
        }
    }

    /// Feeds a physical mouse movement observation (already filtered for our own
    /// injected cursor moves). Returns the configured preemption policy action.
    pub fn on_physical_mouse_activity(&mut self, now_ms: u64, moved_px: f32) -> MousePreemption {
        if !(moved_px >= self.cfg.mouse_preempt_px) || moved_px <= 0.0 {
            return MousePreemption::Ignore;
        }
        match self.cfg.mouse_override {
            MouseOverridePolicy::Ignore => MousePreemption::Ignore,
            MouseOverridePolicy::Suspend => {
                self.mouse_override_until_ms =
                    Some(now_ms.saturating_add(self.cfg.mouse_preempt_cooldown_ms as u64));
                self.cancel_motion();
                MousePreemption::Suspend
            }
            MouseOverridePolicy::Disarm => {
                self.cancel_motion();
                MousePreemption::Disarm
            }
        }
    }

    fn apply_smoothing(&mut self, point: Point, ts_ms: u64) -> Point {
        match self.cfg.smoothing {
            SmoothingKind::None => point,
            SmoothingKind::OneEuro | SmoothingKind::Kalman => self.filter.filter(point, ts_ms),
        }
    }

    fn emit(&mut self, sample: &TrackerSample, point: Point, fixation: bool) -> PointerTarget {
        let target = PointerTarget {
            epoch: sample.epoch,
            ts_ms: sample.ts_ms,
            display_id: sample.display.id,
            x: point.x,
            y: point.y,
            confidence: sample.confidence,
            fixation,
            source: PointerSource::Gaze,
        };
        self.held = Some(target.clone());
        target
    }

    fn freeze_output(&self, sample: &TrackerSample) -> Option<PointerTarget> {
        self.held.as_ref().map(|held| {
            let mut frozen = held.clone();
            frozen.ts_ms = sample.ts_ms;
            frozen.fixation = false;
            frozen
        })
    }

    /// Feeds one frame through epoch gating, freeze windows, fixation analysis,
    /// glide/smoothing, deadband, and clamping.
    pub fn update(&mut self, sample: &TrackerSample) -> Option<PointerTarget> {
        if self.epoch != Some(sample.epoch) {
            self.clear_epoch_state();
            self.epoch = Some(sample.epoch);
        }

        if let Some(until) = self.mouse_override_until_ms {
            if sample.ts_ms < until {
                return None;
            }
            self.mouse_override_until_ms = None;
            self.cancel_motion();
        }

        if !sample.eyes_open {
            return self.freeze_output(sample);
        }

        if let Some(until) = self.reacquire_until_ms {
            if sample.ts_ms < until {
                return self.freeze_output(sample);
            }
            self.reacquire_until_ms = None;
            self.cancel_motion();
        }

        if !sample.quality_ok {
            return None;
        }
        let Some(position) = sample.position else {
            return None;
        };
        if !position.is_finite() {
            return None;
        }

        let motion = self.detector.update(sample.ts_ms, position);
        match motion {
            GazeMotion::Saccade => match self.output_pos {
                Some(pos) => Some(self.emit(sample, sample.display.clamp(pos), false)),
                None => None,
            },
            GazeMotion::Fixation { anchor } => {
                let anchor = sample.display.clamp(anchor);
                let dispersion_px = self.cfg.fixation_dispersion_deg * self.cfg.pixels_per_degree;
                let is_new_fixation = match self.active_fixation {
                    Some(prev) => prev.distance(anchor) > dispersion_px,
                    None => true,
                };

                if is_new_fixation {
                    self.active_fixation = Some(anchor);
                    self.glide = None;
                    self.filter.reset();
                    // Prime the filter with the anchor so the next samples smooth around it.
                    let _ = self.apply_smoothing(anchor, sample.ts_ms);
                    match self.output_pos {
                        None => {
                            self.output_pos = Some(anchor);
                            self.deadband.reset();
                            self.deadband.set_current(anchor);
                        }
                        Some(current) => {
                            if current.distance(anchor) > 0.5 {
                                self.glide = Some(Glide {
                                    from: current,
                                    to: anchor,
                                    start_ms: sample.ts_ms,
                                });
                            } else {
                                self.output_pos = Some(anchor);
                                self.deadband.set_current(anchor);
                            }
                        }
                    }
                } else {
                    self.active_fixation = Some(anchor);
                    if self.glide.is_none() {
                        let desired = self.apply_smoothing(anchor, sample.ts_ms);
                        let next = self.deadband.apply(desired);
                        self.output_pos = Some(next);
                    }
                }

                let (pos, fixation) = if let Some(glide) = self.glide {
                    let elapsed = sample.ts_ms.saturating_sub(glide.start_ms) as f32;
                    let duration = self.cfg.glide_ms.max(1) as f32;
                    let t = (elapsed / duration).clamp(0.0, 1.0);
                    let eased = 1.0 - (1.0 - t) * (1.0 - t);
                    if t >= 1.0 {
                        self.glide = None;
                        self.output_pos = Some(glide.to);
                        self.deadband.set_current(glide.to);
                        (glide.to, true)
                    } else {
                        let pos = glide.from.lerp(glide.to, eased);
                        self.output_pos = Some(pos);
                        (pos, false)
                    }
                } else {
                    (self.output_pos.unwrap_or(anchor), true)
                };

                Some(self.emit(sample, sample.display.clamp(pos), fixation))
            }
        }
    }
}

impl Default for Tracker {
    fn default() -> Self {
        Self::new(TrackerConfig::default())
    }
}
