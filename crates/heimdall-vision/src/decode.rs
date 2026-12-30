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

/// Bin logits and optional regression values extracted from raw gaze outputs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GazeBinLogits<'a> {
    pub yaw: &'a [f32],
    pub pitch: &'a [f32],
    pub yaw_reg: Option<f32>,
    pub pitch_reg: Option<f32>,
}

/// Splits raw gaze model outputs into yaw/pitch bin logits.
///
/// Supports either one flattened tensor `[yaw_bins..., pitch_bins..., yaw_reg?, pitch_reg?]`
/// or separate tensors (matched by output name when available, otherwise by order).
pub fn split_gaze_outputs<'a>(
    outputs: &'a [Vec<f32>],
    output_names: &[String],
    bins: usize,
) -> Result<GazeBinLogits<'a>, String> {
    if bins == 0 {
        return Err("gaze model must define at least one bin".into());
    }
    if outputs.is_empty() {
        return Err("gaze model returned no outputs".into());
    }
    if outputs.len() == 1 {
        let flat = outputs[0].as_slice();
        if flat.len() < bins * 2 {
            return Err(format!(
                "single gaze output has {} values, expected at least {} (yaw/pitch bins)",
                flat.len(),
                bins * 2
            ));
        }
        let (yaw_reg, pitch_reg) = if flat.len() >= bins * 2 + 2 {
            (Some(flat[bins * 2]), Some(flat[bins * 2 + 1]))
        } else {
            (None, None)
        };
        return Ok(GazeBinLogits {
            yaw: &flat[..bins],
            pitch: &flat[bins..bins * 2],
            yaw_reg,
            pitch_reg,
        });
    }
    let find = |needle: &str| -> Option<usize> {
        output_names.iter().position(|name| name.trim().eq_ignore_ascii_case(needle)).or_else(
            || output_names.iter().position(|name| name.to_ascii_lowercase().contains(needle)),
        )
    };
    let (yaw_index, pitch_index) = match (find("yaw"), find("pitch")) {
        (Some(yaw), Some(pitch)) if yaw != pitch => (yaw, pitch),
        _ => (0, 1),
    };
    let yaw = outputs.get(yaw_index).ok_or_else(|| {
        format!("gaze outputs missing yaw tensor at index {yaw_index} ({} outputs)", outputs.len())
    })?;
    let pitch = outputs.get(pitch_index).ok_or_else(|| {
        format!(
            "gaze outputs missing pitch tensor at index {pitch_index} ({} outputs)",
            outputs.len()
        )
    })?;
    if yaw.len() < bins || pitch.len() < bins {
        return Err(format!(
            "gaze outputs yaw[{}]/pitch[{}] are smaller than {bins} bins",
            yaw.len(),
            pitch.len()
        ));
    }
    Ok(GazeBinLogits { yaw: &yaw[..bins], pitch: &pitch[..bins], yaw_reg: None, pitch_reg: None })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn peaked(bin: usize) -> Vec<f32> {
        let mut logits = vec![-1000.0; 90];
        logits[bin] = 1000.0;
        logits
    }

    #[test]
    fn split_single_flat_tensor_with_regressions() {
        let mut flat = vec![0.0; 180];
        flat[10] = 5.0;
        flat[90 + 20] = 5.0;
        flat.push(1.5);
        flat.push(-2.5);
        let outputs = vec![flat];
        let split = split_gaze_outputs(&outputs, &["gaze".to_string()], 90).expect("split");
        assert_eq!(split.yaw.len(), 90);
        assert_eq!(split.pitch.len(), 90);
        assert_eq!(split.yaw[10], 5.0);
        assert_eq!(split.pitch[20], 5.0);
        assert_eq!(split.yaw_reg, Some(1.5));
        assert_eq!(split.pitch_reg, Some(-2.5));
    }

    #[test]
    fn split_named_two_tensor_outputs_in_any_order() {
        let names = vec!["pitch".to_string(), "yaw".to_string()];
        let outputs = vec![peaked(20), peaked(10)];
        let split = split_gaze_outputs(&outputs, &names, 90).expect("named split");
        assert!(split.yaw[10] > 0.0);
        assert!(split.pitch[20] > 0.0);

        let outputs = vec![peaked(45), peaked(10)];
        let split =
            split_gaze_outputs(&outputs, &["a".to_string(), "b".to_string()], 90).expect("order");
        assert!(split.yaw[45] > 0.0);
        assert!(split.pitch[10] > 0.0);
    }

    #[test]
    fn split_rejects_wrong_shapes() {
        assert!(split_gaze_outputs(&[], &[], 90).is_err());
        assert!(split_gaze_outputs(&[vec![0.0; 10]], &[], 0).is_err());
        assert!(split_gaze_outputs(&[vec![0.0; 10]], &["gaze".into()], 90).is_err());
        assert!(split_gaze_outputs(
            &[vec![0.0; 10], vec![0.0; 10]],
            &["yaw".into(), "pitch".into()],
            90
        )
        .is_err());
        assert!(split_gaze_outputs(&[vec![0.0; 90]], &["yaw".into()], 90).is_err());
    }

    #[test]
    fn mobilegaze_ranges_decode_to_bin_formula() {
        for bin in [0usize, 45, 89] {
            let yaw_logits = peaked(bin);
            let pitch_logits = peaked(bin);
            let gaze = decode_gaze_bins(
                &yaw_logits,
                &pitch_logits,
                None,
                None,
                (-182.0, 178.0),
                (-182.0, 178.0),
            );
            let expected = bin as f32 * 4.0 - 180.0;
            assert!(
                (gaze.yaw_deg - expected).abs() < 1e-3,
                "bin {bin}: {} != {expected}",
                gaze.yaw_deg
            );
            assert!((gaze.pitch_deg - expected).abs() < 1e-3);
            assert!(gaze.confidence > 0.99);
        }
    }
}
