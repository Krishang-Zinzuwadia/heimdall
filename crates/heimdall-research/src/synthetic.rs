//! Deterministic synthetic stream generator for replay, tests, and CLI demos.
//!
//! Produces per-frame gaze positions (with seeded Gaussian noise and a fixed
//! bias), blink/wink closure scores, face-loss and quality-drop windows, plus
//! ground-truth targets and instructed gestures.

use crate::replay::{
    CameraMeta, DisplayMeta, FrameSourceDesc, GroundTruthTarget, InstructedGesture,
    InstructedGestureKind, ModelMeta, ReplaySession, REPLAY_SCHEMA_VERSION,
};
use heimdall_core::blink::Eye;
use heimdall_core::tracker::DisplayRect;
use serde::{Deserialize, Serialize};

/// Small deterministic PRNG (SplitMix64) so synthetic data is reproducible
/// without external crates.
#[derive(Debug, Clone, Copy)]
pub struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    pub fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform float in `[0, 1)`.
    pub fn next_f32(&mut self) -> f32 {
        ((self.next_u64() >> 40) as f32) / ((1u64 << 24) as f32)
    }

    /// Standard normal sample via Box-Muller.
    pub fn next_normal(&mut self) -> f32 {
        let u1 = self.next_f32().max(1e-7);
        let u2 = self.next_f32();
        (-2.0 * u1.ln()).sqrt() * (2.0 * std::f32::consts::PI * u2).cos()
    }
}

/// One scripted event on the synthetic timeline.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SyntheticEvent {
    /// Gaze moves to screen position `(x, y)` and stays there until the next Fixate.
    Fixate { at_ms: u64, x: f32, y: f32 },
    /// Both-eye closure for `duration_ms`.
    Blink { at_ms: u64, duration_ms: u32 },
    /// Single-eye closure for `duration_ms`.
    Wink { at_ms: u64, duration_ms: u32, eye: Eye },
    /// Face disappears from the frame for `duration_ms`.
    FaceLost { at_ms: u64, duration_ms: u32 },
    /// Frames become unusable quality for `duration_ms`.
    QualityDrop { at_ms: u64, duration_ms: u32 },
}

/// Synthetic generator settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SyntheticConfig {
    pub seed: u64,
    pub duration_ms: u64,
    pub fps: u32,
    pub display: DisplayRect,
    pub pixels_per_degree: f32,
    pub gaze_noise_deg: f32,
    pub bias_px: [f32; 2],
    pub events: Vec<SyntheticEvent>,
}

impl SyntheticConfig {
    /// A 12-second demo script covering fixations, blinks, wink, prolonged closure,
    /// and a face-loss window (used by the CLI and fixtures).
    pub fn demo() -> Self {
        Self {
            seed: 1,
            duration_ms: 12_000,
            fps: 30,
            display: DisplayRect { id: 0, x: 0.0, y: 0.0, w: 1920.0, h: 1080.0 },
            pixels_per_degree: 38.0,
            gaze_noise_deg: 0.35,
            bias_px: [12.0, -8.0],
            events: vec![
                SyntheticEvent::Fixate { at_ms: 0, x: 480.0, y: 270.0 },
                SyntheticEvent::Blink { at_ms: 1_500, duration_ms: 120 },
                SyntheticEvent::Fixate { at_ms: 3_000, x: 1_440.0, y: 810.0 },
                SyntheticEvent::Blink { at_ms: 4_500, duration_ms: 650 },
                SyntheticEvent::Fixate { at_ms: 6_000, x: 960.0, y: 540.0 },
                SyntheticEvent::Blink { at_ms: 7_500, duration_ms: 1_300 },
                SyntheticEvent::Wink { at_ms: 9_000, duration_ms: 420, eye: Eye::Left },
                SyntheticEvent::FaceLost { at_ms: 10_500, duration_ms: 400 },
            ],
        }
    }
}

/// One generated frame of synthetic observations.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SyntheticFrame {
    pub ts_ms: u64,
    pub gaze_x: f32,
    pub gaze_y: f32,
    pub left_score: f32,
    pub right_score: f32,
    pub face_present: bool,
    pub quality_ok: bool,
}

/// Generated synthetic session with frames and timeline annotations.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SyntheticSession {
    pub config: SyntheticConfig,
    pub frames: Vec<SyntheticFrame>,
    pub targets: Vec<GroundTruthTarget>,
    pub gestures: Vec<InstructedGesture>,
}

fn within(t_ms: u64, at_ms: u64, duration_ms: u32) -> bool {
    t_ms >= at_ms && t_ms < at_ms.saturating_add(duration_ms as u64)
}

/// Generates frames and annotations deterministically from `config`.
pub fn generate(config: &SyntheticConfig) -> SyntheticSession {
    let fps = config.fps.max(1);
    let interval_ms = 1000.0 / fps as f32;
    let frame_count = if config.duration_ms == 0 {
        0
    } else {
        ((config.duration_ms as f32 / interval_ms).floor() as u64) + 1
    };

    let mut events = config.events.clone();
    events.sort_by_key(|event| match event {
        SyntheticEvent::Fixate { at_ms, .. }
        | SyntheticEvent::Blink { at_ms, .. }
        | SyntheticEvent::Wink { at_ms, .. }
        | SyntheticEvent::FaceLost { at_ms, .. }
        | SyntheticEvent::QualityDrop { at_ms, .. } => *at_ms,
    });

    let fixations: Vec<(u64, f32, f32)> = events
        .iter()
        .filter_map(|event| match event {
            SyntheticEvent::Fixate { at_ms, x, y } => Some((*at_ms, *x, *y)),
            _ => None,
        })
        .collect();

    let mut targets = Vec::new();
    for (idx, (at_ms, x, y)) in fixations.iter().enumerate() {
        targets.push(GroundTruthTarget::labelled(*at_ms, *x, *y, format!("fixation-{idx}")));
    }

    let mut gestures = Vec::new();
    for event in &events {
        match event {
            SyntheticEvent::Blink { at_ms, duration_ms } => {
                let kind = if *duration_ms < 450 {
                    Some(InstructedGestureKind::InvoluntaryBlink)
                } else if *duration_ms <= 1200 {
                    Some(InstructedGestureKind::LongBlinkClick)
                } else {
                    Some(InstructedGestureKind::ProlongedClosure)
                };
                if let Some(kind) = kind {
                    let target = gaze_at(&fixations, *at_ms, config);
                    gestures.push(InstructedGesture {
                        start_ms: *at_ms,
                        end_ms: at_ms.saturating_add(*duration_ms as u64),
                        kind,
                        x: Some(target.0),
                        y: Some(target.1),
                    });
                }
            }
            SyntheticEvent::Wink { at_ms, duration_ms, .. } => {
                let target = gaze_at(&fixations, *at_ms, config);
                gestures.push(InstructedGesture {
                    start_ms: *at_ms,
                    end_ms: at_ms.saturating_add(*duration_ms as u64),
                    kind: InstructedGestureKind::WinkRightClick,
                    x: Some(target.0),
                    y: Some(target.1),
                });
            }
            _ => {}
        }
    }

    let mut rng = SplitMix64::new(config.seed);
    let noise_px = config.gaze_noise_deg * config.pixels_per_degree;
    let mut frames = Vec::with_capacity(frame_count as usize);

    for i in 0..frame_count {
        let ts_ms = (i as f32 * interval_ms).round() as u64;
        let (target_x, target_y) = gaze_at(&fixations, ts_ms, config);
        let noise_x = rng.next_normal() * noise_px;
        let noise_y = rng.next_normal() * noise_px;
        let mut gaze_x = target_x + config.bias_px[0] + noise_x;
        let mut gaze_y = target_y + config.bias_px[1] + noise_y;
        gaze_x = gaze_x.clamp(config.display.x, config.display.x + config.display.w - 1.0);
        gaze_y = gaze_y.clamp(config.display.y, config.display.y + config.display.h - 1.0);

        let mut left_score = 0.0_f32;
        let mut right_score = 0.0_f32;
        let mut face_present = true;
        let mut quality_ok = true;

        for event in &events {
            match event {
                SyntheticEvent::Blink { at_ms, duration_ms } => {
                    if within(ts_ms, *at_ms, *duration_ms) {
                        left_score = 1.0;
                        right_score = 1.0;
                    }
                }
                SyntheticEvent::Wink { at_ms, duration_ms, eye } => {
                    if within(ts_ms, *at_ms, *duration_ms) {
                        match eye {
                            Eye::Left => left_score = 1.0,
                            Eye::Right => right_score = 1.0,
                        }
                    }
                }
                SyntheticEvent::FaceLost { at_ms, duration_ms } => {
                    if within(ts_ms, *at_ms, *duration_ms) {
                        face_present = false;
                        quality_ok = false;
                    }
                }
                SyntheticEvent::QualityDrop { at_ms, duration_ms } => {
                    if within(ts_ms, *at_ms, *duration_ms) {
                        quality_ok = false;
                    }
                }
                SyntheticEvent::Fixate { .. } => {}
            }
        }

        frames.push(SyntheticFrame {
            ts_ms,
            gaze_x,
            gaze_y,
            left_score,
            right_score,
            face_present,
            quality_ok,
        });
    }

    SyntheticSession { config: config.clone(), frames, targets, gestures }
}

fn gaze_at(fixations: &[(u64, f32, f32)], ts_ms: u64, config: &SyntheticConfig) -> (f32, f32) {
    let mut current = fixations.first().map(|(_, x, y)| (*x, *y)).unwrap_or((
        config.display.x + config.display.w / 2.0,
        config.display.y + config.display.h / 2.0,
    ));
    for (at_ms, x, y) in fixations {
        if *at_ms <= ts_ms {
            current = (*x, *y);
        } else {
            break;
        }
    }
    current
}

impl SyntheticSession {
    /// Converts this synthetic session into a replay description (frames are
    /// generated on the fly by the replay runner from `SyntheticConfig`).
    pub fn to_replay(&self, session_id: &str) -> ReplaySession {
        ReplaySession {
            schema_version: REPLAY_SCHEMA_VERSION,
            session_id: session_id.to_string(),
            recorded_at: "1970-01-01T00:00:00Z".to_string(),
            app_version: env!("CARGO_PKG_VERSION").to_string(),
            display: DisplayMeta {
                id: self.config.display.id,
                name: "synthetic-display".into(),
                rect: self.config.display,
                scale: 1.0,
                viewing_distance_cm: 60.0,
                pixels_per_degree: self.config.pixels_per_degree,
            },
            camera: CameraMeta { name: "synthetic".into(), id: "synthetic".into() },
            model: ModelMeta { id: "synthetic".into(), version: "0".into() },
            conditions: "synthetic".into(),
            participant_id: None,
            consent: true,
            targets: self.targets.clone(),
            gestures: self.gestures.clone(),
            frame_source: FrameSourceDesc {
                kind: "synthetic".into(),
                path: String::new(),
                fps: self.config.fps,
                frame_count: self.frames.len() as u32,
                width: self.config.display.w.round().max(1.0) as u32,
                height: self.config.display.h.round().max(1.0) as u32,
            },
        }
    }
}
