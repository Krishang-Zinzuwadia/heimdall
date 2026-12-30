//! Pure-Rust webcam geometry: frame statistics, eye ROI pupil/iris offsets,
//! adaptive blink closure, head pose, and the composed [`WebcamVision`]
//! processor that feeds the existing quality gates and 19-dim features.

use crate::features::assemble_features;
use crate::frame::Frame;
use crate::observation::{
    EyeClosureSignal, FaceBox, FrameStats, GazeSample, GazeVector, HeadPose, IrisOffsets,
    LandmarkResult, SampleDropReason, VisionOutput,
};
use crate::pipeline::{GazeEstimator, VisionError, VisionProcessor};
use crate::quality::{evaluate_quality, FrameQuality, QualityConfig};
use crate::yunet::{DetectedFace, FaceKeypoints, KeypointFaceDetector};

/// Tunable constants for the pure-Rust geometry stage.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WebcamGeometryConfig {
    pub roi_half_width_ratio: f32,
    pub roi_half_height_ratio: f32,
    pub pupil_dark_ratio: f32,
    pub pupil_dark_max: f32,
    pub pupil_weight_sigma: f32,
    pub offset_clamp: f32,
    pub offset_ema_alpha: f32,
    pub closure_raw_alpha: f32,
    pub baseline_update_alpha: f32,
    pub pose_ema_alpha: f32,
    pub baseline_floor: f32,
    pub baseline_default: f32,
    pub baseline_max: f32,
    /// Minimum eye-ROI mean luma to trust the openness/closure signal.
    /// Below this the ROI is too dark to judge openness (a closed eyelid in
    /// decent light is still skin-bright, so brightness alone separates
    /// "too dark to tell" from "genuinely closed") — the closure is reported
    /// as "not observed" instead of a confident wrong value.
    pub roi_min_luma: f32,
    pub gaze_yaw_gain: f32,
    pub gaze_pitch_gain: f32,
}

impl Default for WebcamGeometryConfig {
    fn default() -> Self {
        Self {
            roi_half_width_ratio: 0.20,
            roi_half_height_ratio: 0.075,
            pupil_dark_ratio: 0.80,
            pupil_dark_max: 150.0,
            pupil_weight_sigma: 0.65,
            offset_clamp: 1.5,
            offset_ema_alpha: 0.5,
            closure_raw_alpha: 0.65,
            baseline_update_alpha: 0.05,
            pose_ema_alpha: 0.3,
            baseline_floor: 0.005,
            baseline_default: 0.05,
            baseline_max: 0.10,
            roi_min_luma: 26.0,
            gaze_yaw_gain: 35.0,
            gaze_pitch_gain: 25.0,
        }
    }
}

/// Per-eye tuning diagnostics from the ROI/closure stage.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct EyeDiagnostics {
    pub roi_w: f32,
    pub roi_h: f32,
    pub mean_luma: f32,
    pub min_luma: f32,
    pub threshold: f32,
    pub p10_luma: f32,
    pub p50_luma: f32,
    pub p90_luma: f32,
    pub spread: f32,
    pub center_mean: f32,
    pub center_contrast: f32,
    pub grad_norm: f32,
    pub dark_count: u32,
    pub dark_ratio: f32,
    pub contrast: f32,
    pub openness: f32,
    pub baseline: f32,
    pub raw_closure: f32,
    pub pupil_found: bool,
}

/// Result of one geometry observation for a detected face.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GeometryObservation {
    pub pose: HeadPose,
    pub iris: IrisOffsets,
    pub closure: EyeClosureSignal,
    pub interocular_ratio: f32,
    pub face_aspect: f32,
    pub confidence: f32,
    pub fallback_gaze: GazeVector,
    pub left_eye: EyeDiagnostics,
    pub right_eye: EyeDiagnostics,
}

/// Computes luma, clipped-pixel fraction, and Laplacian variance for a frame.
pub fn frame_stats(frame: &Frame) -> FrameStats {
    if !frame.has_valid_pixels() {
        return FrameStats::default();
    }
    let w = frame.width as usize;
    let h = frame.height as usize;
    let n = w * h;
    let rgb = &frame.rgb;
    let mut luma = Vec::with_capacity(n);
    for i in 0..n {
        let j = i * 3;
        let r = rgb[j] as f32;
        let g = rgb[j + 1] as f32;
        let b = rgb[j + 2] as f32;
        luma.push(0.299 * r + 0.587 * g + 0.114 * b);
    }

    let mut sum = 0.0_f64;
    let mut count = 0_u64;
    let mut clipped = 0_u64;
    let mut y = 0;
    while y < h {
        let mut x = 0;
        while x < w {
            let value = luma[y * w + x];
            sum += value as f64;
            count += 1;
            if value >= 245.0 {
                clipped += 1;
            }
            x += 4;
        }
        y += 4;
    }
    let (luma_mean, clipped_fraction) = if count > 0 {
        ((sum / count as f64) as f32, clipped as f32 / count as f32)
    } else {
        (0.0, 0.0)
    };

    FrameStats { luma_mean, clipped_fraction, blur_variance: blur_variance(&luma, w, h) }
}

fn blur_variance(luma: &[f32], w: usize, h: usize) -> f32 {
    if w < 3 || h < 3 {
        return 0.0;
    }
    let step = ((w as f32 / 320.0).ceil().max(1.0)) as usize;
    if w <= 2 * step || h <= 2 * step {
        return 0.0;
    }
    let mut count = 0_u64;
    let mut sum = 0.0_f64;
    let mut sum_sq = 0.0_f64;
    let mut y = step;
    while y + step < h {
        let mut x = step;
        while x + step < w {
            let c = luma[y * w + x];
            let lap = 4.0 * c
                - luma[y * w + (x - step)]
                - luma[y * w + (x + step)]
                - luma[(y - step) * w + x]
                - luma[(y + step) * w + x];
            let value = lap as f64;
            sum += value;
            sum_sq += value * value;
            count += 1;
            x += step;
        }
        y += step;
    }
    if count == 0 {
        return 0.0;
    }
    let mean = sum / count as f64;
    ((sum_sq / count as f64) - mean * mean).max(0.0) as f32
}

fn mix(prev: Option<f32>, raw: f32, alpha: f32) -> f32 {
    match prev {
        Some(previous) => alpha * raw + (1.0 - alpha) * previous,
        None => raw,
    }
}

fn histogram_percentile(hist: &[u32; 256], total: u32, q: f32) -> f32 {
    if total == 0 {
        return 0.0;
    }
    let target = ((total as f32) * q.clamp(0.0, 1.0)).ceil().max(1.0) as u32;
    let mut acc = 0_u32;
    for (i, &c) in hist.iter().enumerate() {
        acc += c;
        if acc >= target {
            return i as f32;
        }
    }
    255.0
}

struct EyeState {
    offset: [f32; 2],
    closure: Option<f32>,
    confidence: f32,
    metrics: EyeDiagnostics,
}

/// Stateful pure-Rust face geometry (eye ROI pupil/iris tracking, adaptive
/// closure baseline, and head pose).
pub struct WebcamGeometry {
    cfg: WebcamGeometryConfig,
    baseline_open: [Option<f32>; 2],
    closure_smoothed: [Option<f32>; 2],
    offset_smoothed: [[f32; 2]; 2],
    offset_valid: [bool; 2],
    pose_smoothed: Option<HeadPose>,
    /// Per-eye "sensor artifact" flags: an eye whose closure reads closed
    /// far longer than a plausible wink while the other eye reads clearly
    /// open is physically implausible (glare, squint, bad ROI) and its
    /// closure is suppressed until it genuinely reopens.
    artifact: [bool; 2],
    /// When the current single-eye closure streak started (per eye).
    single_closed_since_ms: [Option<u64>; 2],
    last_epoch: Option<u64>,
}

impl WebcamGeometry {
    pub fn new(cfg: WebcamGeometryConfig) -> Self {
        Self {
            cfg,
            baseline_open: [None, None],
            closure_smoothed: [None, None],
            offset_smoothed: [[0.0; 2]; 2],
            offset_valid: [false, false],
            pose_smoothed: None,
            artifact: [false, false],
            single_closed_since_ms: [None, None],
            last_epoch: None,
        }
    }

    /// Clears temporal state when the session epoch changes.
    pub fn sync_epoch(&mut self, epoch: u64) {
        if self.last_epoch != Some(epoch) {
            let reset = self.cfg.baseline_default.max(self.cfg.baseline_floor);
            self.baseline_open = [Some(reset), Some(reset)];
            self.closure_smoothed = [None, None];
            self.offset_smoothed = [[0.0; 2]; 2];
            self.offset_valid = [false, false];
            self.pose_smoothed = None;
            self.artifact = [false, false];
            self.single_closed_since_ms = [None, None];
            self.last_epoch = Some(epoch);
        }
    }

    pub fn config(&self) -> WebcamGeometryConfig {
        self.cfg
    }

    /// Convenience view of the current adaptive open baseline per eye.
    pub fn baselines(&self) -> [Option<f32>; 2] {
        self.baseline_open
    }

    /// Cross-eye closure arbitration. A single eye reading "closed" while the
    /// other reads clearly open is a wink — plausible for well under a
    /// second. A single eye reading "closed" for many seconds while the
    /// other stays open is physically impossible and marks that eye as a
    /// sensor artifact (corneal glare, squint, bad ROI). While the artifact
    /// persists, the bad eye's closure is replaced with the good eye's
    /// score: real both-eye blinks still pair correctly for click
    /// classification, the pointer only freezes on genuine closures, and
    /// the bad eye cannot drop gaze samples on its own. The artifact clears
    /// when the eye genuinely reopens.
    fn arbitrate_closure(&mut self, ts_ms: u64, closure: &mut EyeClosureSignal) {
        const CLOSE_T: f32 = 0.55;
        const OPEN_T: f32 = 0.30;
        const SINGLE_EYE_MAX_MS: u64 = 900;

        let scores = [closure.left, closure.right];
        for x in 0..2 {
            let y = 1 - x;
            let score_x = scores[x];
            let score_y = scores[y];
            if self.artifact[x] {
                let reopened = score_x.map(|s| s < OPEN_T).unwrap_or(true);
                if reopened {
                    self.artifact[x] = false;
                    self.single_closed_since_ms[x] = None;
                } else if let Some(good) = score_y {
                    // Mirror the good eye so both-eye blinks keep pairing.
                    if x == 0 {
                        closure.left = Some(good);
                    } else {
                        closure.right = Some(good);
                    }
                    continue;
                }
            }
            if let (Some(sx), Some(sy)) = (score_x, score_y) {
                if sx >= CLOSE_T && sy < OPEN_T {
                    let since = self.single_closed_since_ms[x].get_or_insert(ts_ms);
                    if ts_ms.saturating_sub(*since) > SINGLE_EYE_MAX_MS {
                        self.artifact[x] = true;
                        self.single_closed_since_ms[x] = None;
                        // Mirror immediately.
                        if x == 0 {
                            closure.left = Some(sy);
                        } else {
                            closure.right = Some(sy);
                        }
                    }
                } else if sx < OPEN_T {
                    self.single_closed_since_ms[x] = None;
                }
            }
        }
    }

    pub fn observe(
        &mut self,
        frame: &Frame,
        face: &FaceBox,
        keypoints: &FaceKeypoints,
        detector_confidence: f32,
        _stats: FrameStats,
    ) -> GeometryObservation {
        let w = frame.width as f32;
        let h = frame.height as f32;
        let luma = frame_luma(frame);

        let mut first = keypoints.right_eye;
        let mut second = keypoints.left_eye;
        if first[0] > second[0] {
            std::mem::swap(&mut first, &mut second);
        }
        let left_px = [first[0] * w, first[1] * h];
        let right_px = [second[0] * w, second[1] * h];
        let dx = right_px[0] - left_px[0];
        let dy = right_px[1] - left_px[1];
        let iod = (dx * dx + dy * dy).sqrt();
        let geometry_valid = iod >= 4.0 && luma.is_some();

        let mut left_state = EyeState {
            offset: self.offset_smoothed[0],
            closure: None,
            confidence: 0.0,
            metrics: EyeDiagnostics::default(),
        };
        let mut right_state = EyeState {
            offset: self.offset_smoothed[1],
            closure: None,
            confidence: 0.0,
            metrics: EyeDiagnostics::default(),
        };
        if geometry_valid {
            left_state = self.observe_eye(frame, luma.as_deref(), 0, left_px, iod);
            right_state = self.observe_eye(frame, luma.as_deref(), 1, right_px, iod);
        } else {
            for idx in 0..2 {
                self.offset_smoothed[idx] =
                    [self.offset_smoothed[idx][0] * 0.9, self.offset_smoothed[idx][1] * 0.9];
            }
        }

        let eyes_usable = left_state.closure.is_some() && right_state.closure.is_some();
        let iris = IrisOffsets { left: left_state.offset, right: right_state.offset };
        let mut closure = EyeClosureSignal { left: left_state.closure, right: right_state.closure };
        self.arbitrate_closure(frame.ts_ms, &mut closure);

        let eye_factor = if eyes_usable {
            ((left_state.confidence + right_state.confidence) * 0.5).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let confidence = if eyes_usable {
            (0.55 + 0.45 * eye_factor).clamp(0.55, 1.0)
        } else {
            (0.2 + 0.2 * detector_confidence).clamp(0.0, 0.45)
        };

        let pose = if geometry_valid {
            let nose = [keypoints.nose[0] * w, keypoints.nose[1] * h];
            let eye_mid = [(left_px[0] + right_px[0]) * 0.5, (left_px[1] + right_px[1]) * 0.5];
            let mouth_r = [keypoints.right_mouth[0] * w, keypoints.right_mouth[1] * h];
            let mouth_l = [keypoints.left_mouth[0] * w, keypoints.left_mouth[1] * h];
            let mouth_mid = [(mouth_r[0] + mouth_l[0]) * 0.5, (mouth_r[1] + mouth_l[1]) * 0.5];
            let raw_roll = (right_px[1] - left_px[1]).atan2(right_px[0] - left_px[0]).to_degrees();
            let raw_yaw = ((nose[0] - eye_mid[0]) / iod * 40.0).clamp(-35.0, 35.0);
            let denom = (mouth_mid[1] - eye_mid[1]).max(0.2 * iod);
            let raw_pitch = (((nose[1] - eye_mid[1]) / denom - 0.58) * 70.0).clamp(-30.0, 30.0);
            let previous = self.pose_smoothed;
            let alpha = self.cfg.pose_ema_alpha;
            let pose = HeadPose {
                yaw_deg: mix(previous.map(|p| p.yaw_deg), raw_yaw, alpha),
                pitch_deg: mix(previous.map(|p| p.pitch_deg), raw_pitch, alpha),
                roll_deg: mix(previous.map(|p| p.roll_deg), raw_roll, alpha),
            };
            self.pose_smoothed = Some(pose);
            pose
        } else {
            self.pose_smoothed.unwrap_or_default()
        };

        let interocular_ratio = (iod / (face.w * w).max(1.0)).max(0.0);
        let face_aspect = (face.h / face.w.max(1e-4)).max(0.1);
        let mean_x = (iris.left[0] + iris.right[0]) * 0.5;
        let mean_y = (iris.left[1] + iris.right[1]) * 0.5;
        let disagreement =
            0.5 * ((iris.left[0] - iris.right[0]).abs() + (iris.left[1] - iris.right[1]).abs());
        let entropy = (disagreement / self.cfg.offset_clamp).clamp(0.0, 1.0);
        let fallback_gaze = GazeVector {
            yaw_deg: mean_x * self.cfg.gaze_yaw_gain,
            pitch_deg: mean_y * self.cfg.gaze_pitch_gain,
            x: mean_x,
            y: mean_y,
            confidence: (detector_confidence * eye_factor).clamp(0.0, 1.0),
            entropy,
        };

        GeometryObservation {
            pose,
            iris,
            closure,
            interocular_ratio,
            face_aspect,
            confidence,
            fallback_gaze,
            left_eye: left_state.metrics,
            right_eye: right_state.metrics,
        }
    }

    fn observe_eye(
        &mut self,
        frame: &Frame,
        luma: Option<&[f32]>,
        eye_index: usize,
        eye_px: [f32; 2],
        iod: f32,
    ) -> EyeState {
        let Some(luma) = luma else {
            return EyeState {
                offset: self.offset_smoothed[eye_index],
                closure: None,
                confidence: 0.0,
                metrics: EyeDiagnostics::default(),
            };
        };
        let wu = frame.width as usize;
        let hu = frame.height as usize;
        let half_w = self.cfg.roi_half_width_ratio * iod;
        let half_h = self.cfg.roi_half_height_ratio * iod;
        let cx = eye_px[0];
        let cy = eye_px[1];
        let x0 = (cx - half_w).floor().clamp(0.0, (wu as f32 - 1.0).max(0.0)) as usize;
        let x1 = (cx + half_w).ceil().clamp(x0 as f32 + 1.0, wu as f32) as usize;
        let y0 = (cy - half_h).floor().clamp(0.0, (hu as f32 - 1.0).max(0.0)) as usize;
        let y1 = (cy + half_h).ceil().clamp(y0 as f32 + 1.0, hu as f32) as usize;
        let roi_w_px = (x1 - x0) as f32;
        let roi_h_px = (y1 - y0) as f32;
        if roi_w_px < 4.0 || roi_h_px < 4.0 {
            return EyeState {
                offset: self.offset_smoothed[eye_index],
                closure: None,
                confidence: 0.0,
                metrics: EyeDiagnostics { roi_w: roi_w_px, roi_h: roi_h_px, ..Default::default() },
            };
        }

        let half_w_px = 0.5 * roi_w_px;
        let half_h_px = 0.5 * roi_h_px;
        let mut hist = [0_u32; 256];
        let mut sum = 0.0_f32;
        let mut min_luma = f32::MAX;
        let mut count = 0_usize;
        let mut center_sum = 0.0_f32;
        let mut center_count = 0_usize;
        let mut grad_sum = 0.0_f32;
        let mut grad_count = 0_usize;
        for y in y0..y1 {
            let ndy = ((y as f32 + 0.5 - cy) / half_h_px.max(1.0)).clamp(-2.0, 2.0);
            for x in x0..x1 {
                let value = luma[y * wu + x];
                sum += value;
                if value < min_luma {
                    min_luma = value;
                }
                count += 1;
                hist[value.clamp(0.0, 255.0) as usize] += 1;
                let ndx = ((x as f32 + 0.5 - cx) / half_w_px.max(1.0)).clamp(-2.0, 2.0);
                if ndx.abs() <= 0.85 && ndy.abs() <= 0.8 {
                    center_sum += value;
                    center_count += 1;
                }
                if x + 1 < x1 {
                    grad_sum += (luma[y * wu + x + 1] - value).abs();
                    grad_count += 1;
                }
                if y + 1 < y1 {
                    grad_sum += (luma[(y + 1) * wu + x] - value).abs();
                    grad_count += 1;
                }
            }
        }
        let mean = sum / count as f32;
        let threshold = (mean * self.cfg.pupil_dark_ratio).min(self.cfg.pupil_dark_max);
        let total = count as u32;
        let p10_luma = histogram_percentile(&hist, total, 0.10);
        let p50_luma = histogram_percentile(&hist, total, 0.50);
        let p90_luma = histogram_percentile(&hist, total, 0.90);
        let spread = ((p90_luma - p10_luma) / 255.0).clamp(0.0, 1.0);
        let center_mean = if center_count > 0 { center_sum / center_count as f32 } else { mean };
        let center_contrast = ((mean - center_mean) / mean.max(1.0)).clamp(-1.0, 1.0);
        let grad_norm =
            if grad_count > 0 { (grad_sum / grad_count as f32) / mean.max(1.0) } else { 0.0 };
        let sigma = self.cfg.pupil_weight_sigma.max(0.05);
        let mut dark_count = 0_usize;
        let mut total_weight = 0.0_f32;
        let mut dark_weight = 0.0_f32;
        let mut weight_sum = 0.0_f32;
        let mut weighted_x = 0.0_f32;
        let mut weighted_y = 0.0_f32;
        for y in y0..y1 {
            for x in x0..x1 {
                let ndx = ((x as f32 + 0.5 - cx) / half_w_px.max(1.0)).clamp(-2.0, 2.0);
                let ndy = ((y as f32 + 0.5 - cy) / half_h_px.max(1.0)).clamp(-2.0, 2.0);
                let gaussian = (-0.5 * ((ndx / sigma).powi(2) + (ndy / sigma).powi(2))).exp();
                total_weight += gaussian;
                let value = luma[y * wu + x];
                if value < threshold {
                    dark_count += 1;
                    dark_weight += gaussian;
                    let delta = threshold - value;
                    let weight = delta * delta * gaussian;
                    weight_sum += weight;
                    weighted_x += weight * (x as f32 + 0.5);
                    weighted_y += weight * (y as f32 + 0.5);
                }
            }
        }
        let dark_ratio = if total_weight > 0.0 { dark_weight / total_weight } else { 0.0 };
        let contrast = ((mean - min_luma) / 255.0).clamp(0.0, 1.0);

        if weight_sum > 0.0 {
            let raw = [
                ((weighted_x / weight_sum - cx) / (0.5 * roi_w_px))
                    .clamp(-self.cfg.offset_clamp, self.cfg.offset_clamp),
                ((weighted_y / weight_sum - cy) / (0.5 * roi_h_px))
                    .clamp(-self.cfg.offset_clamp, self.cfg.offset_clamp),
            ];
            let previous = self.offset_smoothed[eye_index];
            let smoothed = if self.offset_valid[eye_index] {
                let alpha = self.cfg.offset_ema_alpha;
                [
                    alpha * raw[0] + (1.0 - alpha) * previous[0],
                    alpha * raw[1] + (1.0 - alpha) * previous[1],
                ]
            } else {
                raw
            };
            self.offset_smoothed[eye_index] = smoothed;
            self.offset_valid[eye_index] = true;
        } else {
            self.offset_smoothed[eye_index] = [
                self.offset_smoothed[eye_index][0] * 0.9,
                self.offset_smoothed[eye_index][1] * 0.9,
            ];
        }

        let openness = center_contrast.max(0.0);
        let floor = self.cfg.baseline_floor;
        let default_baseline = self.cfg.baseline_default.max(floor);
        // Signal-reliability gate: a very dark ROI cannot support an
        // openness judgment — in dim light the open-eye contrast collapses
        // into the closed-eye range and every frame reads "closed", while a
        // genuinely closed eyelid in decent light stays skin-bright. Report
        // "not observed" instead of a confident wrong closure.
        let roi_reliable = mean >= self.cfg.roi_min_luma;
        let baseline_for_closure =
            self.baseline_open[eye_index].unwrap_or(default_baseline).max(floor);
        let raw_closure = (1.0 - openness / baseline_for_closure.max(floor)).clamp(0.0, 1.0);
        if roi_reliable && raw_closure < 0.45 {
            let target = openness.min(self.cfg.baseline_max).max(floor);
            let updated = (baseline_for_closure
                + self.cfg.baseline_update_alpha * (target - baseline_for_closure))
                .max(floor);
            self.baseline_open[eye_index] = Some(updated);
        }
        let baseline = self.baseline_open[eye_index].unwrap_or(baseline_for_closure);
        let previous = self.closure_smoothed[eye_index];
        let smoothed = mix(previous, raw_closure, self.cfg.closure_raw_alpha).clamp(0.0, 1.0);
        self.closure_smoothed[eye_index] = if roi_reliable { Some(smoothed) } else { None };

        let confidence = if weight_sum > 0.0 {
            (0.6 + 0.4 * contrast).clamp(0.0, 1.0)
        } else {
            (0.35 + 0.3 * contrast).clamp(0.0, 1.0)
        };
        let metrics = EyeDiagnostics {
            roi_w: roi_w_px,
            roi_h: roi_h_px,
            mean_luma: mean,
            min_luma,
            threshold,
            p10_luma,
            p50_luma,
            p90_luma,
            spread,
            center_mean,
            center_contrast,
            grad_norm,
            dark_count: dark_count as u32,
            dark_ratio,
            contrast,
            openness,
            baseline,
            raw_closure,
            pupil_found: weight_sum > 0.0,
        };
        EyeState {
            offset: self.offset_smoothed[eye_index],
            closure: if roi_reliable { Some(smoothed) } else { None },
            confidence,
            metrics,
        }
    }
}

fn frame_luma(frame: &Frame) -> Option<Vec<f32>> {
    if !frame.has_valid_pixels() {
        return None;
    }
    let n = (frame.width as usize) * (frame.height as usize);
    let rgb = &frame.rgb;
    let mut luma = Vec::with_capacity(n);
    for i in 0..n {
        let j = i * 3;
        let r = rgb[j] as f32;
        let g = rgb[j + 1] as f32;
        let b = rgb[j + 2] as f32;
        luma.push(0.299 * r + 0.587 * g + 0.114 * b);
    }
    Some(luma)
}

/// Production webcam vision processor: YuNet keypoints + pure-Rust geometry +
/// optional appearance gaze model + quality gates + 19-dim feature assembly.
pub struct WebcamVision {
    detector: Box<dyn KeypointFaceDetector>,
    gaze: Option<Box<dyn GazeEstimator>>,
    geometry: WebcamGeometry,
    quality: QualityConfig,
    last_face: Option<DetectedFace>,
    last_observation: Option<GeometryObservation>,
    last_stats: FrameStats,
    last_gaze: Option<GazeVector>,
    calibration_mode: bool,
    /// Tracking-mode temporal smoothing state for the ONNX gaze direction
    /// (yaw, pitch, x, y). Calibration mode keeps raw features for the fit;
    /// tracking smooths to tame per-frame model/iris noise.
    gaze_ema: Option<(f32, f32, f32, f32)>,
    /// Tracking-mode temporal smoothing state for the iris offsets
    /// (left x/y, right x/y).
    iris_ema: Option<[[f32; 2]; 2]>,
    /// Epoch the EMA state was last updated for (reset on session change).
    ema_epoch: u64,
}

impl WebcamVision {
    pub fn new(
        detector: Box<dyn KeypointFaceDetector>,
        gaze: Option<Box<dyn GazeEstimator>>,
    ) -> Self {
        Self {
            detector,
            gaze,
            geometry: WebcamGeometry::new(WebcamGeometryConfig::default()),
            quality: QualityConfig::default(),
            last_face: None,
            last_observation: None,
            last_stats: FrameStats::default(),
            last_gaze: None,
            calibration_mode: false,
            gaze_ema: None,
            iris_ema: None,
            ema_epoch: 0,
        }
    }

    pub fn with_geometry_config(mut self, cfg: WebcamGeometryConfig) -> Self {
        self.geometry = WebcamGeometry::new(cfg);
        self
    }

    pub fn with_quality_config(mut self, quality: QualityConfig) -> Self {
        self.quality = quality;
        self
    }

    pub fn set_gaze(&mut self, gaze: Option<Box<dyn GazeEstimator>>) {
        self.gaze = gaze;
    }

    pub fn geometry(&self) -> &WebcamGeometry {
        &self.geometry
    }

    pub fn last_face(&self) -> Option<DetectedFace> {
        self.last_face
    }

    pub fn last_observation(&self) -> Option<GeometryObservation> {
        self.last_observation
    }

    pub fn last_stats(&self) -> FrameStats {
        self.last_stats
    }

    pub fn last_gaze(&self) -> Option<GazeVector> {
        self.last_gaze
    }
}

impl VisionProcessor for WebcamVision {
    fn process(&mut self, frame: &Frame) -> Result<VisionOutput, VisionError> {
        self.geometry.sync_epoch(frame.epoch.0);
        if self.ema_epoch != frame.epoch.0 {
            self.ema_epoch = frame.epoch.0;
            self.gaze_ema = None;
            self.iris_ema = None;
        }
        self.last_face = None;
        self.last_observation = None;
        self.last_gaze = None;
        let stats = frame_stats(frame);
        self.last_stats = stats;
        let faces = self.detector.detect_faces(frame)?;
        if faces.is_empty() {
            return Ok(VisionOutput {
                epoch: frame.epoch,
                frame_index: frame.index,
                ts_ms: frame.ts_ms,
                face_present: false,
                sample: None,
                blink: EyeClosureSignal::default(),
                quality: FrameQuality::ok(),
                drop_reason: Some(SampleDropReason::NoFace),
                confidence: 0.0,
            });
        }

        let mut sorted = faces;
        sorted.sort_by(|a, b| {
            b.face.area().partial_cmp(&a.face.area()).unwrap_or(std::cmp::Ordering::Equal)
        });
        let primary = sorted[0];
        let multiple_faces = sorted.len() > 1 && sorted[1].face.area() >= primary.face.area() * 0.5;
        self.last_face = Some(primary);

        let mut observation = self.geometry.observe(
            frame,
            &primary.face,
            &primary.keypoints,
            primary.confidence,
            stats,
        );
        self.last_observation = Some(observation);
        let landmarks = LandmarkResult {
            head_pose: observation.pose,
            iris: observation.iris,
            interocular_ratio: observation.interocular_ratio,
            face_aspect: observation.face_aspect,
            confidence: observation.confidence,
            closure: observation.closure,
            stats,
        };
        let (quality, drop_reason) = evaluate_quality(
            &self.quality,
            &primary.face,
            &observation.pose,
            &stats,
            observation.confidence,
            &observation.closure,
            multiple_faces,
        );

        let allow_closed_sample =
            self.calibration_mode && matches!(drop_reason, Some(SampleDropReason::EyesClosed));
        if quality.is_ok() && (drop_reason.is_none() || allow_closed_sample) {
            let mut gaze = match &mut self.gaze {
                Some(estimator) => {
                    estimator.estimate(frame, &primary.as_detection(), &landmarks)?
                }
                None => observation.fallback_gaze,
            };
            // Tracking-mode temporal smoothing: the calibration fit is
            // trained on raw features, but per-frame ONNX/iris noise makes
            // raw tracking predictions swing hundreds of pixels. A light EMA
            // keeps the mean while damping the noise; real gaze shifts are
            // persistent and catch up within a few frames.
            if !self.calibration_mode {
                const TRACK_EMA_ALPHA: f32 = 0.4;
                let raw = (gaze.yaw_deg, gaze.pitch_deg, gaze.x, gaze.y);
                let ema = self.gaze_ema.get_or_insert(raw);
                ema.0 += TRACK_EMA_ALPHA * (raw.0 - ema.0);
                ema.1 += TRACK_EMA_ALPHA * (raw.1 - ema.1);
                ema.2 += TRACK_EMA_ALPHA * (raw.2 - ema.2);
                ema.3 += TRACK_EMA_ALPHA * (raw.3 - ema.3);
                gaze.yaw_deg = ema.0;
                gaze.pitch_deg = ema.1;
                gaze.x = ema.2;
                gaze.y = ema.3;

                let raw_iris = [
                    [observation.iris.left[0], observation.iris.left[1]],
                    [observation.iris.right[0], observation.iris.right[1]],
                ];
                let iris_ema = self.iris_ema.get_or_insert(raw_iris);
                for eye in 0..2 {
                    for k in 0..2 {
                        iris_ema[eye][k] += TRACK_EMA_ALPHA * (raw_iris[eye][k] - iris_ema[eye][k]);
                    }
                }
                observation.iris.left = iris_ema[0];
                observation.iris.right = iris_ema[1];
            }
            self.last_gaze = Some(gaze);
            let features = assemble_features(
                &primary.face,
                &gaze,
                &observation.pose,
                &observation.iris,
                observation.interocular_ratio,
                observation.face_aspect,
            );
            let confidence =
                (gaze.confidence * observation.confidence * primary.confidence).clamp(0.0, 1.0);
            Ok(VisionOutput {
                epoch: frame.epoch,
                frame_index: frame.index,
                ts_ms: frame.ts_ms,
                face_present: true,
                sample: Some(GazeSample {
                    epoch: frame.epoch,
                    frame_index: frame.index,
                    ts_ms: frame.ts_ms,
                    features,
                    confidence,
                }),
                blink: observation.closure,
                quality,
                drop_reason: if allow_closed_sample { drop_reason } else { None },
                confidence,
            })
        } else {
            Ok(VisionOutput {
                epoch: frame.epoch,
                frame_index: frame.index,
                ts_ms: frame.ts_ms,
                face_present: true,
                sample: None,
                blink: observation.closure,
                quality,
                drop_reason,
                confidence: observation.confidence,
            })
        }
    }

    fn name(&self) -> String {
        match &self.gaze {
            Some(gaze) => format!("webcam[{}+{}]", self.detector.name(), gaze.name()),
            None => format!("webcam[{}]", self.detector.name()),
        }
    }

    fn set_calibration_mode(&mut self, enabled: bool) {
        self.calibration_mode = enabled;
    }

    fn eye_diagnostics(&self) -> Option<(EyeDiagnostics, EyeDiagnostics)> {
        self.last_observation.map(|obs| (obs.left_eye, obs.right_eye))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use heimdall_core::calibration::feature_index as fi;
    use heimdall_core::session::SessionEpoch;

    const W: u32 = 200;
    const H: u32 = 200;

    struct StubDetector {
        faces: Vec<DetectedFace>,
    }

    impl KeypointFaceDetector for StubDetector {
        fn detect_faces(&mut self, _frame: &Frame) -> Result<Vec<DetectedFace>, VisionError> {
            Ok(self.faces.clone())
        }

        fn name(&self) -> &str {
            "stub"
        }
    }

    fn base_face() -> DetectedFace {
        DetectedFace {
            face: FaceBox::new(0.3, 0.3, 0.4, 0.4),
            confidence: 0.9,
            keypoints: FaceKeypoints {
                right_eye: [0.42, 0.45],
                left_eye: [0.58, 0.45],
                nose: [0.5, 0.52],
                right_mouth: [0.44, 0.58],
                left_mouth: [0.56, 0.58],
            },
        }
    }

    fn vision_with(faces: Vec<DetectedFace>) -> WebcamVision {
        WebcamVision::new(Box::new(StubDetector { faces }), None)
    }

    fn uniform_frame(epoch: u64, color: [u8; 3]) -> Frame {
        let mut rgb = Vec::with_capacity((W * H * 3) as usize);
        for _ in 0..(W * H) {
            rgb.extend_from_slice(&color);
        }
        Frame::new(SessionEpoch(epoch), 0, 0, W, H, rgb)
    }

    fn checker_frame(w: u32, h: u32) -> Frame {
        let mut rgb = Vec::with_capacity((w * h * 3) as usize);
        for y in 0..h {
            for x in 0..w {
                if (x + y) % 2 == 0 {
                    rgb.extend_from_slice(&[255, 255, 255]);
                } else {
                    rgb.extend_from_slice(&[0, 0, 0]);
                }
            }
        }
        Frame::new(SessionEpoch(0), 0, 0, w, h, rgb)
    }

    fn paint_frame(epoch: u64, pupil_dx: Option<i32>) -> Frame {
        let mut rgb = Vec::with_capacity((W * H * 3) as usize);
        for y in 0..H {
            for x in 0..W {
                let xi = x as i32;
                let yi = y as i32;
                let near_eye = |cx: i32| (xi - cx).abs() <= 11 && (yi - 90).abs() <= 8;
                let mut color = if near_eye(84) || near_eye(116) {
                    [180, 150, 130]
                } else if (x + y) % 2 == 0 {
                    [150, 120, 110]
                } else {
                    [110, 90, 80]
                };
                if let Some(dx) = pupil_dx {
                    let pupil = |cx: i32| {
                        let ddx = xi - (cx + dx);
                        let ddy = yi - 90;
                        ddx * ddx + ddy * ddy <= 9
                    };
                    if pupil(84) || pupil(116) {
                        color = [20, 20, 20];
                    }
                }
                rgb.extend_from_slice(&color);
            }
        }
        Frame::new(SessionEpoch(epoch), 0, 0, W, H, rgb)
    }

    fn assert_close(actual: f32, expected: f32, tol: f32) {
        assert!((actual - expected).abs() <= tol, "actual {actual} != expected {expected}");
    }

    #[test]
    fn frame_stats_distinguish_flat_dark_bright_and_textured() {
        let flat = frame_stats(&uniform_frame(0, [128, 128, 128]));
        assert_close(flat.luma_mean, 128.0, 0.5);
        assert_close(flat.clipped_fraction, 0.0, 1e-6);
        assert!(flat.blur_variance < 5.0, "flat blur variance {}", flat.blur_variance);

        let dark = frame_stats(&uniform_frame(0, [10, 10, 10]));
        assert!(dark.luma_mean < 20.0);

        let bright = frame_stats(&uniform_frame(0, [255, 255, 255]));
        assert_close(bright.luma_mean, 255.0, 0.5);
        assert_close(bright.clipped_fraction, 1.0, 1e-6);

        let checker = frame_stats(&checker_frame(32, 32));
        assert!(checker.blur_variance > 20.0, "checker blur variance {}", checker.blur_variance);

        let metadata = Frame::empty(SessionEpoch(0), 0, 0, W, H);
        assert_eq!(frame_stats(&metadata), FrameStats::default());
    }

    #[test]
    fn shifted_pupil_gives_signed_offsets_and_finite_features() {
        let mut positive = vision_with(vec![base_face()]);
        let out = positive.process(&paint_frame(0, Some(3))).expect("process");
        assert!(out.face_present);
        assert!(out.quality.is_ok(), "quality {:?} drop {:?}", out.quality, out.drop_reason);
        let sample = out.sample.expect("sample");
        let v = sample.features.values;
        assert!(v.iter().all(|value| value.is_finite()));
        assert!(v[fi::IRIS_LX] > 0.1, "left iris x {}", v[fi::IRIS_LX]);
        assert!(v[fi::IRIS_RX] > 0.1, "right iris x {}", v[fi::IRIS_RX]);
        assert!(v[fi::GAZE_YAW] > 1.0, "fallback gaze yaw {}", v[fi::GAZE_YAW]);
        assert_close(v[fi::IOD], 32.0 / 80.0, 0.01);
        assert_close(v[fi::FACE_ASPECT], 1.0, 0.01);

        let mut negative = vision_with(vec![base_face()]);
        let out = negative.process(&paint_frame(0, Some(-3))).expect("process");
        let sample = out.sample.expect("sample");
        assert!(sample.features.values[fi::IRIS_LX] < -0.1);
        assert!(sample.features.values[fi::IRIS_RX] < -0.1);
    }

    #[test]
    fn constant_open_eyes_keep_closure_low() {
        let mut vision = vision_with(vec![base_face()]);
        for _ in 0..10 {
            let out = vision.process(&paint_frame(0, Some(0))).expect("process");
            let left = out.blink.left.expect("left closure");
            let right = out.blink.right.expect("right closure");
            assert!(left < 0.2, "left closure {left}");
            assert!(right < 0.2, "right closure {right}");
            assert!(out.sample.is_some());
            assert!(!out.quality.eyes_closed);
        }
    }

    #[test]
    fn closed_eyes_raise_closure_and_drop_gaze_sample() {
        let mut vision = vision_with(vec![base_face()]);
        for _ in 0..4 {
            let out = vision.process(&paint_frame(0, Some(0))).expect("open frames");
            assert!(out.sample.is_some());
        }
        let closed = vision.process(&paint_frame(0, None)).expect("closed frame");
        let left = closed.blink.left.expect("left closure");
        let right = closed.blink.right.expect("right closure");
        assert!(left > 0.55, "left closure {left}");
        assert!(right > 0.55, "right closure {right}");
        assert!(closed.quality.eyes_closed);
        assert_eq!(closed.drop_reason, Some(SampleDropReason::EyesClosed));
        assert!(closed.sample.is_none());
    }

    #[test]
    fn quality_gates_flag_bad_frames() {
        let mut dark_vision = vision_with(vec![base_face()]);
        let dark = dark_vision.process(&uniform_frame(0, [10, 10, 10])).expect("dark frame");
        assert!(dark.quality.low_light);
        assert_eq!(dark.drop_reason, Some(SampleDropReason::LowLight));
        assert!(dark.sample.is_none());

        let mut bright_vision = vision_with(vec![base_face()]);
        let bright =
            bright_vision.process(&uniform_frame(0, [255, 255, 255])).expect("bright frame");
        assert!(bright.quality.overexposed);
        assert_eq!(bright.drop_reason, Some(SampleDropReason::Overexposed));

        let small = DetectedFace { face: FaceBox::new(0.45, 0.45, 0.05, 0.05), ..base_face() };
        let mut small_vision = vision_with(vec![small]);
        let small_out = small_vision.process(&paint_frame(0, Some(0))).expect("small face");
        assert!(small_out.quality.face_too_small);
        assert_eq!(small_out.drop_reason, Some(SampleDropReason::FaceTooSmall));

        let mut multi_vision = vision_with(vec![base_face(), base_face()]);
        let multi = multi_vision.process(&paint_frame(0, Some(0))).expect("multiple faces");
        assert!(multi.quality.multiple_faces);
        assert_eq!(multi.drop_reason, Some(SampleDropReason::MultipleFaces));
    }

    #[test]
    fn no_face_and_epoch_change() {
        let mut empty = vision_with(Vec::new());
        let out = empty.process(&paint_frame(0, Some(0))).expect("no face");
        assert!(!out.face_present);
        assert_eq!(out.drop_reason, Some(SampleDropReason::NoFace));
        assert!(out.sample.is_none());

        let mut vision = vision_with(vec![base_face()]);
        for _ in 0..3 {
            let out = vision.process(&paint_frame(0, Some(0))).expect("open");
            assert!(out.sample.is_some());
        }
        for _ in 0..2 {
            let out = vision.process(&paint_frame(0, None)).expect("closed");
            assert!(out.blink.max_score().expect("closure") > 0.5);
        }
        let reset = vision.process(&paint_frame(1, Some(0))).expect("epoch reset");
        let closure = reset.blink.max_score().expect("closure after reset");
        assert!(closure < 0.2, "closure after epoch reset {closure}");
        assert!(reset.sample.is_some());
    }
}

#[test]
fn glare_eye_artifact_mirrors_the_good_eye() {
    let mut g = WebcamGeometry::new(WebcamGeometryConfig::default());
    g.sync_epoch(1);

    // Simulate: right eye reads "closed" constantly (glare), left is open.
    // After the wink window (~900 ms) the right eye must be marked as an
    // artifact and mirror the left eye's score instead.
    let mut signal = EyeClosureSignal { left: Some(0.05), right: Some(0.7) };
    for ts in (0..2_000).step_by(100) {
        g.arbitrate_closure(ts, &mut signal);
    }
    // Single-eye closure beyond the wink window -> right mirrors left.
    assert!(
        signal.right.map(|r| (r - 0.05).abs() < 1e-4).unwrap_or(false),
        "artifact eye must mirror the good eye, got {:?}",
        signal.right
    );

    // A genuine both-eye blink while the artifact persists pairs correctly:
    // both scores rise together.
    let mut blink = EyeClosureSignal { left: Some(0.95), right: Some(0.9) };
    g.arbitrate_closure(2_100, &mut blink);
    assert!(blink.left.map(|l| l >= 0.55).unwrap_or(false));
    assert!(blink.right.map(|r| r >= 0.55).unwrap_or(false));

    // The glare clears (right score genuinely reopens) -> artifact clears
    // and independent tracking resumes.
    let mut reopened = EyeClosureSignal { left: Some(0.05), right: Some(0.1) };
    g.arbitrate_closure(2_200, &mut reopened);
    let mut independent = EyeClosureSignal { left: Some(0.05), right: Some(0.65) };
    g.arbitrate_closure(2_300, &mut independent);
    // A fresh single-eye closure (real wink) is NOT immediately suppressed.
    assert!(
        independent.right.map(|r| (r - 0.65).abs() < 1e-4).unwrap_or(false),
        "real wink window must be preserved after the artifact clears"
    );
}

#[test]
fn short_wink_is_not_suppressed() {
    let mut g = WebcamGeometry::new(WebcamGeometryConfig::default());
    g.sync_epoch(1);

    // A 400 ms single-eye closure (real wink) passes through untouched.
    let mut signal = EyeClosureSignal { left: Some(0.05), right: Some(0.9) };
    for ts in (0..400).step_by(50) {
        g.arbitrate_closure(ts, &mut signal);
    }
    assert!(
        signal.right.map(|r| (r - 0.9).abs() < 1e-4).unwrap_or(false),
        "wink within the window must not be suppressed"
    );
}
