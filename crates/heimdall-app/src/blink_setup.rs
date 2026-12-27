//! Guided per-user blink setup routine (`docs/04-blink-and-intent.md` §8):
//! baseline natural blinks → long-blink trials → optional wink trials →
//! computed thresholds and an [`IntentProfile`].

use crate::profile_store::{now_rfc3339, IntentProfile};
use heimdall_core::blink::{BlinkEvent, BlinkInput, BlinkKind, BlinkThresholds, BlinkTracker};
use serde::{Deserialize, Serialize};

/// Tuning for the blink setup routine.
#[derive(Debug, Clone, PartialEq)]
pub struct BlinkSetupParams {
    pub baseline_ms: u64,
    pub long_blink_trials: u32,
    pub wink_trials: u32,
    pub enable_wink: bool,
    pub thresholds: BlinkThresholds,
}

impl Default for BlinkSetupParams {
    fn default() -> Self {
        Self {
            baseline_ms: 5_000,
            long_blink_trials: 3,
            wink_trials: 3,
            enable_wink: true,
            thresholds: BlinkThresholds::default(),
        }
    }
}

/// Phase of the blink setup routine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlinkSetupPhase {
    Idle,
    Baseline,
    LongBlinkTrials,
    WinkTrials,
    Done,
}

/// Events emitted while driving the setup routine.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BlinkSetupEvent {
    PhaseChanged {
        phase: BlinkSetupPhase,
        ts_ms: u64,
        instruction: String,
    },
    TrialStarted {
        phase: BlinkSetupPhase,
        trial: u32,
        total: u32,
        ts_ms: u64,
        instruction: String,
    },
    TrialCompleted {
        phase: BlinkSetupPhase,
        trial: u32,
        total: u32,
        duration_ms: u32,
        accepted: bool,
        ts_ms: u64,
    },
    Completed {
        dwell_only: bool,
        wink_passed: bool,
        intent_blink_min_ms: u32,
        ts_ms: u64,
    },
    Failed {
        reason: String,
        ts_ms: u64,
    },
}

fn median_u32(sorted: &[u32]) -> Option<u32> {
    if sorted.is_empty() {
        return None;
    }
    let mid = sorted.len() / 2;
    if sorted.len() % 2 == 0 {
        Some((sorted[mid - 1] + sorted[mid]) / 2)
    } else {
        Some(sorted[mid])
    }
}

fn percentile_u32(sorted: &[u32], percentile: f32) -> Option<u32> {
    if sorted.is_empty() {
        return None;
    }
    let p = percentile.clamp(0.0, 1.0) as f64;
    let idx = (((p * sorted.len() as f64).ceil()) as usize).saturating_sub(1);
    Some(sorted[idx.min(sorted.len() - 1)])
}

fn is_both_eye(event: &BlinkEvent) -> bool {
    matches!(
        event.kind,
        BlinkKind::Involuntary
            | BlinkKind::InvoluntaryDoublet
            | BlinkKind::IntentionalLongBlink
            | BlinkKind::Prolonged
    )
}

/// State machine for the guided blink routine.
pub struct BlinkSetup {
    params: BlinkSetupParams,
    phase: BlinkSetupPhase,
    tracker: BlinkTracker,
    started_ms: Option<u64>,
    natural_durations: Vec<u32>,
    trials_done: u32,
    trial_durations: Vec<u32>,
    wink_done: u32,
    wink_failures: u32,
    wink_durations: Vec<u32>,
    result: Option<IntentProfile>,
    failure: Option<String>,
}

impl BlinkSetup {
    pub fn new(params: BlinkSetupParams) -> Self {
        let tracker = BlinkTracker::new(params.thresholds);
        Self {
            params,
            phase: BlinkSetupPhase::Idle,
            tracker,
            started_ms: None,
            natural_durations: Vec::new(),
            trials_done: 0,
            trial_durations: Vec::new(),
            wink_done: 0,
            wink_failures: 0,
            wink_durations: Vec::new(),
            result: None,
            failure: None,
        }
    }

    pub fn phase(&self) -> BlinkSetupPhase {
        self.phase
    }

    pub fn result(&self) -> Option<&IntentProfile> {
        self.result.as_ref()
    }

    pub fn failure(&self) -> Option<&str> {
        self.failure.as_deref()
    }

    pub fn is_done(&self) -> bool {
        self.phase == BlinkSetupPhase::Done
    }

    /// Starts (or restarts) the routine at `ts_ms`.
    pub fn start(&mut self, ts_ms: u64) -> Vec<BlinkSetupEvent> {
        self.phase = BlinkSetupPhase::Baseline;
        self.tracker = BlinkTracker::new(self.params.thresholds);
        self.started_ms = Some(ts_ms);
        self.natural_durations.clear();
        self.trials_done = 0;
        self.trial_durations.clear();
        self.wink_done = 0;
        self.wink_failures = 0;
        self.wink_durations.clear();
        self.result = None;
        self.failure = None;
        vec![BlinkSetupEvent::PhaseChanged {
            phase: BlinkSetupPhase::Baseline,
            ts_ms,
            instruction: "Look at the screen and blink normally for five seconds.".into(),
        }]
    }

    pub fn abort(&mut self) {
        if self.phase != BlinkSetupPhase::Done {
            self.phase = BlinkSetupPhase::Done;
            self.failure = Some("blink setup aborted".into());
            self.result = None;
        }
    }

    fn begin_long_blink_phase(&mut self, ts_ms: u64, events: &mut Vec<BlinkSetupEvent>) {
        self.phase = BlinkSetupPhase::LongBlinkTrials;
        self.tracker = BlinkTracker::new(self.params.thresholds);
        self.trials_done = 0;
        let total = self.params.long_blink_trials.max(1);
        events.push(BlinkSetupEvent::PhaseChanged {
            phase: BlinkSetupPhase::LongBlinkTrials,
            ts_ms,
            instruction:
                "Close both eyes firmly for about half a second, then open. Repeat three times."
                    .into(),
        });
        events.push(BlinkSetupEvent::TrialStarted {
            phase: BlinkSetupPhase::LongBlinkTrials,
            trial: 1,
            total,
            ts_ms,
            instruction: "Trial 1 of 3: close both eyes, hold, open.".into(),
        });
    }

    fn begin_wink_phase(&mut self, ts_ms: u64, events: &mut Vec<BlinkSetupEvent>) {
        if !self.params.enable_wink {
            self.finish(ts_ms, events);
            return;
        }
        self.phase = BlinkSetupPhase::WinkTrials;
        self.tracker = BlinkTracker::new(self.params.thresholds);
        self.wink_done = 0;
        self.wink_failures = 0;
        let total = self.params.wink_trials.max(1);
        events.push(BlinkSetupEvent::PhaseChanged {
            phase: BlinkSetupPhase::WinkTrials,
            ts_ms,
            instruction: "Close one eye only, hold briefly, then open. Keep the other eye open."
                .into(),
        });
        events.push(BlinkSetupEvent::TrialStarted {
            phase: BlinkSetupPhase::WinkTrials,
            trial: 1,
            total,
            ts_ms,
            instruction: "Wink trial 1 of 3.".into(),
        });
    }

    fn finish(&mut self, ts_ms: u64, events: &mut Vec<BlinkSetupEvent>) {
        let mut natural_sorted = self.natural_durations.clone();
        natural_sorted.sort_unstable();
        let natural_median = median_u32(&natural_sorted);
        let natural_p99 = percentile_u32(&natural_sorted, 0.99);

        let mut trial_sorted = self.trial_durations.clone();
        trial_sorted.sort_unstable();
        let trial_median = median_u32(&trial_sorted);

        let safety_floor = natural_p99.map(|p| p.saturating_add(60)).unwrap_or(0);
        let trial_base = trial_median.map(|t| t.saturating_sub(150)).unwrap_or(450);
        let intent_min = trial_base.max(safety_floor).clamp(350, 700);
        let dwell_only = trial_median.is_none()
            || trial_median.unwrap_or(0) < 350
            || safety_floor > 700
            || self.trial_durations.is_empty();

        let mut thresholds = self.params.thresholds;
        thresholds.intent_blink_min_ms = intent_min;

        let wink_passed = self.params.enable_wink
            && self.wink_failures == 0
            && self.wink_durations.len() as u32 >= self.params.wink_trials
            && !self.wink_durations.is_empty();

        let profile = IntentProfile {
            schema_version: 1,
            created_at: now_rfc3339(),
            thresholds,
            ear_open_baseline: None,
            natural_blink_median_ms: natural_median,
            natural_blink_p99_ms: natural_p99,
            trial_durations_ms: self.trial_durations.clone(),
            wink_passed,
            dwell_only,
            notes: Some(format!(
                "baseline blinks: {}, wink passed: {}",
                self.natural_durations.len(),
                wink_passed
            )),
        };
        self.result = Some(profile);
        self.phase = BlinkSetupPhase::Done;
        events.push(BlinkSetupEvent::Completed {
            dwell_only,
            wink_passed,
            intent_blink_min_ms: intent_min,
            ts_ms,
        });
    }

    /// Feeds one frame of closure scores (left/right in `[0, 1]`) and time.
    pub fn update(
        &mut self,
        ts_ms: u64,
        left_score: Option<f32>,
        right_score: Option<f32>,
        observed: bool,
    ) -> Vec<BlinkSetupEvent> {
        let mut events = Vec::new();
        if matches!(self.phase, BlinkSetupPhase::Idle | BlinkSetupPhase::Done) {
            return events;
        }
        let detected = self.tracker.update(BlinkInput { ts_ms, left_score, right_score, observed });

        match self.phase {
            BlinkSetupPhase::Baseline => {
                for event in &detected {
                    if is_both_eye(event) {
                        self.natural_durations.push(event.duration_ms);
                    }
                }
                let elapsed = ts_ms.saturating_sub(self.started_ms.unwrap_or(ts_ms));
                if elapsed >= self.params.baseline_ms {
                    self.begin_long_blink_phase(ts_ms, &mut events);
                }
            }
            BlinkSetupPhase::LongBlinkTrials => {
                for event in &detected {
                    if !is_both_eye(event) || event.duration_ms < 300 {
                        continue;
                    }
                    self.trials_done += 1;
                    self.trial_durations.push(event.duration_ms);
                    let total = self.params.long_blink_trials.max(1);
                    events.push(BlinkSetupEvent::TrialCompleted {
                        phase: BlinkSetupPhase::LongBlinkTrials,
                        trial: self.trials_done,
                        total,
                        duration_ms: event.duration_ms,
                        accepted: true,
                        ts_ms,
                    });
                    if self.trials_done >= total {
                        self.begin_wink_phase(ts_ms, &mut events);
                        break;
                    }
                    events.push(BlinkSetupEvent::TrialStarted {
                        phase: BlinkSetupPhase::LongBlinkTrials,
                        trial: self.trials_done + 1,
                        total,
                        ts_ms,
                        instruction: format!(
                            "Trial {} of {}: close both eyes, hold, open.",
                            self.trials_done + 1,
                            total
                        ),
                    });
                }
            }
            BlinkSetupPhase::WinkTrials => {
                let total = self.params.wink_trials.max(1);
                for event in &detected {
                    let outcome: Option<(u32, bool)> = match event.kind {
                        BlinkKind::Wink => {
                            if event.duration_ms >= 300 {
                                Some((event.duration_ms, true))
                            } else {
                                Some((event.duration_ms, false))
                            }
                        }
                        BlinkKind::Involuntary
                        | BlinkKind::InvoluntaryDoublet
                        | BlinkKind::IntentionalLongBlink
                        | BlinkKind::Prolonged => {
                            if event.duration_ms >= 300 {
                                Some((event.duration_ms, false))
                            } else {
                                None
                            }
                        }
                        BlinkKind::AsymmetricNoisy => {
                            if event.duration_ms >= 300 {
                                Some((event.duration_ms, false))
                            } else {
                                None
                            }
                        }
                    };
                    let Some((duration_ms, accepted)) = outcome else {
                        continue;
                    };
                    self.wink_done += 1;
                    if accepted {
                        self.wink_durations.push(duration_ms);
                    } else {
                        self.wink_failures += 1;
                    }
                    events.push(BlinkSetupEvent::TrialCompleted {
                        phase: BlinkSetupPhase::WinkTrials,
                        trial: self.wink_done,
                        total,
                        duration_ms,
                        accepted,
                        ts_ms,
                    });
                    if self.wink_done >= total {
                        self.finish(ts_ms, &mut events);
                        break;
                    }
                    events.push(BlinkSetupEvent::TrialStarted {
                        phase: BlinkSetupPhase::WinkTrials,
                        trial: self.wink_done + 1,
                        total,
                        ts_ms,
                        instruction: format!("Wink trial {} of {}.", self.wink_done + 1, total),
                    });
                }
            }
            BlinkSetupPhase::Idle | BlinkSetupPhase::Done => {}
        }
        events
    }
}
