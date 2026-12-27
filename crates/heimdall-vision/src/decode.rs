//! Output decoding helpers for ONNX models (L2CS-style bin logits + regression).

use crate::observation::GazeVector;

/// Numerically stable softmax.
pub fn softmax(logits: &[f32]) -> Vec<f32> {
    if logits.is_empty() {
        return Vec::new();
    }
    let max = logits.iter().cloned().fold(f32::NEG_INFINITY, f32::max);
    let mut sum = 0.0_f32;
    let mut out = Vec::with_capacity(logits.len());
    for &logit in logits {
        let e = (logit - max).exp();
        out.push(e);
        sum += e;
    }
    if sum <= 0.0 || !sum.is_finite() {
        let uniform = 1.0 / logits.len() as f32;
        return vec![uniform; logits.len()];
    }
    for p in &mut out {
        *p /= sum;
    }
    out
}

/// Shannon entropy of a probability distribution normalised to `[0, 1]`.
pub fn normalized_entropy(probs: &[f32]) -> f32 {
    let n = probs.len();
    if n <= 1 {
        return 0.0;
    }
    let mut entropy = 0.0_f32;
    for &p in probs {
        if p > 1e-9 {
            entropy -= p * p.ln();
        }
    }
    (entropy / (n as f32).ln()).clamp(0.0, 1.0)
}

fn expectation(probs: &[f32], range_deg: (f32, f32)) -> f32 {
    let n = probs.len();
    if n == 0 {
        return 0.0;
    }
    let lo = range_deg.0;
    let span = range_deg.1 - range_deg.0;
    let mut sum = 0.0_f32;
    for (i, &p) in probs.iter().enumerate() {
        let angle = lo + (i as f32 + 0.5) / n as f32 * span;
        sum += p * angle;
    }
    sum
}

/// Decodes yaw/pitch classification bins and optional regression outputs into a
/// [`GazeVector`]. When a regression value is present it takes precedence over
/// the bin expectation for that axis.
pub fn decode_gaze_bins(
    yaw_logits: &[f32],
    pitch_logits: &[f32],
    yaw_reg: Option<f32>,
    pitch_reg: Option<f32>,
    yaw_range_deg: (f32, f32),
    pitch_range_deg: (f32, f32),
) -> GazeVector {
    let yaw_probs = softmax(yaw_logits);
    let pitch_probs = softmax(pitch_logits);
    let yaw = yaw_reg.unwrap_or_else(|| expectation(&yaw_probs, yaw_range_deg));
    let pitch = pitch_reg.unwrap_or_else(|| expectation(&pitch_probs, pitch_range_deg));

    let yaw_rad = yaw.to_radians();
    let pitch_rad = pitch.to_radians();
    let x = yaw_rad.sin() * pitch_rad.cos();
    let y = pitch_rad.sin();

    let entropy = 0.5 * (normalized_entropy(&yaw_probs) + normalized_entropy(&pitch_probs));
    let confidence = (1.0 - entropy).clamp(0.0, 1.0);
    GazeVector { yaw_deg: yaw, pitch_deg: pitch, x, y, confidence, entropy }
}
