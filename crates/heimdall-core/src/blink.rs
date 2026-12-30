//! Eye-closure detection and blink taxonomy per `docs/04-blink-and-intent.md`.
//!
//! The detector consumes per-eye closure scores in `[0, 1]` (blendshape score
//! or normalised EAR), applies hysteresis with interpolated episode boundaries,
//! joins short reopen gaps, pairs both-eye episodes, and classifies them into
//! involuntary blinks, intentional long blinks, winks, prolonged closures, or
//! noisy asymmetric closures.

use serde::{Deserialize, Serialize};

/// Which eye an observation belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Eye {
    Left,
    Right,
}

impl Eye {
    pub const ALL: [Eye; 2] = [Eye::Left, Eye::Right];

    pub const fn index(self) -> usize {
        match self {
            Self::Left => 0,
            Self::Right => 1,
        }
    }
}

/// Blink detection and taxonomy thresholds (defaults from docs/04).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct BlinkThresholds {
    pub close_threshold: f32,
    pub open_threshold: f32,
    pub join_gap_ms: u32,
    pub intent_blink_min_ms: u32,
    pub intent_blink_max_ms: u32,
    pub wink_min_ms: u32,
    pub involuntary_blink_max_ms: u32,
    pub doublet_gap_ms: u32,
    pub overlap_ratio: f32,
    pub duration_match_ms: u32,
}

impl Default for BlinkThresholds {
    fn default() -> Self {
        Self {
            close_threshold: 0.55,
            open_threshold: 0.30,
            join_gap_ms: 120,
            intent_blink_min_ms: 450,
            intent_blink_max_ms: 1200,
            wink_min_ms: 350,
            involuntary_blink_max_ms: 400,
            doublet_gap_ms: 250,
            overlap_ratio: 0.60,
            duration_match_ms: 150,
        }
    }
}

/// Per-frame closure scores. `None` signals a missing eye; `observed = false`
/// means the frame carries no usable eye observation at all.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BlinkInput {
    pub ts_ms: u64,
    pub left_score: Option<f32>,
    pub right_score: Option<f32>,
    pub observed: bool,
}

/// Classification of a completed blink episode (docs/04 §4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlinkKind {
    Involuntary,
    InvoluntaryDoublet,
    IntentionalLongBlink,
    Wink,
    Prolonged,
    AsymmetricNoisy,
}

/// A classified blink/closure event.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BlinkEvent {
    pub kind: BlinkKind,
    pub start_ms: u64,
    pub end_ms: u64,
    pub duration_ms: u32,
    pub wink_eye: Option<Eye>,
    pub left_ms: Option<u32>,
    pub right_ms: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Episode {
    eye: Eye,
    start_ms: u64,
    end_ms: u64,
    duration_ms: u32,
    peak: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct PendingOpen {
    end_ms: u64,
    episode: Episode,
}

#[derive(Debug, Clone)]
struct EyeState {
    closed: bool,
    start_ms: u64,
    peak: f32,
    prev_sample: Option<(u64, f32)>,
    pending_open: Option<PendingOpen>,
}

impl Default for EyeState {
    fn default() -> Self {
        Self { closed: false, start_ms: 0, peak: 0.0, prev_sample: None, pending_open: None }
    }
}

/// Linear interpolation of the timestamp where the score crossed `threshold`.
fn interpolate_crossing(prev: (u64, f32), ts_ms: u64, score: f32, threshold: f32) -> u64 {
    let (prev_ts, prev_score) = prev;
    if ts_ms <= prev_ts {
        return ts_ms;
    }
    let denom = score - prev_score;
    if denom.abs() < 1e-6 {
        return ts_ms;
    }
    let frac = ((threshold - prev_score) / denom).clamp(0.0, 1.0) as f64;
    prev_ts + (((ts_ms - prev_ts) as f64) * frac).round() as u64
}

/// Stateful blink tracker producing classified events when eyes are settled open.
#[derive(Debug, Clone)]
pub struct BlinkTracker {
    thresholds: BlinkThresholds,
    eyes: [EyeState; 2],
    group: [Option<Episode>; 2],
    last_involuntary_end_ms: Option<u64>,
}

impl BlinkTracker {
    pub fn new(thresholds: BlinkThresholds) -> Self {
        Self {
            thresholds,
            eyes: [EyeState::default(), EyeState::default()],
            group: [None, None],
            last_involuntary_end_ms: None,
        }
    }

    pub fn thresholds(&self) -> BlinkThresholds {
        self.thresholds
    }

    pub fn set_thresholds(&mut self, thresholds: BlinkThresholds) {
        self.thresholds = thresholds;
    }

    /// Clears all in-progress closure state.
    pub fn reset(&mut self) {
        self.eyes = [EyeState::default(), EyeState::default()];
        self.group = [None, None];
        self.last_involuntary_end_ms = None;
    }

    /// True while either eye is in the confirmed-closed state.
    pub fn any_eye_closed(&self) -> bool {
        self.eyes.iter().any(|eye| eye.closed)
    }

    /// True while both eyes are in the confirmed-closed state.
    pub fn both_eyes_closed(&self) -> bool {
        self.eyes.iter().all(|eye| eye.closed)
    }

    pub fn eye_closed(&self, eye: Eye) -> bool {
        self.eyes[eye.index()].closed
    }

    /// True while any closure episode is awaiting its join-gap finalisation.
    pub fn any_pending_finalize(&self) -> bool {
        self.eyes.iter().any(|eye| eye.pending_open.is_some())
    }

    fn finalize_episode(&mut self, index: usize, episode: Episode) {
        self.group[index] = Some(episode);
    }

    fn feed_eye(&mut self, eye: Eye, ts_ms: u64, score: f32) {
        let idx = eye.index();
        let old_prev = self.eyes[idx].prev_sample;
        let join_gap = self.thresholds.join_gap_ms as u64;

        // Expire a pending-open episode when its join window has passed.
        if let Some(pending) = self.eyes[idx].pending_open {
            if ts_ms.saturating_sub(pending.end_ms) >= join_gap {
                self.finalize_episode(idx, pending.episode);
                self.eyes[idx].pending_open = None;
            }
        }

        if self.eyes[idx].closed {
            if score > self.thresholds.open_threshold {
                if score > self.eyes[idx].peak {
                    self.eyes[idx].peak = score;
                }
            } else {
                let end_ms = match old_prev {
                    Some((pts, ps)) if ps > self.thresholds.open_threshold => interpolate_crossing(
                        (pts, ps),
                        ts_ms,
                        score,
                        self.thresholds.open_threshold,
                    ),
                    _ => ts_ms,
                };
                let start_ms = self.eyes[idx].start_ms;
                let end_ms = end_ms.max(start_ms);
                let episode = Episode {
                    eye,
                    start_ms,
                    end_ms,
                    duration_ms: end_ms.saturating_sub(start_ms) as u32,
                    peak: self.eyes[idx].peak,
                };
                self.eyes[idx].closed = false;
                if self.thresholds.join_gap_ms == 0 {
                    self.finalize_episode(idx, episode);
                } else {
                    self.eyes[idx].pending_open = Some(PendingOpen { end_ms, episode });
                }
            }
        } else if let Some(pending) = self.eyes[idx].pending_open {
            let gap = ts_ms.saturating_sub(pending.end_ms);
            if score >= self.thresholds.close_threshold && gap <= join_gap && old_prev.is_some() {
                // Flicker during a long blink: merge into the same episode.
                let episode = pending.episode;
                self.eyes[idx].pending_open = None;
                self.eyes[idx].closed = true;
                self.eyes[idx].start_ms = episode.start_ms;
                self.eyes[idx].peak = episode.peak.max(score);
            }
        } else if score >= self.thresholds.close_threshold {
            let start_ms = match old_prev {
                Some((pts, ps)) if ps < self.thresholds.close_threshold => {
                    interpolate_crossing((pts, ps), ts_ms, score, self.thresholds.close_threshold)
                }
                _ => ts_ms,
            };
            self.eyes[idx].closed = true;
            self.eyes[idx].start_ms = start_ms.min(ts_ms);
            self.eyes[idx].peak = score;
        }

        self.eyes[idx].prev_sample = Some((ts_ms, score));
    }

    /// Feeds one frame of closure scores and returns any classified blink events.
    pub fn update(&mut self, input: BlinkInput) -> Vec<BlinkEvent> {
        if !input.observed {
            return Vec::new();
        }
        if let Some(score) = input.left_score {
            if score.is_finite() {
                self.feed_eye(Eye::Left, input.ts_ms, score.clamp(0.0, 1.5));
            }
        }
        if let Some(score) = input.right_score {
            if score.is_finite() {
                self.feed_eye(Eye::Right, input.ts_ms, score.clamp(0.0, 1.5));
            }
        }
        let mut events = Vec::new();
        if let Some(event) = self.try_classify(input.ts_ms) {
            events.push(event);
        }
        events
    }

    fn try_classify(&mut self, _now_ms: u64) -> Option<BlinkEvent> {
        let settled = self.eyes.iter().all(|e| !e.closed && e.pending_open.is_none());
        if !settled {
            return None;
        }
        if self.group[0].is_none() && self.group[1].is_none() {
            return None;
        }
        let left = self.group[0].take();
        let right = self.group[1].take();
        self.classify(left, right)
    }

    fn classify(&mut self, left: Option<Episode>, right: Option<Episode>) -> Option<BlinkEvent> {
        let t = self.thresholds;
        match (left, right) {
            (Some(l), Some(r)) => {
                let longer = l.duration_ms.max(r.duration_ms);
                let shorter = l.duration_ms.min(r.duration_ms);
                let overlap_start = l.start_ms.max(r.start_ms);
                let overlap_end = l.end_ms.min(r.end_ms);
                let overlap = overlap_end.saturating_sub(overlap_start);
                let overlap_ratio = if longer == 0 { 0.0 } else { overlap as f32 / longer as f32 };
                let both = overlap_ratio >= t.overlap_ratio
                    && longer.saturating_sub(shorter) <= t.duration_match_ms;
                let start_ms = l.start_ms.min(r.start_ms);
                let end_ms = l.end_ms.max(r.end_ms);
                if !both {
                    // Weak-eye tolerance: a real both-eye intentional blink can
                    // produce an unbalanced pair when one eye's closure signal
                    // is noisy or barely crosses the close threshold (common
                    // with plain-RGB geometry in uneven lighting). Duration is
                    // the intent discriminator, so a pair whose longer eye held
                    // past `intent_blink_min_ms` still classifies as an
                    // intentional long blink instead of being silently
                    // discarded as asymmetric noise.
                    if longer >= t.intent_blink_min_ms {
                        return Some(BlinkEvent {
                            kind: BlinkKind::IntentionalLongBlink,
                            start_ms,
                            end_ms,
                            duration_ms: longer,
                            wink_eye: None,
                            left_ms: Some(l.duration_ms),
                            right_ms: Some(r.duration_ms),
                        });
                    }
                    return Some(BlinkEvent {
                        kind: BlinkKind::AsymmetricNoisy,
                        start_ms,
                        end_ms,
                        duration_ms: longer,
                        wink_eye: None,
                        left_ms: Some(l.duration_ms),
                        right_ms: Some(r.duration_ms),
                    });
                }
                let mut kind = if longer < t.intent_blink_min_ms {
                    BlinkKind::Involuntary
                } else if longer <= t.intent_blink_max_ms {
                    BlinkKind::IntentionalLongBlink
                } else {
                    BlinkKind::Prolonged
                };
                if kind == BlinkKind::Involuntary {
                    if let Some(prev_end) = self.last_involuntary_end_ms {
                        if start_ms >= prev_end
                            && start_ms.saturating_sub(prev_end) < t.doublet_gap_ms as u64
                        {
                            kind = BlinkKind::InvoluntaryDoublet;
                        }
                    }
                }
                if matches!(kind, BlinkKind::Involuntary | BlinkKind::InvoluntaryDoublet) {
                    self.last_involuntary_end_ms = Some(end_ms);
                } else {
                    self.last_involuntary_end_ms = None;
                }
                Some(BlinkEvent {
                    kind,
                    start_ms,
                    end_ms,
                    duration_ms: longer,
                    wink_eye: None,
                    left_ms: Some(l.duration_ms),
                    right_ms: Some(r.duration_ms),
                })
            }
            (Some(l), None) => Some(Self::single_eye_event(l, t)),
            (None, Some(r)) => Some(Self::single_eye_event(r, t)),
            (None, None) => None,
        }
    }

    fn single_eye_event(episode: Episode, t: BlinkThresholds) -> BlinkEvent {
        let is_wink = episode.duration_ms >= t.wink_min_ms;
        BlinkEvent {
            kind: if is_wink { BlinkKind::Wink } else { BlinkKind::AsymmetricNoisy },
            start_ms: episode.start_ms,
            end_ms: episode.end_ms,
            duration_ms: episode.duration_ms,
            wink_eye: if is_wink { Some(episode.eye) } else { None },
            left_ms: if episode.eye == Eye::Left { Some(episode.duration_ms) } else { None },
            right_ms: if episode.eye == Eye::Right { Some(episode.duration_ms) } else { None },
        }
    }
}
