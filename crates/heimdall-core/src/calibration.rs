//! Calibration: feature vector, polynomial ridge regression, profile schema,
//! layout fingerprints, validation metrics, and multi-display selection.
//! Mirrors `docs/03-calibration.md` and `docs/02-gaze-estimation.md` §4.

use crate::tracker::{DisplayRect, Point};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use thiserror::Error;

/// Number of raw features in the calibration feature vector.
pub const FEATURE_DIM: usize = 19;
/// Current feature-vector schema (bump when the feature set changes).
pub const FEATURE_VERSION: u32 = 1;
/// Current calibration profile schema.
pub const PROFILE_SCHEMA_VERSION: u32 = 1;
/// Polynomial expansion degree used by the ridge mapping.
pub const POLY_DEGREE: u32 = 2;
/// Number of terms after degree-2 expansion of the 19-dim feature vector.
pub const POLY_TERMS: usize = 1 + FEATURE_DIM + FEATURE_DIM * (FEATURE_DIM + 1) / 2;

/// Named indices of the feature vector (docs/02 §4).
pub mod feature_index {
    pub const BIAS: usize = 0;
    pub const GAZE_YAW: usize = 1;
    pub const GAZE_PITCH: usize = 2;
    pub const GAZE_X: usize = 3;
    pub const GAZE_Y: usize = 4;
    pub const GAZE_CONF: usize = 5;
    pub const GAZE_ENTROPY: usize = 6;
    pub const FACE_CX: usize = 7;
    pub const FACE_CY: usize = 8;
    pub const FACE_W: usize = 9;
    pub const HEAD_YAW: usize = 10;
    pub const HEAD_PITCH: usize = 11;
    pub const HEAD_ROLL: usize = 12;
    pub const IRIS_LX: usize = 13;
    pub const IRIS_LY: usize = 14;
    pub const IRIS_RX: usize = 15;
    pub const IRIS_RY: usize = 16;
    pub const IOD: usize = 17;
    pub const FACE_ASPECT: usize = 18;
}

/// The 19-dimensional feature vector produced per frame by the vision pipeline.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct FeatureVector {
    pub values: [f32; FEATURE_DIM],
}

impl FeatureVector {
    pub const fn new(values: [f32; FEATURE_DIM]) -> Self {
        Self { values }
    }

    pub const fn zeros() -> Self {
        Self { values: [0.0; FEATURE_DIM] }
    }

    pub fn as_slice(&self) -> &[f32; FEATURE_DIM] {
        &self.values
    }

    pub fn from_slice(values: &[f32]) -> Option<Self> {
        if values.len() != FEATURE_DIM {
            return None;
        }
        let mut out = [0.0_f32; FEATURE_DIM];
        out.copy_from_slice(values);
        Some(Self { values: out })
    }
}

/// One collected calibration sample with its known normalised target.
#[derive(Debug, Clone, PartialEq)]
pub struct CalibrationSample {
    pub features: FeatureVector,
    /// Target u coordinate in [0, 1] within the display.
    pub target_u: f32,
    /// Target v coordinate in [0, 1] within the display.
    pub target_v: f32,
    /// Confidence weight from the vision pipeline (0..=1+).
    pub weight: f32,
    /// Index of the calibration grid point this sample was collected for.
    pub point_index: usize,
}

/// Calibration errors.
#[derive(Debug, Clone, PartialEq, Error)]
pub enum CalibrationError {
    #[error("no calibration samples")]
    NoSamples,
    #[error("no usable calibration samples")]
    NoUsableSamples,
    #[error("invalid calibration sample: {0}")]
    InvalidSample(String),
    #[error("linear solve failed: {0}")]
    SolveFailed(String),
    #[error("refinement fit failed: {0}")]
    RefinementFitFailed(String),
}

/// Post-calibration affine refinement fitted from diagnostic ground truth.
///
/// Applied after the ridge mapping and recentre bias, before clamping:
/// `u' = gain_u * u + offset_u`, `v' = gain_v * v + offset_v` (normalized
/// display coordinates). Composes with an existing refinement so repeated
/// diagnostic rounds converge instead of overwriting each other.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct AffineRefinement {
    pub gain_u: f32,
    pub gain_v: f32,
    pub offset_u: f32,
    pub offset_v: f32,
}

impl AffineRefinement {
    /// Identity (no correction).
    pub const IDENTITY: Self = Self { gain_u: 1.0, gain_v: 1.0, offset_u: 0.0, offset_v: 0.0 };

    /// Applies the correction to normalized coordinates.
    pub fn apply(&self, u: f64, v: f64) -> (f64, f64) {
        (
            self.gain_u as f64 * u + self.offset_u as f64,
            self.gain_v as f64 * v + self.offset_v as f64,
        )
    }

    /// Composes `self` after `earlier`: applying the result equals applying
    /// `earlier`, then `self`.
    pub fn compose_after(&self, earlier: AffineRefinement) -> AffineRefinement {
        AffineRefinement {
            gain_u: self.gain_u * earlier.gain_u,
            gain_v: self.gain_v * earlier.gain_v,
            offset_u: self.gain_u * earlier.offset_u + self.offset_u,
            offset_v: self.gain_v * earlier.offset_v + self.offset_v,
        }
    }
}

/// Least-squares per-axis affine correction mapping current `(u, v)`
/// predictions to ground-truth targets.
///
/// Requires at least 4 pairs with meaningful spread on both axes; gains are
/// clamped to `[0.5, 2.0]` and offsets to `[-0.5, 0.5]` so a degenerate fit
/// cannot produce wild predictions.
pub fn fit_affine_refinement(
    pred: &[(f32, f32)],
    truth: &[(f32, f32)],
) -> Result<AffineRefinement, CalibrationError> {
    const NO_SPREAD: &str = "predictions have no spread on one axis";
    if pred.len() != truth.len() || pred.len() < 4 {
        return Err(CalibrationError::RefinementFitFailed(
            "need at least 4 prediction/truth pairs".into(),
        ));
    }
    let axis = |p: &[f32], t: &[f32]| -> Result<(f32, f32), CalibrationError> {
        let n = p.len() as f64;
        let mp = p.iter().map(|&x| x as f64).sum::<f64>() / n;
        let mt = t.iter().map(|&x| x as f64).sum::<f64>() / n;
        let var = p.iter().map(|&x| (x as f64 - mp).powi(2)).sum::<f64>();
        if var < 1e-6 {
            return Err(CalibrationError::RefinementFitFailed(NO_SPREAD.into()));
        }
        let cov = p.iter().zip(t).map(|(&x, &y)| (x as f64 - mp) * (y as f64 - mt)).sum::<f64>();
        let gain = (cov / var).clamp(0.5, 2.0);
        let offset = (mt - gain * mp).clamp(-0.5, 0.5);
        Ok((gain as f32, offset as f32))
    };
    let (gain_u, offset_u) = axis(
        &pred.iter().map(|p| p.0).collect::<Vec<_>>(),
        &truth.iter().map(|t| t.0).collect::<Vec<_>>(),
    )?;
    let (gain_v, offset_v) = axis(
        &pred.iter().map(|p| p.1).collect::<Vec<_>>(),
        &truth.iter().map(|t| t.1).collect::<Vec<_>>(),
    )?;
    Ok(AffineRefinement { gain_u, gain_v, offset_u, offset_v })
}

/// Feature standardisation statistics stored with a profile.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FeatureStats {
    pub mean: Vec<f32>,
    pub std: Vec<f32>,
}

impl FeatureStats {
    /// Fits mean/std over the supplied samples (unweighted, valid samples only).
    pub fn fit(samples: &[CalibrationSample]) -> Self {
        let n = samples.len();
        if n == 0 {
            return Self { mean: vec![0.0; FEATURE_DIM], std: vec![1.0; FEATURE_DIM] };
        }
        let mut mean = vec![0.0_f64; FEATURE_DIM];
        for sample in samples {
            for i in 0..FEATURE_DIM {
                mean[i] += sample.features.values[i] as f64;
            }
        }
        for value in &mut mean {
            *value /= n as f64;
        }
        let mut variance = vec![0.0_f64; FEATURE_DIM];
        for sample in samples {
            for i in 0..FEATURE_DIM {
                let diff = sample.features.values[i] as f64 - mean[i];
                variance[i] += diff * diff;
            }
        }
        let mut std = Vec::with_capacity(FEATURE_DIM);
        for i in 0..FEATURE_DIM {
            let v = (variance[i] / n as f64).sqrt();
            std.push(if v < 1e-6 { 1.0 } else { v as f32 });
        }
        Self { mean: mean.into_iter().map(|m| m as f32).collect(), std }
    }

    /// Standardises a raw feature vector: `(x - mean) / std`.
    pub fn standardize(&self, features: &FeatureVector) -> [f64; FEATURE_DIM] {
        let mut out = [0.0_f64; FEATURE_DIM];
        for i in 0..FEATURE_DIM {
            let mean = self.mean.get(i).copied().unwrap_or(0.0) as f64;
            let std = self.std.get(i).copied().unwrap_or(1.0).max(1e-6) as f64;
            out[i] = (features.values[i] as f64 - mean) / std;
        }
        out
    }
}

/// Degree-2 polynomial expansion: `[1, z_i, z_i * z_j for i <= j]`.
pub fn expand_polynomial(z: &[f64; FEATURE_DIM]) -> Vec<f64> {
    let mut out = Vec::with_capacity(POLY_TERMS);
    out.push(1.0);
    out.extend_from_slice(z);
    for i in 0..FEATURE_DIM {
        for j in i..FEATURE_DIM {
            out.push(z[i] * z[j]);
        }
    }
    debug_assert_eq!(out.len(), POLY_TERMS);
    out
}

fn dot(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b.iter()).map(|(x, y)| x * y).sum()
}

/// Fitted ridge mapping from features to normalised display coordinates.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RidgeFit {
    pub standardizer: FeatureStats,
    pub weights_u: Vec<f64>,
    pub weights_v: Vec<f64>,
    pub lambda: f64,
}

impl RidgeFit {
    /// Predicts normalised display coordinates `(u, v)`.
    pub fn predict_uv(&self, features: &FeatureVector) -> (f32, f32) {
        let z = self.standardizer.standardize(features);
        let phi = expand_polynomial(&z);
        let u = dot(&self.weights_u, &phi) as f32;
        let v = dot(&self.weights_v, &phi) as f32;
        (u, v)
    }
}

/// Options for [`fit_ridge`].
#[derive(Debug, Clone, PartialEq)]
pub struct FitOptions {
    pub lambda_candidates: Vec<f64>,
    pub outlier_mad_threshold: f64,
    pub max_refits: u8,
}

impl Default for FitOptions {
    fn default() -> Self {
        Self {
            lambda_candidates: vec![1e-4, 1e-2, 1e-1, 1.0],
            outlier_mad_threshold: 4.0,
            max_refits: 1,
        }
    }
}

fn validate_samples(
    samples: &[CalibrationSample],
) -> Result<Vec<CalibrationSample>, CalibrationError> {
    if samples.is_empty() {
        return Err(CalibrationError::NoSamples);
    }
    let mut usable = Vec::new();
    for sample in samples {
        if !sample.weight.is_finite() || sample.weight <= 0.0 {
            continue;
        }
        if !sample.target_u.is_finite() || !sample.target_v.is_finite() {
            continue;
        }
        if sample.features.values.iter().any(|v| !v.is_finite()) {
            return Err(CalibrationError::InvalidSample(
                "feature vector contains a non-finite value".into(),
            ));
        }
        usable.push(sample.clone());
    }
    if usable.is_empty() {
        return Err(CalibrationError::NoUsableSamples);
    }
    Ok(usable)
}

fn point_weights(samples: &[CalibrationSample]) -> Vec<f64> {
    let mut counts: BTreeMap<usize, usize> = BTreeMap::new();
    for sample in samples {
        *counts.entry(sample.point_index).or_insert(0) += 1;
    }
    samples
        .iter()
        .map(|s| {
            let count = counts.get(&s.point_index).copied().unwrap_or(1).max(1) as f64;
            s.weight as f64 / count
        })
        .collect()
}

/// Solves `A X = B` for an `n x n` matrix and `n x nrhs` right-hand side using
/// Gaussian elimination with partial pivoting. Inputs and outputs are row-major.
fn solve_linear_multi(
    a: &[f64],
    n: usize,
    b: &mut [f64],
    nrhs: usize,
) -> Result<(), CalibrationError> {
    let mut m = a.to_vec();
    for col in 0..n {
        let mut pivot = col;
        let mut max_abs = m[col * n + col].abs();
        for row in (col + 1)..n {
            let v = m[row * n + col].abs();
            if v > max_abs {
                max_abs = v;
                pivot = row;
            }
        }
        if max_abs < 1e-12 {
            return Err(CalibrationError::SolveFailed(format!(
                "matrix is singular at column {col}"
            )));
        }
        if pivot != col {
            for c in 0..n {
                m.swap(col * n + c, pivot * n + c);
            }
            for k in 0..nrhs {
                b.swap(col * nrhs + k, pivot * nrhs + k);
            }
        }
        let piv = m[col * n + col];
        for row in (col + 1)..n {
            let factor = m[row * n + col] / piv;
            if factor == 0.0 {
                continue;
            }
            m[row * n + col] = 0.0;
            for c in (col + 1)..n {
                m[row * n + c] -= factor * m[col * n + c];
            }
            for k in 0..nrhs {
                b[row * nrhs + k] -= factor * b[col * nrhs + k];
            }
        }
    }
    for col in (0..n).rev() {
        for k in 0..nrhs {
            let mut sum = b[col * nrhs + k];
            for c in (col + 1)..n {
                sum -= m[col * n + c] * b[c * nrhs + k];
            }
            b[col * nrhs + k] = sum / m[col * n + col];
        }
    }
    Ok(())
}

/// Fits a ridge model with a fixed lambda.
fn fit_with_lambda(
    samples: &[CalibrationSample],
    lambda: f64,
) -> Result<RidgeFit, CalibrationError> {
    let stats = FeatureStats::fit(samples);
    let weights = point_weights(samples);
    let f = POLY_TERMS;
    let mut ata = vec![0.0_f64; f * f];
    let mut aty = vec![0.0_f64; f * 2];

    for (sample, weight) in samples.iter().zip(weights.iter()) {
        let z = stats.standardize(&sample.features);
        let phi = expand_polynomial(&z);
        for i in 0..f {
            let wphi = weight * phi[i];
            if wphi == 0.0 {
                continue;
            }
            let row = i * f;
            for j in 0..f {
                ata[row + j] += wphi * phi[j];
            }
            aty[i * 2] += wphi * sample.target_u as f64;
            aty[i * 2 + 1] += wphi * sample.target_v as f64;
        }
    }
    for i in 0..f {
        ata[i * f + i] += lambda;
    }
    solve_linear_multi(&ata, f, &mut aty, 2)?;
    let weights_u = (0..f).map(|i| aty[i * 2]).collect();
    let weights_v = (0..f).map(|i| aty[i * 2 + 1]).collect();
    Ok(RidgeFit { standardizer: stats, weights_u, weights_v, lambda })
}

struct GroupAccumulator {
    ata: Vec<f64>,
    aty: Vec<f64>,
}

/// Picks lambda by grouped leave-one-point-out cross validation.
fn select_lambda(
    samples: &[CalibrationSample],
    candidates: &[f64],
) -> Result<f64, CalibrationError> {
    if candidates.is_empty() {
        return Ok(1e-2);
    }
    let mut sample_points: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    let mut counts: BTreeMap<usize, usize> = BTreeMap::new();
    for (idx, sample) in samples.iter().enumerate() {
        sample_points.entry(sample.point_index).or_default().push(idx);
        *counts.entry(sample.point_index).or_insert(0) += 1;
    }
    if sample_points.len() < 2 {
        return Ok(candidates[candidates.len() / 2]);
    }

    let stats = FeatureStats::fit(samples);
    let f = POLY_TERMS;
    let mut phis: Vec<Vec<f64>> = Vec::with_capacity(samples.len());
    for sample in samples {
        let z = stats.standardize(&sample.features);
        phis.push(expand_polynomial(&z));
    }

    let mut groups: BTreeMap<usize, GroupAccumulator> = BTreeMap::new();
    let mut total_ata = vec![0.0_f64; f * f];
    let mut total_aty = vec![0.0_f64; f * 2];

    for (idx, sample) in samples.iter().enumerate() {
        let count = counts.get(&sample.point_index).copied().unwrap_or(1).max(1) as f64;
        let weight = sample.weight as f64 / count;
        let phi = &phis[idx];
        let group = groups.entry(sample.point_index).or_insert_with(|| GroupAccumulator {
            ata: vec![0.0_f64; f * f],
            aty: vec![0.0_f64; f * 2],
        });
        for i in 0..f {
            let wphi = weight * phi[i];
            if wphi == 0.0 {
                continue;
            }
            let row = i * f;
            for j in 0..f {
                let contribution = wphi * phi[j];
                group.ata[row + j] += contribution;
                total_ata[row + j] += contribution;
            }
            let cu = wphi * sample.target_u as f64;
            let cv = wphi * sample.target_v as f64;
            group.aty[i * 2] += cu;
            group.aty[i * 2 + 1] += cv;
            total_aty[i * 2] += cu;
            total_aty[i * 2 + 1] += cv;
        }
    }

    let mut best_lambda = candidates[0];
    let mut best_error = f64::INFINITY;

    for &lambda in candidates {
        let mut fold = vec![0.0_f64; f * f];
        let mut rhs = vec![0.0_f64; f * 2];
        let mut sum_error = 0.0_f64;
        for (point, indices) in &sample_points {
            // Fold matrix = total - held-out group + lambda * I.
            let group = &groups[point];
            for i in 0..(f * f) {
                fold[i] = total_ata[i] - group.ata[i];
            }
            for i in 0..f {
                fold[i * f + i] += lambda;
            }
            for i in 0..(f * 2) {
                rhs[i] = total_aty[i] - group.aty[i];
            }
            if solve_linear_multi(&fold, f, &mut rhs, 2).is_err() {
                sum_error = f64::INFINITY;
                break;
            }
            for &idx in indices {
                let phi = &phis[idx];
                let mut pred_u = 0.0_f64;
                let mut pred_v = 0.0_f64;
                for i in 0..f {
                    pred_u += rhs[i * 2] * phi[i];
                    pred_v += rhs[i * 2 + 1] * phi[i];
                }
                let du = pred_u - samples[idx].target_u as f64;
                let dv = pred_v - samples[idx].target_v as f64;
                sum_error += (du * du + dv * dv).sqrt();
            }
        }
        if sum_error < best_error {
            best_error = sum_error;
            best_lambda = lambda;
        }
    }
    Ok(best_lambda)
}

fn median_sorted(sorted: &[f32]) -> f32 {
    if sorted.is_empty() {
        return 0.0;
    }
    let mid = sorted.len() / 2;
    if sorted.len() % 2 == 0 {
        (sorted[mid - 1] + sorted[mid]) / 2.0
    } else {
        sorted[mid]
    }
}

/// Fits separate polynomial ridge models for `u` and `v` over selected feature
/// indices, expressing the result in the fixed [`POLY_TERMS`] layout.
pub fn fit_poly_ridge_axes(
    samples: &[CalibrationSample],
    u_indices: &[usize],
    v_indices: &[usize],
    degree: u32,
    lambda: f64,
) -> Result<RidgeFit, CalibrationError> {
    let usable = validate_samples(samples)?;
    let stats = FeatureStats::fit(&usable);
    let weights = point_weights(&usable);
    if u_indices.iter().chain(v_indices.iter()).any(|&idx| idx >= FEATURE_DIM) {
        return Err(CalibrationError::InvalidSample("feature index out of range".into()));
    }
    let degree = degree.clamp(1, 2) as usize;
    let quadratic_index = |i: usize, j: usize| -> usize {
        let (a, b) = if i <= j { (i, j) } else { (j, i) };
        1 + FEATURE_DIM + a * FEATURE_DIM - (a * a.saturating_sub(1)) / 2 + (b - a)
    };
    let fit_axis = |indices: &[usize], axis: usize| -> Result<Vec<f64>, CalibrationError> {
        let m = if degree == 1 {
            1 + indices.len()
        } else {
            1 + indices.len() + indices.len() * (indices.len() + 1) / 2
        };
        let mut ata = vec![0.0_f64; m * m];
        let mut rhs = vec![0.0_f64; m];
        for (sample, weight) in usable.iter().zip(weights.iter()) {
            let z = stats.standardize(&sample.features);
            let mut phi = Vec::with_capacity(m);
            phi.push(1.0);
            for &idx in indices {
                phi.push(z[idx]);
            }
            if degree >= 2 {
                for (a, &ia) in indices.iter().enumerate() {
                    for &ib in &indices[a..] {
                        phi.push(z[ia] * z[ib]);
                    }
                }
            }
            let target = if axis == 0 { sample.target_u } else { sample.target_v } as f64;
            for i in 0..m {
                let wphi = weight * phi[i];
                for j in 0..m {
                    ata[i * m + j] += wphi * phi[j];
                }
                rhs[i] += wphi * target;
            }
        }
        for i in 0..m {
            ata[i * m + i] += lambda;
        }
        solve_linear_multi(&ata, m, &mut rhs, 1)?;
        Ok(rhs)
    };
    let u_sol = fit_axis(u_indices, 0)?;
    let v_sol = fit_axis(v_indices, 1)?;
    let mut weights_u = vec![0.0_f64; POLY_TERMS];
    let mut weights_v = vec![0.0_f64; POLY_TERMS];
    let scatter = |indices: &[usize], sol: &[f64], weights: &mut [f64]| {
        weights[0] = sol[0];
        for (k, &idx) in indices.iter().enumerate() {
            weights[1 + idx] = sol[1 + k];
        }
        if degree >= 2 {
            let mut pos = 1 + indices.len();
            for a in 0..indices.len() {
                for b in a..indices.len() {
                    weights[quadratic_index(indices[a], indices[b])] = sol[pos];
                    pos += 1;
                }
            }
        }
    };
    scatter(u_indices, &u_sol, &mut weights_u);
    scatter(v_indices, &v_sol, &mut weights_v);
    Ok(RidgeFit { standardizer: stats, weights_u, weights_v, lambda })
}

/// Fits the ridge mapping with LOSO lambda selection and one outlier-rejection refit.
pub fn fit_ridge(
    samples: &[CalibrationSample],
    options: &FitOptions,
) -> Result<RidgeFit, CalibrationError> {
    let usable = validate_samples(samples)?;
    let lambda = select_lambda(&usable, &options.lambda_candidates)?;
    let mut fit = fit_with_lambda(&usable, lambda)?;

    let mut refits = 0;
    while refits < options.max_refits {
        let mut residuals: Vec<(usize, f32)> = usable
            .iter()
            .enumerate()
            .map(|(idx, sample)| {
                let (u, v) = fit.predict_uv(&sample.features);
                let du = u - sample.target_u;
                let dv = v - sample.target_v;
                (idx, (du * du + dv * dv).sqrt())
            })
            .collect();
        let mut sorted: Vec<f32> = residuals.iter().map(|(_, r)| *r).collect();
        sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let median = median_sorted(&sorted);
        let mut deviations: Vec<f32> = residuals.iter().map(|(_, r)| (r - median).abs()).collect();
        deviations.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let mad = median_sorted(&deviations);
        let threshold = options.outlier_mad_threshold as f32 * mad;
        if mad <= 1e-9 || !threshold.is_finite() {
            break;
        }
        residuals.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        let kept: Vec<CalibrationSample> = usable
            .iter()
            .enumerate()
            .filter(|(idx, _)| {
                residuals
                    .iter()
                    .find(|(i, _)| i == idx)
                    .map(|(_, r)| *r <= threshold)
                    .unwrap_or(true)
            })
            .map(|(_, sample)| sample.clone())
            .collect();
        if kept.len() < usable.len() && kept.len() * 5 >= usable.len() * 4 {
            fit = fit_with_lambda(&kept, lambda)?;
            refits += 1;
        } else {
            break;
        }
    }
    Ok(fit)
}

/// Classification of a calibration validation run (docs/03 §5.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ValidationStatus {
    Pass,
    Warn,
    Fail,
    Unvalidated,
}

/// Summary metrics for a validation run.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ValidationMetrics {
    pub sample_count: usize,
    pub median_px: f32,
    pub p90_px: f32,
    pub max_px: f32,
    pub median_deg: f32,
    pub p90_deg: f32,
    pub max_deg: f32,
    pub status: ValidationStatus,
}

impl ValidationMetrics {
    pub const fn unvalidated() -> Self {
        Self {
            sample_count: 0,
            median_px: 0.0,
            p90_px: 0.0,
            max_px: 0.0,
            median_deg: 0.0,
            p90_deg: 0.0,
            max_deg: 0.0,
            status: ValidationStatus::Unvalidated,
        }
    }
}

/// Converts a pixel error to degrees using the display's pixels-per-degree scale.
pub fn pixels_to_degrees(px: f32, pixels_per_degree: f32) -> f32 {
    let ppd = pixels_per_degree.max(1e-3);
    let focal_px = ppd * 180.0 / std::f32::consts::PI;
    (px / focal_px).atan().to_degrees()
}

/// Applies the Pass/Warn/Fail thresholds from docs/03 §5.2.
pub fn classify_validation(median_deg: f32, p90_deg: f32) -> ValidationStatus {
    // Webcam gaze reality: 2-4 deg median is typical for consumer cameras
    // (dedicated IR trackers reach ~1 deg). Pass demands a strong session;
    // Warn is usable-but-degraded (accepted with --accept-warn); anything
    // beyond 4 deg median or 6 deg p90 indicates a broken mapping.
    if median_deg <= 2.5 && p90_deg <= 4.0 {
        ValidationStatus::Pass
    } else if median_deg <= 4.0 && p90_deg <= 6.0 {
        ValidationStatus::Warn
    } else {
        ValidationStatus::Fail
    }
}

/// Computes validation metrics from per-check-point pixel errors.
pub fn compute_validation_metrics(errors_px: &[f32], pixels_per_degree: f32) -> ValidationMetrics {
    if errors_px.is_empty() {
        return ValidationMetrics::unvalidated();
    }
    let mut sorted = errors_px.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let n = sorted.len();
    let median_px = median_sorted(&sorted);
    let p90_index = (((0.9 * n as f64).ceil() as usize).saturating_sub(1)).min(n - 1);
    let p90_px = sorted[p90_index];
    let max_px = *sorted.last().unwrap_or(&0.0);
    let median_deg = pixels_to_degrees(median_px, pixels_per_degree);
    let p90_deg = pixels_to_degrees(p90_px, pixels_per_degree);
    let max_deg = pixels_to_degrees(max_px, pixels_per_degree);
    let status = classify_validation(median_deg, p90_deg);
    ValidationMetrics {
        sample_count: n,
        median_px,
        p90_px,
        max_px,
        median_deg,
        p90_deg,
        max_deg,
        status,
    }
}

// --- Profile schema -------------------------------------------------------

/// Serialisable model identity stored in a profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ModelRef {
    pub id: String,
    pub version: String,
}

/// Camera identity stored in a profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct CameraRef {
    pub name: String,
    pub id: String,
}

/// Viewing distance assumption used only for degree reporting.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct GeometryAssumption {
    pub viewing_distance_cm: f32,
}

impl Default for GeometryAssumption {
    fn default() -> Self {
        Self { viewing_distance_cm: 60.0 }
    }
}

/// Calibration grid layout.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct GridSpec {
    pub cols: u32,
    pub rows: u32,
    pub margin: f32,
}

impl Default for GridSpec {
    fn default() -> Self {
        Self { cols: 3, rows: 3, margin: 0.1 }
    }
}

/// Per-display calibration data.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DisplayCalibration {
    pub display_id: String,
    pub rect: DisplayRect,
    pub scale: f32,
    pub grid: GridSpec,
    pub weights_u: Vec<f64>,
    pub weights_v: Vec<f64>,
    /// Pixel bias applied for a recentre/nudge.
    pub bias_recentre_px: [f32; 2],
    /// Diagnostic-driven affine correction (fitted after calibration).
    #[serde(default)]
    pub refinement: Option<AffineRefinement>,
    pub validation: ValidationMetrics,
}

/// Mapping configuration for a calibration profile.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MappingProfile {
    pub kind: String,
    pub poly_degree: u32,
    pub lambda: f64,
    pub displays: Vec<DisplayCalibration>,
    pub selection: String,
}

/// Overall validity of a stored calibration profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProfileStatus {
    Valid,
    Degraded,
    Unvalidated,
    Stale,
}

/// Full calibration profile as persisted (encrypted) on disk.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CalibrationProfile {
    pub schema_version: u32,
    pub profile_id: String,
    pub created_at: String,
    pub app_version: String,
    pub model: ModelRef,
    pub feature_version: u32,
    pub layout_fingerprint: String,
    pub camera: CameraRef,
    pub geometry_assumption: GeometryAssumption,
    pub feature_stats: FeatureStats,
    pub mapping: MappingProfile,
    pub blink_profile_ref: Option<String>,
    pub status: ProfileStatus,
}

/// Prediction and mapping interface implemented by calibration profiles.
pub trait ScreenMapping {
    /// Predicts normalised display coordinates for `display_id`, or `None` when
    /// that display is not calibrated.
    fn predict_uv(&self, display_id: &str, features: &FeatureVector) -> Option<(f32, f32)>;

    /// Predicts logical desktop coordinates inside `rect` (clamped, with recentre bias).
    fn predict_in_rect(
        &self,
        display_id: &str,
        rect: &DisplayRect,
        features: &FeatureVector,
    ) -> Option<Point> {
        let (u, v) = self.predict_uv(display_id, features)?;
        Some(rect.clamp(Point::new(rect.x + u * rect.w, rect.y + v * rect.h)))
    }
}

impl ScreenMapping for CalibrationProfile {
    fn predict_uv(&self, display_id: &str, features: &FeatureVector) -> Option<(f32, f32)> {
        let display = self.mapping.displays.iter().find(|d| d.display_id == display_id)?;
        let z = self.feature_stats.standardize(features);
        let phi = expand_polynomial(&z);
        let mut u = dot(&display.weights_u, &phi)
            + display.bias_recentre_px[0] as f64 / display.rect.w.max(1.0) as f64;
        let mut v = dot(&display.weights_v, &phi)
            + display.bias_recentre_px[1] as f64 / display.rect.h.max(1.0) as f64;
        if let Some(refinement) = &display.refinement {
            let (ru, rv) = refinement.apply(u, v);
            u = ru;
            v = rv;
        }
        u = u.clamp(-0.02, 1.02);
        v = v.clamp(-0.02, 1.02);
        Some((u as f32, v as f32))
    }
}

// --- Fingerprint ----------------------------------------------------------

/// Display entry contributing to a layout fingerprint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FingerprintDisplay {
    pub id: String,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub scale_millis: u32,
    pub x: i32,
    pub y: i32,
}

/// Inputs hashed into the profile fingerprint (docs/03 §4.4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FingerprintInputs {
    pub displays: Vec<FingerprintDisplay>,
    pub camera_id: String,
    pub model_id: String,
    pub model_version: String,
    pub feature_version: u32,
    pub schema_version: u32,
}

/// Computes a stable `sha256:<hex>` fingerprint over display layout, camera,
/// model identity, feature version, and schema version.
pub fn compute_layout_fingerprint(inputs: &FingerprintInputs) -> String {
    let mut displays = inputs.displays.clone();
    displays.sort_by(|a, b| a.id.cmp(&b.id));
    let mut canonical = String::new();
    canonical.push_str(&format!("schema={};", inputs.schema_version));
    canonical.push_str(&format!("feature={};", inputs.feature_version));
    canonical.push_str(&format!("camera={};", inputs.camera_id));
    canonical.push_str(&format!("model={}:{};", inputs.model_id, inputs.model_version));
    for display in &displays {
        canonical.push_str(&format!(
            "display={}:{}:{}x{}@{}:{},{};",
            display.id,
            display.name,
            display.width,
            display.height,
            display.scale_millis,
            display.x,
            display.y
        ));
    }
    let mut hasher = Sha256::new();
    hasher.update(canonical.as_bytes());
    format!("sha256:{}", hex::encode(hasher.finalize()))
}

// --- Multi-display selection ---------------------------------------------

/// One display's predicted position and calibration error for selection.
#[derive(Debug, Clone, PartialEq)]
pub struct DisplayCandidate {
    pub display_id: String,
    pub u: f32,
    pub v: f32,
    pub median_error_deg: f32,
}

/// Chooses among calibrated displays with interior-preference and hysteresis
/// (docs/03 §4.3). Never used mid-gesture (caller freezes selection then).
#[derive(Debug, Clone)]
pub struct DisplaySelector {
    hysteresis_ms: u64,
    current: Option<String>,
    candidate: Option<(String, u64)>,
}

impl DisplaySelector {
    pub fn new(hysteresis_ms: u64) -> Self {
        Self { hysteresis_ms, current: None, candidate: None }
    }

    pub fn current(&self) -> Option<&str> {
        self.current.as_deref()
    }

    pub fn reset(&mut self) {
        self.current = None;
        self.candidate = None;
    }

    fn interior(candidate: &DisplayCandidate) -> bool {
        (0.05..=0.95).contains(&candidate.u) && (0.05..=0.95).contains(&candidate.v)
    }

    /// Updates selection using candidate predictions at `now_ms`, returning the
    /// active display id (cloned).
    pub fn update(&mut self, now_ms: u64, candidates: &[DisplayCandidate]) -> Option<String> {
        if candidates.is_empty() {
            return self.current.clone();
        }
        let interior_best = candidates.iter().filter(|c| Self::interior(c)).min_by(|a, b| {
            a.median_error_deg.partial_cmp(&b.median_error_deg).unwrap_or(std::cmp::Ordering::Equal)
        });
        let best = match interior_best {
            Some(c) => c,
            None => candidates
                .iter()
                .min_by(|a, b| {
                    a.median_error_deg
                        .partial_cmp(&b.median_error_deg)
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .expect("candidates is non-empty"),
        };

        if self.current.as_deref() == Some(best.display_id.as_str()) {
            self.candidate = None;
            return self.current.clone();
        }
        match &self.candidate {
            Some((id, since)) if id == &best.display_id => {
                if now_ms.saturating_sub(*since) >= self.hysteresis_ms {
                    self.current = Some(best.display_id.clone());
                    self.candidate = None;
                }
            }
            _ => {
                self.candidate = Some((best.display_id.clone(), now_ms));
            }
        }
        self.current.clone()
    }
}
