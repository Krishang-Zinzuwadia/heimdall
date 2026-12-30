//! Intent engine: dwell and blink gestures, click arbitration guards, and the
//! interaction state machine. Mirrors `docs/04-blink-and-intent.md` §5–7.

use crate::blink::{BlinkEvent, BlinkInput, BlinkKind, BlinkThresholds, BlinkTracker};
use crate::session::SessionEpoch;
use crate::tracker::{Point, PointerSource, PointerTarget};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

/// Right-click gesture configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RightClickMode {
    Off,
    Wink,
}

/// Intent engine tuning, defaulting to docs/04 and docs/06 values.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IntentConfig {
    pub thresholds: BlinkThresholds,
    pub right_click: RightClickMode,
    /// True only after the user passed the wink setup test (docs/04 §8).
    pub wink_enabled: bool,
    pub dwell_ms: u32,
    pub dwell_radius_deg: f32,
    pub dwell_cancel_grace_ms: u32,
    pub dwell_pause_on_blink: bool,
    pub dwell_max_pauses: u32,
    pub click_cooldown_ms: u32,
    pub rearm_move_deg: f32,
    pub post_blink_reacquire_ms: u32,
    pub pre_blink_cluster_n: usize,
    pub pre_blink_cluster_radius_deg: f32,
    pub gaze_valid_required_ms: u64,
    pub pixels_per_degree: f32,
}

impl Default for IntentConfig {
    fn default() -> Self {
        Self {
            thresholds: BlinkThresholds::default(),
            right_click: RightClickMode::Off,
            wink_enabled: false,
            dwell_ms: 700,
            dwell_radius_deg: 1.5,
            dwell_cancel_grace_ms: 150,
            dwell_pause_on_blink: true,
            dwell_max_pauses: 2,
            click_cooldown_ms: 400,
            rearm_move_deg: 2.0,
            post_blink_reacquire_ms: 120,
            pre_blink_cluster_n: 3,
            pre_blink_cluster_radius_deg: 1.5,
            gaze_valid_required_ms: 250,
            pixels_per_degree: 38.0,
        }
    }
}

/// Interaction state machine states (docs/04 §7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IntentState {
    Searching,
    Acquiring,
    Hovering,
    Dwell,
    BlinkPending,
    Cooldown,
}

/// Guard inputs supplied by the controller every tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IntentGuards {
    /// Controller state is `Tracking` (not paused/disarmed).
    pub session_tracking: bool,
    /// Physical activation-chord modifiers are up (modifier-leak guard).
    pub chord_modifiers_up: bool,
    /// The arm grace window has elapsed.
    pub arm_grace_elapsed: bool,
    /// The foreground window changed since the last tick.
    pub foreground_changed: bool,
}

impl Default for IntentGuards {
    fn default() -> Self {
        Self {
            session_tracking: true,
            chord_modifiers_up: true,
            arm_grace_elapsed: true,
            foreground_changed: false,
        }
    }
}

/// Reason a click or gesture was refused by a guard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GuardDenial {
    NotTracking,
    ArmGrace,
    ChordModifiersDown,
    ForegroundChanged,
    Cooldown,
    NotRearmed,
    SpatialGuardFailed,
    RightClickDisabled,
    GazeNotStable,
    NoTarget,
}

/// Mouse buttons producible by the intent engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClickButton {
    Left,
    Right,
}

/// Which gesture produced a click.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GestureKind {
    Dwell,
    LongBlink,
    Wink,
}

/// Where a click should land.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ClickTarget {
    pub x: f32,
    pub y: f32,
    pub display_id: u32,
}

/// Why a dwell was canceled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DwellCancelReason {
    MovedOutOfRadius,
    Saccade,
    BlinkPausesExceeded,
    BlinkInterrupted,
    ForegroundChanged,
    FaceLost,
}

/// Why a blink was ignored for click purposes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlinkIgnoreReason {
    Prolonged,
    RightClickDisabled,
    DwellPrecedence,
    SpatialGuardFailed,
    NoTarget,
    NotTracking,
    ArmGrace,
    ChordModifiersDown,
    ForegroundChanged,
    Cooldown,
    NotRearmed,
}

impl From<GuardDenial> for BlinkIgnoreReason {
    fn from(value: GuardDenial) -> Self {
        match value {
            GuardDenial::NotTracking => Self::NotTracking,
            GuardDenial::ArmGrace => Self::ArmGrace,
            GuardDenial::ChordModifiersDown => Self::ChordModifiersDown,
            GuardDenial::ForegroundChanged => Self::ForegroundChanged,
            GuardDenial::Cooldown => Self::Cooldown,
            GuardDenial::NotRearmed => Self::NotRearmed,
            GuardDenial::SpatialGuardFailed => Self::SpatialGuardFailed,
            GuardDenial::RightClickDisabled => Self::RightClickDisabled,
            GuardDenial::GazeNotStable => Self::SpatialGuardFailed,
            GuardDenial::NoTarget => Self::NoTarget,
        }
    }
}

/// Outputs emitted by [`IntentEngine::update`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum IntentEvent {
    StateChanged {
        epoch: SessionEpoch,
        ts_ms: u64,
        state: IntentState,
    },
    PointerFreeze {
        epoch: SessionEpoch,
        ts_ms: u64,
        frozen: bool,
    },
    DwellStarted {
        epoch: SessionEpoch,
        ts_ms: u64,
        anchor: Point,
    },
    DwellProgress {
        epoch: SessionEpoch,
        ts_ms: u64,
        progress: f32,
        anchor: Point,
    },
    DwellCanceled {
        epoch: SessionEpoch,
        ts_ms: u64,
        reason: DwellCancelReason,
    },
    ClickIntent {
        epoch: SessionEpoch,
        ts_ms: u64,
        button: ClickButton,
        gesture: GestureKind,
        target: ClickTarget,
    },
    ClickSuppressed {
        epoch: SessionEpoch,
        ts_ms: u64,
        gesture: GestureKind,
        reason: GuardDenial,
    },
    BlinkIgnored {
        epoch: SessionEpoch,
        ts_ms: u64,
        kind: BlinkKind,
        reason: BlinkIgnoreReason,
    },
    /// Diagnostic feedback for non-clickable blink classifications so the user
    /// learns why a blink did not click (too short / unbalanced eyes / doublet).
    BlinkFeedback {
        epoch: SessionEpoch,
        ts_ms: u64,
        kind: BlinkKind,
        duration_ms: u32,
        left_ms: Option<u32>,
        right_ms: Option<u32>,
        intent_min_ms: u32,
    },
}

/// One per-frame input to the intent engine.
#[derive(Debug, Clone, PartialEq)]
pub struct IntentTick {
    pub epoch: SessionEpoch,
    pub ts_ms: u64,
    /// Tracker pointer target when a valid sample exists this frame.
    pub pointer: Option<PointerTarget>,
    pub left_score: Option<f32>,
    pub right_score: Option<f32>,
    pub blink_observed: bool,
    pub guards: IntentGuards,
}

#[derive(Debug, Clone)]
struct ClickRecord {
    position: Point,
    ts_ms: u64,
    fixation_seq: u64,
}

#[derive(Debug, Clone)]
struct DwellRun {
    anchor: Point,
    accumulated_ms: f64,
    last_tick_ms: u64,
    paused: bool,
    pauses: u32,
    out_since_ms: Option<u64>,
}

#[derive(Debug, Clone, Copy)]
struct ClosureOnset {
    target: Option<ClickTarget>,
    pre_blink_ok: bool,
    guards: IntentGuards,
    ts_ms: u64,
    dwell_clicked: bool,
}

fn median_of_sorted(values: &[f32]) -> f32 {
    if values.is_empty() {
        return 0.0;
    }
    let mid = values.len() / 2;
    if values.len() % 2 == 0 {
        (values[mid - 1] + values[mid]) / 2.0
    } else {
        values[mid]
    }
}

/// Stateful intent engine. Feed it [`IntentTick`]s while the session is armed.
#[derive(Debug, Clone)]
pub struct IntentEngine {
    cfg: IntentConfig,
    blinks: BlinkTracker,
    state: IntentState,
    epoch: SessionEpoch,
    valid_since_ms: Option<u64>,
    pre_blink: VecDeque<(u64, Point)>,
    prev_fixation: bool,
    fixation_seq: u64,
    last_click: Option<ClickRecord>,
    cooldown_until_ms: Option<u64>,
    cooldown_rearmed: bool,
    dwell: Option<DwellRun>,
    closure: Option<ClosureOnset>,
    suppress_blink_click: bool,
    prev_any_closed: bool,
    last_pointer: Option<PointerTarget>,
}

impl IntentEngine {
    pub fn new(cfg: IntentConfig) -> Self {
        let blinks = BlinkTracker::new(cfg.thresholds);
        Self {
            cfg,
            blinks,
            state: IntentState::Searching,
            epoch: SessionEpoch::initial(),
            valid_since_ms: None,
            pre_blink: VecDeque::new(),
            prev_fixation: false,
            fixation_seq: 0,
            last_click: None,
            cooldown_until_ms: None,
            cooldown_rearmed: false,
            dwell: None,
            closure: None,
            suppress_blink_click: false,
            prev_any_closed: false,
            last_pointer: None,
        }
    }

    pub fn state(&self) -> IntentState {
        self.state
    }

    pub fn epoch(&self) -> SessionEpoch {
        self.epoch
    }

    pub fn config(&self) -> &IntentConfig {
        &self.cfg
    }

    pub fn blink_tracker(&self) -> &BlinkTracker {
        &self.blinks
    }

    /// Current dwell progress in `[0, 1]`, if a dwell is running.
    pub fn dwell_progress(&self) -> Option<f32> {
        self.dwell.as_ref().map(|run| {
            (run.accumulated_ms / self.cfg.dwell_ms.max(1) as f64).clamp(0.0, 1.0) as f32
        })
    }

    /// Updates thresholds/config and clears any in-flight gesture state.
    pub fn set_config(&mut self, cfg: IntentConfig) {
        self.blinks.set_thresholds(cfg.thresholds);
        self.cfg = cfg;
        self.dwell = None;
        self.closure = None;
        self.suppress_blink_click = false;
        self.prev_any_closed = false;
    }

    /// Clears all gesture state while keeping the current epoch.
    pub fn reset(&mut self) {
        self.reset_internal(self.epoch);
    }

    fn reset_internal(&mut self, epoch: SessionEpoch) {
        self.epoch = epoch;
        self.blinks.reset();
        self.state = IntentState::Searching;
        self.valid_since_ms = None;
        self.pre_blink.clear();
        self.prev_fixation = false;
        self.fixation_seq = 0;
        self.last_click = None;
        self.cooldown_until_ms = None;
        self.cooldown_rearmed = false;
        self.dwell = None;
        self.closure = None;
        self.suppress_blink_click = false;
        self.prev_any_closed = false;
        self.last_pointer = None;
    }

    fn check_global_guards(guards: &IntentGuards) -> Result<(), GuardDenial> {
        if !guards.session_tracking {
            return Err(GuardDenial::NotTracking);
        }
        if !guards.chord_modifiers_up {
            return Err(GuardDenial::ChordModifiersDown);
        }
        if guards.foreground_changed {
            return Err(GuardDenial::ForegroundChanged);
        }
        if !guards.arm_grace_elapsed {
            return Err(GuardDenial::ArmGrace);
        }
        Ok(())
    }

    fn set_state(&mut self, to: IntentState, ts_ms: u64, events: &mut Vec<IntentEvent>) {
        if self.state != to {
            self.state = to;
            events.push(IntentEvent::StateChanged { epoch: self.epoch, ts_ms, state: to });
        }
    }

    fn emit_click(
        &mut self,
        ts_ms: u64,
        button: ClickButton,
        gesture: GestureKind,
        target: ClickTarget,
        events: &mut Vec<IntentEvent>,
    ) {
        let position = Point::new(target.x, target.y);
        self.last_click = Some(ClickRecord { position, ts_ms, fixation_seq: self.fixation_seq });
        self.cooldown_until_ms = Some(ts_ms.saturating_add(self.cfg.click_cooldown_ms as u64));
        self.cooldown_rearmed = false;
        self.dwell = None;
        events.push(IntentEvent::ClickIntent { epoch: self.epoch, ts_ms, button, gesture, target });
        self.set_state(IntentState::Cooldown, ts_ms, events);
    }

    fn return_to_hover(&mut self, ts_ms: u64, events: &mut Vec<IntentEvent>) {
        let has_pointer = self
            .last_pointer
            .as_ref()
            .map(|p| p.epoch == self.epoch && p.source == PointerSource::Gaze)
            .unwrap_or(false);
        let valid_elapsed = self
            .valid_since_ms
            .map(|since| ts_ms.saturating_sub(since) >= self.cfg.gaze_valid_required_ms)
            .unwrap_or(false);
        if has_pointer && valid_elapsed {
            self.set_state(IntentState::Hovering, ts_ms, events);
        } else {
            if self.valid_since_ms.is_none() {
                self.valid_since_ms = Some(ts_ms);
            }
            self.set_state(IntentState::Acquiring, ts_ms, events);
        }
    }

    fn pre_blink_cluster_ok(&self) -> bool {
        let n = self.cfg.pre_blink_cluster_n;
        if n == 0 {
            return true;
        }
        if self.pre_blink.len() < n {
            return false;
        }
        let points: Vec<Point> = self.pre_blink.iter().rev().take(n).map(|(_, p)| *p).collect();
        let mut xs: Vec<f32> = points.iter().map(|p| p.x).collect();
        let mut ys: Vec<f32> = points.iter().map(|p| p.y).collect();
        xs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        ys.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let median = Point::new(median_of_sorted(&xs), median_of_sorted(&ys));
        let radius_px = self.cfg.pre_blink_cluster_radius_deg * self.cfg.pixels_per_degree;
        points.iter().all(|p| p.distance(median) <= radius_px)
    }

    fn start_dwell(&mut self, ts_ms: u64, anchor: Point, events: &mut Vec<IntentEvent>) {
        self.dwell = Some(DwellRun {
            anchor,
            accumulated_ms: 0.0,
            last_tick_ms: ts_ms,
            paused: false,
            pauses: 0,
            out_since_ms: None,
        });
        self.set_state(IntentState::Dwell, ts_ms, events);
        events.push(IntentEvent::DwellStarted { epoch: self.epoch, ts_ms, anchor });
    }

    fn update_dwell(
        &mut self,
        ts_ms: u64,
        pointer: &PointerTarget,
        guards: IntentGuards,
        events: &mut Vec<IntentEvent>,
    ) {
        let Some(mut run) = self.dwell.take() else {
            self.set_state(IntentState::Hovering, ts_ms, events);
            return;
        };
        let dt = ts_ms.saturating_sub(run.last_tick_ms) as f64;
        run.last_tick_ms = ts_ms;
        if !run.paused {
            run.accumulated_ms += dt;
        }
        let dwell_ms = self.cfg.dwell_ms.max(1) as f64;
        let progress = (run.accumulated_ms / dwell_ms).clamp(0.0, 1.0) as f32;
        events.push(IntentEvent::DwellProgress {
            epoch: self.epoch,
            ts_ms,
            progress,
            anchor: run.anchor,
        });

        let pos = Point::new(pointer.x, pointer.y);
        let ppd = self.cfg.pixels_per_degree;
        let radius_px = self.cfg.dwell_radius_deg * ppd;
        let rearm_px = self.cfg.rearm_move_deg * ppd;
        let dist = pos.distance(run.anchor);

        if !pointer.fixation && dist > rearm_px {
            events.push(IntentEvent::DwellCanceled {
                epoch: self.epoch,
                ts_ms,
                reason: DwellCancelReason::Saccade,
            });
            self.return_to_hover(ts_ms, events);
            return;
        }

        if dist > radius_px {
            let out_since = *run.out_since_ms.get_or_insert(ts_ms);
            if ts_ms.saturating_sub(out_since) > self.cfg.dwell_cancel_grace_ms as u64 {
                events.push(IntentEvent::DwellCanceled {
                    epoch: self.epoch,
                    ts_ms,
                    reason: DwellCancelReason::MovedOutOfRadius,
                });
                self.return_to_hover(ts_ms, events);
                return;
            }
        } else {
            run.out_since_ms = None;
        }

        if run.accumulated_ms >= dwell_ms {
            match Self::check_global_guards(&guards) {
                Ok(()) => {
                    if self.cooldown_until_ms.map(|u| ts_ms < u).unwrap_or(false) {
                        events.push(IntentEvent::ClickSuppressed {
                            epoch: self.epoch,
                            ts_ms,
                            gesture: GestureKind::Dwell,
                            reason: GuardDenial::Cooldown,
                        });
                        self.set_state(IntentState::Hovering, ts_ms, events);
                    } else {
                        let target =
                            ClickTarget { x: pos.x, y: pos.y, display_id: pointer.display_id };
                        self.emit_click(
                            ts_ms,
                            ClickButton::Left,
                            GestureKind::Dwell,
                            target,
                            events,
                        );
                    }
                }
                Err(reason) => {
                    events.push(IntentEvent::ClickSuppressed {
                        epoch: self.epoch,
                        ts_ms,
                        gesture: GestureKind::Dwell,
                        reason,
                    });
                    self.set_state(IntentState::Hovering, ts_ms, events);
                }
            }
            return;
        }
        self.dwell = Some(run);
    }

    fn on_foreground_changed(&mut self, ts_ms: u64, events: &mut Vec<IntentEvent>) {
        if self.dwell.take().is_some() {
            events.push(IntentEvent::DwellCanceled {
                epoch: self.epoch,
                ts_ms,
                reason: DwellCancelReason::ForegroundChanged,
            });
        }
        self.valid_since_ms = Some(ts_ms);
        self.prev_fixation = false;
        self.pre_blink.clear();
        if !matches!(self.state, IntentState::BlinkPending | IntentState::Searching) {
            self.set_state(IntentState::Acquiring, ts_ms, events);
        }
    }

    fn on_closure_onset(
        &mut self,
        ts_ms: u64,
        pointer: Option<&PointerTarget>,
        guards: IntentGuards,
        events: &mut Vec<IntentEvent>,
    ) {
        let target = pointer.filter(|p| p.epoch == self.epoch).map(|p| ClickTarget {
            x: p.x,
            y: p.y,
            display_id: p.display_id,
        });
        let pre_blink_ok = self.pre_blink_cluster_ok();

        let mut dwell_clicked = false;
        if self.state == IntentState::Dwell {
            let progress = self.dwell_progress().unwrap_or(0.0);
            if progress >= 0.9 {
                if let Some(p) = pointer.filter(|p| p.epoch == self.epoch) {
                    match Self::check_global_guards(&guards) {
                        Err(reason) => {
                            events.push(IntentEvent::ClickSuppressed {
                                epoch: self.epoch,
                                ts_ms,
                                gesture: GestureKind::Dwell,
                                reason,
                            });
                        }
                        Ok(()) => {
                            if self.cooldown_until_ms.map(|u| ts_ms < u).unwrap_or(false) {
                                events.push(IntentEvent::ClickSuppressed {
                                    epoch: self.epoch,
                                    ts_ms,
                                    gesture: GestureKind::Dwell,
                                    reason: GuardDenial::Cooldown,
                                });
                            } else {
                                let click_target =
                                    ClickTarget { x: p.x, y: p.y, display_id: p.display_id };
                                self.emit_click(
                                    ts_ms,
                                    ClickButton::Left,
                                    GestureKind::Dwell,
                                    click_target,
                                    events,
                                );
                                dwell_clicked = true;
                            }
                        }
                    }
                }
                self.dwell = None;
            } else if let Some(mut run) = self.dwell.take() {
                if self.cfg.dwell_pause_on_blink {
                    run.paused = true;
                    run.pauses += 1;
                    if run.pauses > self.cfg.dwell_max_pauses {
                        events.push(IntentEvent::DwellCanceled {
                            epoch: self.epoch,
                            ts_ms,
                            reason: DwellCancelReason::BlinkPausesExceeded,
                        });
                    } else {
                        self.dwell = Some(run);
                    }
                } else {
                    events.push(IntentEvent::DwellCanceled {
                        epoch: self.epoch,
                        ts_ms,
                        reason: DwellCancelReason::BlinkInterrupted,
                    });
                }
            }
        }

        self.suppress_blink_click = dwell_clicked;
        self.closure = Some(ClosureOnset { target, pre_blink_ok, guards, ts_ms, dwell_clicked });
        self.set_state(IntentState::BlinkPending, ts_ms, events);
        events.push(IntentEvent::PointerFreeze { epoch: self.epoch, ts_ms, frozen: true });
    }

    fn blink_click_denial(
        &self,
        onset: &ClosureOnset,
        ts_ms: u64,
        guards: &IntentGuards,
    ) -> Option<BlinkIgnoreReason> {
        if let Err(denial) = Self::check_global_guards(guards) {
            return Some(denial.into());
        }
        if let Err(denial) = Self::check_global_guards(&onset.guards) {
            return Some(denial.into());
        }
        if !onset.pre_blink_ok {
            return Some(BlinkIgnoreReason::SpatialGuardFailed);
        }
        let Some(target) = onset.target else {
            return Some(BlinkIgnoreReason::NoTarget);
        };
        if self.cooldown_until_ms.map(|u| ts_ms < u).unwrap_or(false) {
            return Some(BlinkIgnoreReason::Cooldown);
        }
        if let Some(last) = &self.last_click {
            // Unused timestamp is retained for diagnostics.
            let _ = last.ts_ms;
            let rearm_px = self.cfg.rearm_move_deg * self.cfg.pixels_per_degree;
            let target_pos = Point::new(target.x, target.y);
            let rearmed = self.cooldown_rearmed
                || self.fixation_seq > last.fixation_seq
                || target_pos.distance(last.position) >= rearm_px;
            if !rearmed {
                return Some(BlinkIgnoreReason::NotRearmed);
            }
        }
        None
    }

    fn on_blink_event(
        &mut self,
        event: BlinkEvent,
        ts_ms: u64,
        guards: IntentGuards,
        events: &mut Vec<IntentEvent>,
    ) {
        let onset = self.closure.take().unwrap_or(ClosureOnset {
            target: None,
            pre_blink_ok: false,
            guards,
            ts_ms,
            dwell_clicked: false,
        });
        let dwell_clicked = onset.dwell_clicked || self.suppress_blink_click;
        self.suppress_blink_click = false;
        let _ = onset.ts_ms;

        let mut clicked = false;
        match event.kind {
            BlinkKind::IntentionalLongBlink => {
                if dwell_clicked {
                    events.push(IntentEvent::BlinkIgnored {
                        epoch: self.epoch,
                        ts_ms,
                        kind: event.kind,
                        reason: BlinkIgnoreReason::DwellPrecedence,
                    });
                } else if let Some(reason) = self.blink_click_denial(&onset, ts_ms, &guards) {
                    events.push(IntentEvent::BlinkIgnored {
                        epoch: self.epoch,
                        ts_ms,
                        kind: event.kind,
                        reason,
                    });
                } else if let Some(target) = onset.target {
                    self.emit_click(
                        ts_ms,
                        ClickButton::Left,
                        GestureKind::LongBlink,
                        target,
                        events,
                    );
                    clicked = true;
                } else {
                    events.push(IntentEvent::BlinkIgnored {
                        epoch: self.epoch,
                        ts_ms,
                        kind: event.kind,
                        reason: BlinkIgnoreReason::NoTarget,
                    });
                }
            }
            BlinkKind::Wink => {
                if self.cfg.right_click != RightClickMode::Wink
                    || !self.cfg.wink_enabled
                    || event.wink_eye.is_none()
                    || dwell_clicked
                {
                    events.push(IntentEvent::BlinkIgnored {
                        epoch: self.epoch,
                        ts_ms,
                        kind: event.kind,
                        reason: BlinkIgnoreReason::RightClickDisabled,
                    });
                } else if let Some(reason) = self.blink_click_denial(&onset, ts_ms, &guards) {
                    events.push(IntentEvent::BlinkIgnored {
                        epoch: self.epoch,
                        ts_ms,
                        kind: event.kind,
                        reason,
                    });
                } else if let Some(target) = onset.target {
                    self.emit_click(ts_ms, ClickButton::Right, GestureKind::Wink, target, events);
                    clicked = true;
                } else {
                    events.push(IntentEvent::BlinkIgnored {
                        epoch: self.epoch,
                        ts_ms,
                        kind: event.kind,
                        reason: BlinkIgnoreReason::NoTarget,
                    });
                }
            }
            BlinkKind::Prolonged => {
                events.push(IntentEvent::BlinkIgnored {
                    epoch: self.epoch,
                    ts_ms,
                    kind: event.kind,
                    reason: BlinkIgnoreReason::Prolonged,
                });
            }
            BlinkKind::Involuntary | BlinkKind::InvoluntaryDoublet | BlinkKind::AsymmetricNoisy => {
                // Only surface near-miss attempts (not every natural blink):
                // a blink that held at least 60% of the intentional threshold
                // reads as a failed click attempt and gets feedback.
                let intent_min = self.blinks.thresholds().intent_blink_min_ms;
                let near_miss = event.duration_ms >= ((intent_min as f32 * 0.6) as u32);
                if near_miss || event.kind == BlinkKind::AsymmetricNoisy {
                    events.push(IntentEvent::BlinkFeedback {
                        epoch: self.epoch,
                        ts_ms,
                        kind: event.kind,
                        duration_ms: event.duration_ms,
                        left_ms: event.left_ms,
                        right_ms: event.right_ms,
                        intent_min_ms: intent_min,
                    });
                }
            }
        }

        if clicked {
            return;
        }
        if dwell_clicked {
            let still_cooling = self.cooldown_until_ms.map(|u| ts_ms < u).unwrap_or(false);
            if still_cooling || !self.cooldown_rearmed {
                self.set_state(IntentState::Cooldown, ts_ms, events);
            } else {
                self.set_state(IntentState::Hovering, ts_ms, events);
            }
            return;
        }
        if event.kind == BlinkKind::Prolonged {
            self.dwell = None;
            self.valid_since_ms = Some(ts_ms);
            let has_pointer =
                self.last_pointer.as_ref().map(|p| p.epoch == self.epoch).unwrap_or(false);
            if has_pointer {
                self.set_state(IntentState::Acquiring, ts_ms, events);
            } else {
                self.set_state(IntentState::Searching, ts_ms, events);
            }
            return;
        }

        // Resume after a non-clickable blink.
        if let Some(mut run) = self.dwell.take() {
            let radius_px = self.cfg.dwell_radius_deg * self.cfg.pixels_per_degree;
            let pointer_ok = self
                .last_pointer
                .as_ref()
                .map(|p| {
                    p.epoch == self.epoch && Point::new(p.x, p.y).distance(run.anchor) <= radius_px
                })
                .unwrap_or(false);
            if self.cfg.dwell_pause_on_blink
                && run.pauses <= self.cfg.dwell_max_pauses
                && pointer_ok
            {
                run.paused = false;
                run.last_tick_ms = ts_ms;
                run.out_since_ms = None;
                self.dwell = Some(run);
                self.set_state(IntentState::Dwell, ts_ms, events);
            } else {
                events.push(IntentEvent::DwellCanceled {
                    epoch: self.epoch,
                    ts_ms,
                    reason: DwellCancelReason::BlinkInterrupted,
                });
                self.return_to_hover(ts_ms, events);
            }
        } else {
            self.return_to_hover(ts_ms, events);
        }
    }

    fn abort_to_searching(&mut self, ts_ms: u64, events: &mut Vec<IntentEvent>) {
        let was_frozen = self.closure.is_some() || self.prev_any_closed;
        if self.dwell.take().is_some() {
            events.push(IntentEvent::DwellCanceled {
                epoch: self.epoch,
                ts_ms,
                reason: DwellCancelReason::FaceLost,
            });
        }
        self.blinks.reset();
        self.prev_any_closed = false;
        self.closure = None;
        self.suppress_blink_click = false;
        self.pre_blink.clear();
        self.valid_since_ms = None;
        self.prev_fixation = false;
        if was_frozen {
            events.push(IntentEvent::PointerFreeze { epoch: self.epoch, ts_ms, frozen: false });
        }
        self.set_state(IntentState::Searching, ts_ms, events);
    }

    /// Runs one frame of dwell/blink arbitration and returns all emitted events.
    pub fn update(&mut self, tick: IntentTick) -> Vec<IntentEvent> {
        let mut events = Vec::new();
        let ts = tick.ts_ms;

        if tick.epoch != self.epoch {
            let old_state = self.state;
            let old_epoch = self.epoch;
            let was_closed = self.prev_any_closed || self.closure.is_some();
            self.reset_internal(tick.epoch);
            if old_state != self.state {
                events.push(IntentEvent::StateChanged {
                    epoch: self.epoch,
                    ts_ms: ts,
                    state: self.state,
                });
            }
            if was_closed && old_epoch != self.epoch {
                events.push(IntentEvent::PointerFreeze {
                    epoch: self.epoch,
                    ts_ms: ts,
                    frozen: false,
                });
            }
        }

        if !tick.guards.session_tracking {
            self.abort_to_searching(ts, &mut events);
            return events;
        }

        if tick.guards.foreground_changed {
            self.on_foreground_changed(ts, &mut events);
        }

        let input = BlinkInput {
            ts_ms: ts,
            left_score: tick.left_score,
            right_score: tick.right_score,
            observed: tick.blink_observed,
        };
        let blink_events = self.blinks.update(input);
        let any_closed_now = self.blinks.any_eye_closed();

        if any_closed_now && !self.prev_any_closed {
            self.on_closure_onset(ts, tick.pointer.as_ref(), tick.guards, &mut events);
        } else if !any_closed_now && self.prev_any_closed {
            events.push(IntentEvent::PointerFreeze { epoch: self.epoch, ts_ms: ts, frozen: false });
        }
        self.prev_any_closed = any_closed_now;

        for blink_event in blink_events {
            self.on_blink_event(blink_event, ts, tick.guards, &mut events);
        }

        // Loss of all observation while a blink is pending: abort safely.
        if self.state == IntentState::BlinkPending && !tick.blink_observed && tick.pointer.is_none()
        {
            self.closure = None;
            self.suppress_blink_click = false;
            self.prev_any_closed = false;
            events.push(IntentEvent::PointerFreeze { epoch: self.epoch, ts_ms: ts, frozen: false });
            self.valid_since_ms = None;
            self.set_state(IntentState::Searching, ts, &mut events);
            return events;
        }

        if self.state == IntentState::BlinkPending {
            if let Some(pointer) = tick.pointer {
                if pointer.epoch == self.epoch {
                    self.last_pointer = Some(pointer);
                }
            }
            return events;
        }

        let pointer = tick.pointer.filter(|p| p.epoch == self.epoch);
        let Some(pointer) = pointer else {
            self.valid_since_ms = None;
            self.pre_blink.clear();
            if self.state != IntentState::Searching {
                if self.dwell.take().is_some() {
                    events.push(IntentEvent::DwellCanceled {
                        epoch: self.epoch,
                        ts_ms: ts,
                        reason: DwellCancelReason::FaceLost,
                    });
                }
                self.prev_fixation = false;
                self.set_state(IntentState::Searching, ts, &mut events);
            }
            return events;
        };

        let pos = Point::new(pointer.x, pointer.y);

        if self.state == IntentState::Searching {
            self.valid_since_ms = Some(ts);
            self.set_state(IntentState::Acquiring, ts, &mut events);
        }
        if self.valid_since_ms.is_none() {
            self.valid_since_ms = Some(ts);
        }

        let fixation_rose = pointer.fixation && !self.prev_fixation;
        if fixation_rose {
            self.fixation_seq = self.fixation_seq.saturating_add(1);
        }
        self.prev_fixation = pointer.fixation;
        self.last_pointer = Some(pointer.clone());

        if let Some(last) = &self.last_click {
            let rearm_px = self.cfg.rearm_move_deg * self.cfg.pixels_per_degree;
            if self.fixation_seq > last.fixation_seq || pos.distance(last.position) >= rearm_px {
                self.cooldown_rearmed = true;
            }
        }

        if self.cfg.pre_blink_cluster_n > 0 {
            self.pre_blink.push_back((ts, pos));
            while self.pre_blink.len() > self.cfg.pre_blink_cluster_n {
                self.pre_blink.pop_front();
            }
        }

        let cooldown_active = self.cooldown_until_ms.map(|u| ts < u).unwrap_or(false);
        let valid_elapsed = self
            .valid_since_ms
            .map(|since| ts.saturating_sub(since) >= self.cfg.gaze_valid_required_ms)
            .unwrap_or(false);

        match self.state {
            IntentState::Searching => {}
            IntentState::Acquiring => {
                if valid_elapsed && pointer.fixation {
                    self.set_state(IntentState::Hovering, ts, &mut events);
                }
            }
            IntentState::Hovering => {
                let can_start = self.last_click.is_none() || self.cooldown_rearmed;
                if !cooldown_active && can_start && pointer.fixation {
                    self.start_dwell(ts, pos, &mut events);
                }
            }
            IntentState::Dwell => {
                self.update_dwell(ts, &pointer, tick.guards, &mut events);
            }
            IntentState::Cooldown => {
                if !cooldown_active && self.cooldown_rearmed {
                    self.set_state(IntentState::Hovering, ts, &mut events);
                }
            }
            IntentState::BlinkPending => {}
        }

        events
    }
}

impl Default for IntentEngine {
    fn default() -> Self {
        Self::new(IntentConfig::default())
    }
}
