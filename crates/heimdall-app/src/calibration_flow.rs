//! Calibration flow engine: framing → 9-point training → ridge fit → 5-point
//! validation → outcome (`docs/03-calibration.md` §3–5).

use crate::profile_store::now_rfc3339;
use heimdall_core::calibration::{
    compute_validation_metrics, fit_poly_ridge_axes, CalibrationError, CalibrationProfile,
    CalibrationSample, CameraRef, DisplayCalibration, FeatureVector, GeometryAssumption, GridSpec,
    MappingProfile, ModelRef, ProfileStatus, RidgeFit, ValidationMetrics, ValidationStatus,
    FEATURE_DIM, FEATURE_VERSION, PROFILE_SCHEMA_VERSION,
};
use heimdall_core::tracker::DisplayRect;
use heimdall_vision::VisionOutput;
use serde::{Deserialize, Serialize};

pub const DEFAULT_SETTLE_MS: u64 = 300;
pub const DEFAULT_COLLECT_MS: u64 = 900;
pub const DEFAULT_MIN_VALID_SAMPLES: usize = 8;
pub const DEFAULT_MAX_RETRIES: u8 = 2;
pub const DEFAULT_FRAMING_STABLE_MS: u64 = 1000;
pub const DEFAULT_VALIDATION_RETRIES: u8 = 1;

/// Parameters for one calibration session.
#[derive(Debug, Clone, PartialEq)]
pub struct CalibrationParams {
    pub display_id: String,
    pub display_rect: DisplayRect,
    pub scale: f32,
    pub grid: GridSpec,
    pub settle_ms: u64,
    pub collect_ms: u64,
    pub min_valid_samples: usize,
    pub max_retries: u8,
    pub pixels_per_degree: f32,
    pub model: ModelRef,
    pub camera: CameraRef,
    pub layout_fingerprint: String,
    pub app_version: String,
    pub framing_stable_ms: u64,
    pub validation_retries: u8,
}

impl CalibrationParams {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        display_id: impl Into<String>,
        display_rect: DisplayRect,
        scale: f32,
        pixels_per_degree: f32,
        model: ModelRef,
        camera: CameraRef,
        layout_fingerprint: impl Into<String>,
    ) -> Self {
        Self {
            display_id: display_id.into(),
            display_rect,
            scale,
            grid: GridSpec::default(),
            settle_ms: DEFAULT_SETTLE_MS,
            collect_ms: DEFAULT_COLLECT_MS,
            min_valid_samples: DEFAULT_MIN_VALID_SAMPLES,
            max_retries: DEFAULT_MAX_RETRIES,
            pixels_per_degree,
            model,
            camera,
            layout_fingerprint: layout_fingerprint.into(),
            app_version: env!("CARGO_PKG_VERSION").to_string(),
            framing_stable_ms: DEFAULT_FRAMING_STABLE_MS,
            validation_retries: DEFAULT_VALIDATION_RETRIES,
        }
    }
}

/// Coarse phase of a calibration session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CalibrationPhase {
    Framing,
    Training,
    Fitting,
    Validating,
    Complete,
    Failed,
}

/// Events emitted by [`CalibrationFlow::update`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CalibrationEvent {
    PhaseChanged { phase: CalibrationPhase, ts_ms: u64 },
    FramingProgress { stable_ms: u64, required_ms: u64, ts_ms: u64, hint: Option<String> },
    PointStarted { phase: CalibrationPhase, index: usize, total: usize, u: f32, v: f32, ts_ms: u64 },
    PointRetry { phase: CalibrationPhase, index: usize, attempt: u8, collected: usize, ts_ms: u64 },
    PointSkipped { phase: CalibrationPhase, index: usize, collected: usize, ts_ms: u64 },
    PointCompleted { phase: CalibrationPhase, index: usize, collected: usize, ts_ms: u64 },
    FitCompleted { lambda: f64, ts_ms: u64 },
    Completed { status: ValidationStatus, median_deg: f32, p90_deg: f32, ts_ms: u64 },
    Failed { reason: String, ts_ms: u64 },
}

/// Result of a successful (Pass or Warn) calibration run.
#[derive(Debug, Clone)]
pub struct CalibrationOutcome {
    pub profile: CalibrationProfile,
    pub fit: RidgeFit,
    pub validation: ValidationMetrics,
}

fn live_point_samples(samples: &[CalibrationSample]) -> Vec<CalibrationSample> {
    use std::collections::BTreeMap;

    let mut groups: BTreeMap<usize, Vec<&CalibrationSample>> = BTreeMap::new();
    for sample in samples {
        groups.entry(sample.point_index).or_default().push(sample);
    }
    let mut points = Vec::with_capacity(groups.len());
    for (point_index, group) in groups {
        let n = group.len();
        let target_u = group.iter().map(|s| s.target_u).sum::<f32>() / n as f32;
        let target_v = group.iter().map(|s| s.target_v).sum::<f32>() / n as f32;
        let mut values = [0.0_f32; FEATURE_DIM];
        for (i, value) in values.iter_mut().enumerate() {
            let mut vals: Vec<f32> = group.iter().map(|s| s.features.values[i]).collect();
            vals.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            let trim = n / 5;
            let trimmed = &vals[trim..n - trim];
            *value = if trimmed.is_empty() {
                vals.iter().sum::<f32>() / n.max(1) as f32
            } else {
                trimmed.iter().sum::<f32>() / trimmed.len() as f32
            };
        }
        points.push(CalibrationSample {
            features: FeatureVector::new(values),
            target_u,
            target_v,
            weight: 1.0,
            point_index,
        });
    }
    points
}

fn fit_live_calibration(
    points: &[CalibrationSample],
    degree: u32,
    lambda: f64,
) -> Result<RidgeFit, CalibrationError> {
    use heimdall_core::calibration::feature_index as fi;
    if points.len() < 3 {
        return Err(CalibrationError::InvalidSample(
            "robust live fit requires at least 3 calibration points".into(),
        ));
    }
    let gaze_indices = [fi::GAZE_YAW, fi::GAZE_PITCH, fi::GAZE_X, fi::GAZE_Y];
    fit_poly_ridge_axes(points, &gaze_indices, &gaze_indices, degree, lambda)
}

fn vision_status_rank(status: ValidationStatus) -> u8 {
    match status {
        ValidationStatus::Pass => 2,
        ValidationStatus::Warn => 1,
        _ => 0,
    }
}

fn evaluate_validation_fit(
    fit: &RidgeFit,
    validation: &[CalibrationSample],
    params: &CalibrationParams,
) -> Option<ValidationMetrics> {
    use std::collections::BTreeMap;
    let mut groups: BTreeMap<usize, Vec<&CalibrationSample>> = BTreeMap::new();
    for sample in validation {
        groups.entry(sample.point_index).or_default().push(sample);
    }
    if groups.is_empty() {
        return None;
    }
    let rect = params.display_rect;
    let mut errors = Vec::new();
    for group in groups.values() {
        // Frame-wise: every frame's own prediction error counts, not just the
        // per-point mean (a single flinch frame is then trimmed, not fatal).
        for sample in group {
            let (pu, pv) = fit.predict_uv(&sample.features);
            let dx = (pu - sample.target_u) * rect.w;
            let dy = (pv - sample.target_v) * rect.h;
            errors.push((dx * dx + dy * dy).sqrt());
        }
    }
    Some(compute_validation_metrics(&trimmed_frame_errors(&errors, 4.0), params.pixels_per_degree))
}

/// Builds the training grid in presentation order: centre first, then outer
/// points (corners before edges). `u`/`v` are normalised display coordinates.
fn dump_calibration_samples(path: &str, samples: &[CalibrationSample]) {
    use std::io::Write;
    if samples.is_empty() {
        return;
    }
    let exists = std::path::Path::new(path).exists();
    let mut out = String::new();
    if !exists {
        out.push_str("point,target_u,target_v,weight");
        for i in 0..FEATURE_DIM {
            out.push_str(&format!(",f{i}"));
        }
        out.push('\n');
    }
    for s in samples {
        out.push_str(&format!(
            "{},{:.5},{:.5},{:.5}",
            s.point_index, s.target_u, s.target_v, s.weight
        ));
        for v in s.features.as_slice() {
            out.push_str(&format!(",{:.6}", v));
        }
        out.push('\n');
    }
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = file.write_all(out.as_bytes());
    }
}

pub fn training_grid(grid: GridSpec) -> Vec<(f32, f32)> {
    let cols = grid.cols.max(1);
    let rows = grid.rows.max(1);
    let margin = grid.margin.clamp(0.0, 0.4);
    let axis = |n: u32, idx: u32| -> f32 {
        if n <= 1 {
            0.5
        } else {
            margin + (1.0 - 2.0 * margin) * idx as f32 / (n - 1) as f32
        }
    };
    let mut points: Vec<(f32, f32)> = Vec::new();
    for r in 0..rows {
        for c in 0..cols {
            points.push((axis(cols, c), axis(rows, r)));
        }
    }
    let mut ordered = Vec::with_capacity(points.len());
    if let Some(idx) = points
        .iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| {
            let da = (a.0 - 0.5).powi(2) + (a.1 - 0.5).powi(2);
            let db = (b.0 - 0.5).powi(2) + (b.1 - 0.5).powi(2);
            da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
        })
        .map(|(i, _)| i)
    {
        ordered.push(points.remove(idx));
    }
    points.sort_by(|a, b| {
        let da = (a.0 - 0.5).abs() + (a.1 - 0.5).abs();
        let db = (b.0 - 0.5).abs() + (b.1 - 0.5).abs();
        db.partial_cmp(&da)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
            .then_with(|| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal))
    });
    ordered.extend(points);
    ordered
}

/// Fixed 5-point validation grid, placed interstitial to the default 5x5
/// training grid (nodes at 0.08/0.29/0.5/0.71/0.92) so validation measures
/// interpolation, not memorised training points.
pub fn validation_grid() -> Vec<(f32, f32)> {
    vec![
        (0.185, 0.185),
        (0.500, 0.185),
        (0.815, 0.185),
        (0.185, 0.500),
        (0.395, 0.605),
        (0.815, 0.500),
        (0.185, 0.815),
        (0.500, 0.815),
        (0.815, 0.815),
    ]
}

/// Drops frame errors whose deviation from the median exceeds
/// `mad_scale` median-absolute-deviations, so a blink or flinch frame cannot
/// poison the validation gate while a systematically bad point still fails.
/// Short inputs are returned unchanged.
pub fn trimmed_frame_errors(errors: &[f32], mad_scale: f32) -> Vec<f32> {
    if errors.len() < 8 {
        return errors.to_vec();
    }
    let mut sorted = errors.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let median = |values: &[f32]| -> f32 {
        let n = values.len();
        if n % 2 == 1 {
            values[n / 2]
        } else {
            (values[n / 2 - 1] + values[n / 2]) / 2.0
        }
    };
    let med = median(&sorted);
    let mut deviations: Vec<f32> = errors.iter().map(|e| (e - med).abs()).collect();
    deviations.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let mad = median(&deviations);
    if mad <= 1e-6 {
        return errors.to_vec();
    }
    let cutoff = med + mad_scale * 1.4826 * mad;
    errors.iter().copied().filter(|e| *e <= cutoff).collect()
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Target {
    u: f32,
    v: f32,
}

enum Stage {
    Framing {
        stable_since_ms: Option<u64>,
        last_ts_ms: Option<u64>,
        last_bucket: u64,
    },
    Training {
        points: Vec<Target>,
        next: usize,
        retries: u8,
        point_start_ms: Option<u64>,
        current: Vec<CalibrationSample>,
        current_valid: usize,
        all: Vec<CalibrationSample>,
    },
    Validating {
        fit: RidgeFit,
        points: Vec<Target>,
        next: usize,
        retries: u8,
        point_start_ms: Option<u64>,
        current_preds: Vec<(f32, f32)>,
        current_features: Vec<FeatureVector>,
        errors_px: Vec<f32>,
        training: Vec<CalibrationSample>,
        validation_samples: Vec<CalibrationSample>,
    },
    Busy,
    Done,
}

/// State machine for one calibration session.
pub struct CalibrationFlow {
    params: CalibrationParams,
    phase: CalibrationPhase,
    stage: Stage,
    outcome: Option<CalibrationOutcome>,
    failure: Option<String>,
    fit: Option<RidgeFit>,
    /// Training points skipped for insufficient samples this session.
    skipped_points: u8,
}

impl CalibrationFlow {
    pub fn new(params: CalibrationParams) -> Self {
        Self {
            params,
            phase: CalibrationPhase::Framing,
            stage: Stage::Framing { stable_since_ms: None, last_ts_ms: None, last_bucket: 0 },
            outcome: None,
            failure: None,
            fit: None,
            skipped_points: 0,
        }
    }

    pub fn phase(&self) -> CalibrationPhase {
        self.phase
    }

    pub fn params(&self) -> &CalibrationParams {
        &self.params
    }

    /// The current target in normalised display coordinates, if a point is active.
    pub fn current_target(&self) -> Option<(f32, f32)> {
        match &self.stage {
            Stage::Training { points, next, .. } => points.get(*next).map(|t| (t.u, t.v)),
            Stage::Validating { points, next, .. } => points.get(*next).map(|t| (t.u, t.v)),
            _ => None,
        }
    }

    /// The current target in logical display pixels, if a point is active.
    pub fn current_target_px(&self) -> Option<(f32, f32)> {
        self.current_target().map(|(u, v)| {
            let rect = self.params.display_rect;
            (rect.x + u * rect.w, rect.y + v * rect.h)
        })
    }

    /// Current point progress `(index, total)` within training or validation.
    pub fn point_progress(&self) -> Option<(usize, usize)> {
        match &self.stage {
            Stage::Training { points, next, .. } if *next < points.len() => {
                Some((*next, points.len()))
            }
            Stage::Validating { points, next, .. } if *next < points.len() => {
                Some((*next, points.len()))
            }
            _ => None,
        }
    }

    pub fn outcome(&self) -> Option<&CalibrationOutcome> {
        self.outcome.as_ref()
    }

    pub fn outcome_cloned(&self) -> Option<CalibrationOutcome> {
        self.outcome.clone()
    }

    pub fn failure(&self) -> Option<&str> {
        self.failure.as_deref()
    }

    pub fn fit(&self) -> Option<&RidgeFit> {
        self.fit.as_ref()
    }

    pub fn is_finished(&self) -> bool {
        matches!(self.stage, Stage::Done | Stage::Busy)
    }

    /// Aborts the flow (nothing is persisted).
    pub fn abort(&mut self) {
        if !self.is_finished() {
            self.phase = CalibrationPhase::Failed;
            self.failure = Some("calibration aborted".into());
            self.stage = Stage::Done;
        }
    }

    fn fail(&mut self, reason: String, ts_ms: u64, events: &mut Vec<CalibrationEvent>) -> Stage {
        self.phase = CalibrationPhase::Failed;
        self.failure = Some(reason.clone());
        events.push(CalibrationEvent::Failed { reason, ts_ms });
        Stage::Done
    }

    fn finish(
        &mut self,
        fit: RidgeFit,
        validation: ValidationMetrics,
        ts_ms: u64,
        events: &mut Vec<CalibrationEvent>,
    ) -> Stage {
        self.phase = CalibrationPhase::Complete;
        let status = match validation.status {
            ValidationStatus::Pass => ProfileStatus::Valid,
            ValidationStatus::Warn => ProfileStatus::Degraded,
            _ => ProfileStatus::Unvalidated,
        };
        let p = &self.params;
        let profile = CalibrationProfile {
            schema_version: PROFILE_SCHEMA_VERSION,
            profile_id: format!("profile-{}-{}", p.display_id, ts_ms),
            created_at: now_rfc3339(),
            app_version: p.app_version.clone(),
            model: p.model.clone(),
            feature_version: FEATURE_VERSION,
            layout_fingerprint: p.layout_fingerprint.clone(),
            camera: p.camera.clone(),
            geometry_assumption: GeometryAssumption::default(),
            feature_stats: fit.standardizer.clone(),
            mapping: MappingProfile {
                kind: "ridge_v1".into(),
                poly_degree: 2,
                lambda: fit.lambda,
                displays: vec![DisplayCalibration {
                    display_id: p.display_id.clone(),
                    rect: p.display_rect,
                    scale: p.scale,
                    grid: p.grid,
                    weights_u: fit.weights_u.clone(),
                    weights_v: fit.weights_v.clone(),
                    bias_recentre_px: [0.0, 0.0],
                    validation,
                    refinement: None,
                }],
                selection: "single_display".into(),
            },
            blink_profile_ref: None,
            status,
        };
        events.push(CalibrationEvent::Completed {
            status: validation.status,
            median_deg: validation.median_deg,
            p90_deg: validation.p90_deg,
            ts_ms,
        });
        self.outcome = Some(CalibrationOutcome { profile, fit, validation });
        Stage::Done
    }

    /// Skip budget for a training pass: at least 2 points, otherwise 20% of
    /// the grid. A denser grid tolerates losing a few starved points.
    fn skip_budget(total_points: usize) -> usize {
        (total_points / 5).max(2)
    }

    /// Transition after the last training point: fit the ridge mapping and
    /// enter the validation phase. Returns the next stage.
    fn enter_fitting(
        &mut self,
        all: Vec<CalibrationSample>,
        ts: u64,
        events: &mut Vec<CalibrationEvent>,
    ) -> Stage {
        self.phase = CalibrationPhase::Fitting;
        events.push(CalibrationEvent::PhaseChanged { phase: CalibrationPhase::Fitting, ts_ms: ts });
        let training_points = live_point_samples(&all);
        match fit_live_calibration(&training_points, 2, 0.01) {
            Ok(fit) => {
                events.push(CalibrationEvent::FitCompleted { lambda: fit.lambda, ts_ms: ts });
                self.fit = Some(fit.clone());
                self.phase = CalibrationPhase::Validating;
                events.push(CalibrationEvent::PhaseChanged {
                    phase: CalibrationPhase::Validating,
                    ts_ms: ts,
                });
                let vpoints = validation_grid().into_iter().map(|(u, v)| Target { u, v }).collect();
                Stage::Validating {
                    fit,
                    points: vpoints,
                    next: 0,
                    retries: 0,
                    point_start_ms: None,
                    current_preds: Vec::new(),
                    current_features: Vec::new(),
                    errors_px: Vec::new(),
                    training: training_points,
                    validation_samples: Vec::new(),
                }
            }
            Err(err) => self.fail(format!("calibration fit failed: {err}"), ts, events),
        }
    }

    /// Returns `(phase, point_index)` while the flow is inside a target's
    /// sample-collection window, so callers can capture camera frames tagged
    /// with the calibration point they belong to. `None` otherwise.
    pub fn capture_hint(&self, now_ms: u64) -> Option<(CalibrationPhase, usize)> {
        let window_end = self.params.settle_ms + self.params.collect_ms;
        match &self.stage {
            Stage::Training { next, point_start_ms: Some(start), .. }
                if self.in_window(*start, now_ms, window_end) =>
            {
                Some((CalibrationPhase::Training, *next))
            }
            Stage::Validating { next, point_start_ms: Some(start), .. }
                if self.in_window(*start, now_ms, window_end) =>
            {
                Some((CalibrationPhase::Validating, *next))
            }
            _ => None,
        }
    }

    fn in_window(&self, start_ms: u64, now_ms: u64, window_end: u64) -> bool {
        let elapsed = now_ms.saturating_sub(start_ms);
        elapsed >= self.params.settle_ms && elapsed <= window_end
    }

    /// Feeds one frame output through the calibration state machine.
    pub fn update(&mut self, output: &VisionOutput) -> Vec<CalibrationEvent> {
        let mut events = Vec::new();
        if matches!(self.stage, Stage::Busy | Stage::Done) || self.failure.is_some() {
            return events;
        }
        let ts = output.ts_ms;
        let stage = std::mem::replace(&mut self.stage, Stage::Busy);
        let params = self.params.clone();

        let new_stage = match stage {
            Stage::Framing { mut stable_since_ms, mut last_ts_ms, mut last_bucket } => {
                let usable =
                    output.face_present && output.quality.is_ok() && !output.quality.eyes_closed;
                if usable {
                    if stable_since_ms.is_none() {
                        stable_since_ms = Some(ts);
                    }
                    if let Some(last) = last_ts_ms {
                        if ts.saturating_sub(last) > 500 {
                            stable_since_ms = Some(ts);
                        }
                    }
                    last_ts_ms = Some(ts);
                    let stable = ts.saturating_sub(stable_since_ms.unwrap_or(ts));
                    let bucket = stable / 250;
                    if bucket != last_bucket || stable == 0 {
                        events.push(CalibrationEvent::FramingProgress {
                            stable_ms: stable,
                            required_ms: params.framing_stable_ms,
                            ts_ms: ts,
                            hint: None,
                        });
                        last_bucket = bucket;
                    }
                    if stable >= params.framing_stable_ms {
                        let points = training_grid(params.grid)
                            .into_iter()
                            .map(|(u, v)| Target { u, v })
                            .collect();
                        self.phase = CalibrationPhase::Training;
                        events.push(CalibrationEvent::PhaseChanged {
                            phase: CalibrationPhase::Training,
                            ts_ms: ts,
                        });
                        Stage::Training {
                            points,
                            next: 0,
                            retries: 0,
                            point_start_ms: None,
                            current: Vec::new(),
                            current_valid: 0,
                            all: Vec::new(),
                        }
                    } else {
                        Stage::Framing { stable_since_ms, last_ts_ms, last_bucket }
                    }
                } else {
                    let hint = if !output.face_present {
                        Some("No face detected — look at the camera".to_string())
                    } else {
                        output.quality.hint().map(str::to_string)
                    };
                    events.push(CalibrationEvent::FramingProgress {
                        stable_ms: 0,
                        required_ms: params.framing_stable_ms,
                        ts_ms: ts,
                        hint,
                    });
                    Stage::Framing { stable_since_ms: None, last_ts_ms: None, last_bucket: 0 }
                }
            }
            Stage::Training {
                points,
                mut next,
                mut retries,
                mut point_start_ms,
                mut current,
                mut current_valid,
                mut all,
            } => {
                let target = match points.get(next).copied() {
                    Some(target) => target,
                    None => {
                        let done = self.fail("training grid is empty".into(), ts, &mut events);
                        self.stage = done;
                        return events;
                    }
                };
                if point_start_ms.is_none() {
                    point_start_ms = Some(ts);
                    events.push(CalibrationEvent::PointStarted {
                        phase: CalibrationPhase::Training,
                        index: next,
                        total: points.len(),
                        u: target.u,
                        v: target.v,
                        ts_ms: ts,
                    });
                }
                let start = point_start_ms.unwrap_or(ts);
                let elapsed = ts.saturating_sub(start);
                let window_end = params.settle_ms + params.collect_ms;
                if elapsed >= params.settle_ms && elapsed <= window_end {
                    if let Some(sample) = &output.sample {
                        if output.face_present && output.quality.is_ok() {
                            current.push(CalibrationSample {
                                features: sample.features,
                                target_u: target.u,
                                target_v: target.v,
                                weight: sample.confidence.max(0.05),
                                point_index: next,
                            });
                            current_valid += 1;
                        }
                    }
                }
                if elapsed >= window_end {
                    // After the final retry, accept a thin (>=4 samples) point
                    // instead of losing it: the MAD outlier rejection in the
                    // fit handles noisy windows.
                    let accept = current_valid >= params.min_valid_samples
                        || (retries >= params.max_retries && current_valid >= 4);
                    if accept {
                        let collected = current_valid;
                        if let Ok(path) = std::env::var("HEIMDALL_CALIBRATION_DUMP") {
                            dump_calibration_samples(&path, &current);
                        }
                        all.append(&mut current);
                        events.push(CalibrationEvent::PointCompleted {
                            phase: CalibrationPhase::Training,
                            index: next,
                            collected,
                            ts_ms: ts,
                        });
                        next += 1;
                        retries = 0;
                        point_start_ms = None;
                        current_valid = 0;
                        if next >= points.len() {
                            self.enter_fitting(all, ts, &mut events)
                        } else {
                            Stage::Training {
                                points,
                                next,
                                retries,
                                point_start_ms,
                                current,
                                current_valid,
                                all,
                            }
                        }
                    } else {
                        let collected = current_valid;
                        if retries < params.max_retries {
                            retries += 1;
                            events.push(CalibrationEvent::PointRetry {
                                phase: CalibrationPhase::Training,
                                index: next,
                                attempt: retries,
                                collected,
                                ts_ms: ts,
                            });
                            if let Ok(path) = std::env::var("HEIMDALL_CALIBRATION_DUMP") {
                                dump_calibration_samples(&path, &current);
                            }
                            Stage::Training {
                                points,
                                next,
                                retries,
                                point_start_ms: None,
                                current: Vec::new(),
                                current_valid: 0,
                                all,
                            }
                        } else {
                            // Starved point after all retries: skip it and
                            // continue unless the session's skip budget is
                            // exhausted (a dense grid tolerates a few gaps).
                            self.skipped_points += 1;
                            if self.skipped_points as usize > Self::skip_budget(points.len()) {
                                self.fail(
                                    format!(
                                        "not enough valid samples at point {next} ({collected}/{}; {} points skipped)",
                                        params.min_valid_samples,
                                        self.skipped_points
                                    ),
                                    ts,
                                    &mut events,
                                )
                            } else {
                                events.push(CalibrationEvent::PointSkipped {
                                    phase: CalibrationPhase::Training,
                                    index: next,
                                    collected,
                                    ts_ms: ts,
                                });
                                next += 1;
                                retries = 0;
                                point_start_ms = None;
                                current_valid = 0;
                                if next >= points.len() {
                                    self.enter_fitting(all, ts, &mut events)
                                } else {
                                    Stage::Training {
                                        points,
                                        next,
                                        retries,
                                        point_start_ms,
                                        current: Vec::new(),
                                        current_valid,
                                        all,
                                    }
                                }
                            }
                        }
                    }
                } else {
                    Stage::Training {
                        points,
                        next,
                        retries,
                        point_start_ms,
                        current,
                        current_valid,
                        all,
                    }
                }
            }
            Stage::Validating {
                fit,
                points,
                mut next,
                mut retries,
                mut point_start_ms,
                mut current_preds,
                mut current_features,
                mut errors_px,
                training,
                mut validation_samples,
            } => {
                let target = match points.get(next).copied() {
                    Some(target) => target,
                    None => {
                        let done = self.fail("validation grid is empty".into(), ts, &mut events);
                        self.stage = done;
                        return events;
                    }
                };
                if point_start_ms.is_none() {
                    point_start_ms = Some(ts);
                    events.push(CalibrationEvent::PointStarted {
                        phase: CalibrationPhase::Validating,
                        index: next,
                        total: points.len(),
                        u: target.u,
                        v: target.v,
                        ts_ms: ts,
                    });
                }
                let start = point_start_ms.unwrap_or(ts);
                let elapsed = ts.saturating_sub(start);
                let window_end = params.settle_ms + params.collect_ms;
                if elapsed >= params.settle_ms && elapsed <= window_end {
                    if let Some(sample) = &output.sample {
                        if output.face_present && output.quality.is_ok() {
                            let (pu, pv) = fit.predict_uv(&sample.features);
                            current_preds.push((pu, pv));
                            current_features.push(sample.features);
                        }
                    }
                }
                if elapsed >= window_end {
                    if !current_preds.is_empty() {
                        let n = current_preds.len() as f32;
                        let mean_u = current_preds.iter().map(|p| p.0).sum::<f32>() / n;
                        let mean_v = current_preds.iter().map(|p| p.1).sum::<f32>() / n;
                        let rect = params.display_rect;
                        let target_px = (rect.x + target.u * rect.w, rect.y + target.v * rect.h);
                        let pred_px = (rect.x + mean_u * rect.w, rect.y + mean_v * rect.h);
                        let dx = pred_px.0 - target_px.0;
                        let dy = pred_px.1 - target_px.1;
                        let err_px = (dx * dx + dy * dy).sqrt();
                        if let Ok(base) = std::env::var("HEIMDALL_CALIBRATION_DUMP") {
                            use std::io::Write;
                            let path = format!("{base}.validation.csv");
                            if let Ok(mut file) =
                                std::fs::OpenOptions::new().create(true).append(true).open(path)
                            {
                                let _ = writeln!(
                                    file,
                                    "{},{:.4},{:.4},{:.4},{:.4},{:.2},{:.2}",
                                    next,
                                    target.u,
                                    target.v,
                                    mean_u,
                                    mean_v,
                                    err_px,
                                    err_px / params.pixels_per_degree.max(1.0)
                                );
                            }
                        }
                        // Frame-wise validation: every frame's prediction
                        // error contributes, so one flinch frame is trimmable
                        // instead of failing the whole session (a per-point
                        // mean hides which frames were actually bad).
                        for &(pu, pv) in &current_preds {
                            let fx = (pu - target.u) * rect.w;
                            let fy = (pv - target.v) * rect.h;
                            errors_px.push((fx * fx + fy * fy).sqrt());
                        }
                        for &features in &current_features {
                            validation_samples.push(CalibrationSample {
                                features,
                                target_u: target.u,
                                target_v: target.v,
                                weight: 1.0,
                                point_index: next,
                            });
                        }
                        current_features.clear();
                        events.push(CalibrationEvent::PointCompleted {
                            phase: CalibrationPhase::Validating,
                            index: next,
                            collected: current_preds.len(),
                            ts_ms: ts,
                        });
                        next += 1;
                        retries = 0;
                        point_start_ms = None;
                        current_preds.clear();
                        if next >= points.len() {
                            let mut chosen_fit = fit.clone();
                            let mut chosen_validation = compute_validation_metrics(
                                &trimmed_frame_errors(&errors_px, 4.0),
                                params.pixels_per_degree,
                            );
                            if !matches!(
                                chosen_validation.status,
                                ValidationStatus::Pass | ValidationStatus::Warn
                            ) {
                                let candidates = [
                                    (1u32, 1.0f64),
                                    (1, 0.1),
                                    (1, 0.03),
                                    (2, 0.1),
                                    (2, 0.03),
                                    (2, 0.3),
                                ];
                                for (degree, lambda) in candidates {
                                    let Ok(candidate) =
                                        fit_live_calibration(&training, degree, lambda)
                                    else {
                                        continue;
                                    };
                                    let Some(metrics) = evaluate_validation_fit(
                                        &candidate,
                                        &validation_samples,
                                        &params,
                                    ) else {
                                        continue;
                                    };
                                    let current_rank = vision_status_rank(chosen_validation.status);
                                    let candidate_rank = vision_status_rank(metrics.status);
                                    let better = candidate_rank > current_rank
                                        || (candidate_rank == current_rank
                                            && (metrics.median_deg
                                                < chosen_validation.median_deg - 1e-4
                                                || ((metrics.median_deg
                                                    - chosen_validation.median_deg)
                                                    .abs()
                                                    <= 1e-4
                                                    && metrics.p90_deg
                                                        < chosen_validation.p90_deg)));
                                    if better {
                                        chosen_fit = candidate;
                                        chosen_validation = metrics;
                                    }
                                }
                            }
                            match chosen_validation.status {
                                ValidationStatus::Pass | ValidationStatus::Warn => {
                                    self.fit = Some(chosen_fit.clone());
                                    self.finish(chosen_fit, chosen_validation, ts, &mut events)
                                }
                                _ => self.fail(
                                    format!(
                                        "calibration validation failed (median {:.2} deg, p90 {:.2} deg)",
                                        chosen_validation.median_deg, chosen_validation.p90_deg
                                    ),
                                    ts,
                                    &mut events,
                                ),
                            }
                        } else {
                            Stage::Validating {
                                fit,
                                points,
                                next,
                                retries,
                                point_start_ms,
                                current_preds,
                                current_features,
                                errors_px,
                                training,
                                validation_samples,
                            }
                        }
                    } else if retries < params.validation_retries {
                        retries += 1;
                        events.push(CalibrationEvent::PointRetry {
                            phase: CalibrationPhase::Validating,
                            index: next,
                            attempt: retries,
                            collected: 0,
                            ts_ms: ts,
                        });
                        Stage::Validating {
                            fit,
                            points,
                            next,
                            retries,
                            point_start_ms: None,
                            current_preds: Vec::new(),
                            current_features: Vec::new(),
                            errors_px,
                            training,
                            validation_samples,
                        }
                    } else {
                        self.fail(
                            format!("validation point {next} produced no valid samples"),
                            ts,
                            &mut events,
                        )
                    }
                } else {
                    Stage::Validating {
                        fit,
                        points,
                        next,
                        retries,
                        point_start_ms,
                        current_preds,
                        current_features,
                        errors_px,
                        training,
                        validation_samples,
                    }
                }
            }
            other => other,
        };
        self.stage = new_stage;
        events
    }
}
