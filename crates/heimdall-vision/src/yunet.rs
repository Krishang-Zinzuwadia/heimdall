//! YuNet face detector decoding and ONNX integration.
//!
//! The vendored `face_detection_yunet_2023mar.onnx` model has 12 outputs:
//! `cls`, `obj`, `bbox`, and `kps` tensors for strides `8`, `16`, and `32`.
//! `cls`/`obj` are already sigmoid-activated inside the ONNX graph, so the
//! detection score is `sqrt(cls * obj)`.

use crate::frame::Frame;
use crate::observation::{FaceBox, FaceDetection};
use crate::pipeline::VisionError;
use serde::{Deserialize, Serialize};

/// Five YuNet face keypoints in normalised coordinates (`x` right, `y` down).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub struct FaceKeypoints {
    pub right_eye: [f32; 2],
    pub left_eye: [f32; 2],
    pub nose: [f32; 2],
    pub right_mouth: [f32; 2],
    pub left_mouth: [f32; 2],
}

/// A detected face with its box, score, and 5 keypoints.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct DetectedFace {
    pub face: FaceBox,
    pub confidence: f32,
    pub keypoints: FaceKeypoints,
}

impl DetectedFace {
    pub fn as_detection(&self) -> FaceDetection {
        FaceDetection { face: self.face, confidence: self.confidence }
    }
}

/// Face detector stage that also returns YuNet-style eye/nose/mouth keypoints.
pub trait KeypointFaceDetector: Send {
    fn detect_faces(&mut self, frame: &Frame) -> Result<Vec<DetectedFace>, VisionError>;
    fn name(&self) -> &str;
}

const YUNET_STRIDES: [usize; 3] = [8, 16, 32];
const MAX_CANDIDATES: usize = 7500;

fn output_by_name<'a>(outputs: &'a [(&str, &'a [f32])], name: &str) -> Option<&'a [f32]> {
    outputs.iter().find(|(candidate, _)| candidate.trim() == name).map(|(_, data)| *data)
}

fn iou(a: &FaceBox, b: &FaceBox) -> f32 {
    let x0 = a.x.max(b.x);
    let y0 = a.y.max(b.y);
    let x1 = (a.x + a.w).min(b.x + b.w);
    let y1 = (a.y + a.h).min(b.y + b.h);
    let inter = (x1 - x0).max(0.0) * (y1 - y0).max(0.0);
    let union = a.area() + b.area() - inter;
    if union <= 1e-9 {
        0.0
    } else {
        inter / union
    }
}

/// Decodes YuNet raw outputs into normalised face detections with NMS.
pub fn decode_yunet_outputs(
    outputs: &[(&str, &[f32])],
    input_size: u32,
    score_threshold: f32,
    nms_iou: f32,
) -> Result<Vec<DetectedFace>, VisionError> {
    if input_size == 0 {
        return Err(VisionError::Inference("YuNet input size must be non-zero".into()));
    }
    let inv = 1.0 / input_size as f32;
    let mut candidates: Vec<DetectedFace> = Vec::new();

    for stride in YUNET_STRIDES {
        if input_size as usize % stride != 0 {
            return Err(VisionError::Inference(format!(
                "YuNet input size {input_size} is not divisible by stride {stride}"
            )));
        }
        let grid = input_size as usize / stride;
        let cells = grid * grid;
        let names = (
            format!("cls_{stride}"),
            format!("obj_{stride}"),
            format!("bbox_{stride}"),
            format!("kps_{stride}"),
        );
        let get = |name: &str, expected: usize| -> Result<&[f32], VisionError> {
            let data = output_by_name(outputs, name).ok_or_else(|| {
                let available: Vec<&str> = outputs.iter().map(|(n, _)| *n).collect();
                VisionError::Inference(format!(
                    "YuNet output '{name}' missing (available: {available:?})"
                ))
            })?;
            if data.len() < expected {
                return Err(VisionError::Inference(format!(
                    "YuNet output '{name}' has {} values, expected {expected}",
                    data.len()
                )));
            }
            Ok(data)
        };
        let cls = get(&names.0, cells)?;
        let obj = get(&names.1, cells)?;
        let bbox = get(&names.2, cells * 4)?;
        let kps = get(&names.3, cells * 10)?;

        for r in 0..grid {
            for c in 0..grid {
                let idx = r * grid + c;
                let score = (cls[idx].clamp(0.0, 1.0) * obj[idx].clamp(0.0, 1.0)).sqrt();
                if !score.is_finite() || score < score_threshold {
                    continue;
                }

                let b = &bbox[idx * 4..idx * 4 + 4];
                let cx = (c as f32 + b[0]) * stride as f32;
                let cy = (r as f32 + b[1]) * stride as f32;
                let w = b[2].clamp(-20.0, 20.0).exp() * stride as f32;
                let h = b[3].clamp(-20.0, 20.0).exp() * stride as f32;
                if !(cx.is_finite() && cy.is_finite() && w.is_finite() && h.is_finite()) {
                    continue;
                }

                let face =
                    FaceBox::new((cx - w * 0.5) * inv, (cy - h * 0.5) * inv, w * inv, h * inv);
                if face.area() <= 0.0 {
                    continue;
                }

                let k = &kps[idx * 10..idx * 10 + 10];
                let point = |offset: usize| -> [f32; 2] {
                    [
                        (c as f32 + k[offset]) * stride as f32 * inv,
                        (r as f32 + k[offset + 1]) * stride as f32 * inv,
                    ]
                };
                let keypoints = FaceKeypoints {
                    right_eye: point(0),
                    left_eye: point(2),
                    nose: point(4),
                    right_mouth: point(6),
                    left_mouth: point(8),
                };

                candidates.push(DetectedFace { face, confidence: score, keypoints });
            }
        }
    }

    candidates.sort_by(|a, b| {
        b.confidence.partial_cmp(&a.confidence).unwrap_or(std::cmp::Ordering::Equal)
    });
    candidates.truncate(MAX_CANDIDATES);

    let mut kept: Vec<DetectedFace> = Vec::new();
    for candidate in candidates {
        if kept.iter().all(|existing| iou(&existing.face, &candidate.face) <= nms_iou) {
            kept.push(candidate);
        }
    }
    Ok(kept)
}

/// Bilinear resize of an RGB frame to `input_size` x `input_size`, laid out as
/// CHW `f32` in `0..=255`. When `rgb` is false the first two channels are
/// swapped to BGR.
pub fn preprocess_yunet_input(
    frame: &Frame,
    input_size: u32,
    rgb: bool,
) -> Result<Vec<f32>, VisionError> {
    if !frame.has_valid_pixels() {
        return Err(VisionError::Preprocess("frame has no valid RGB pixels".into()));
    }
    if input_size == 0 {
        return Err(VisionError::Preprocess("YuNet input size must be non-zero".into()));
    }
    let src_w = frame.width as usize;
    let src_h = frame.height as usize;
    let dst = input_size as usize;
    let plane = dst * dst;
    let mut out = vec![0.0_f32; plane * 3];
    let scale_x = src_w as f32 / dst as f32;
    let scale_y = src_h as f32 / dst as f32;
    let channel_order = if rgb { [0usize, 1, 2] } else { [2usize, 1, 0] };

    for dy in 0..dst {
        let sy = ((dy as f32 + 0.5) * scale_y - 0.5).clamp(0.0, (src_h as f32 - 1.0).max(0.0));
        let y0 = sy.floor() as usize;
        let y1 = (y0 + 1).min(src_h - 1);
        let fy = sy - y0 as f32;
        for dx in 0..dst {
            let sx = ((dx as f32 + 0.5) * scale_x - 0.5).clamp(0.0, (src_w as f32 - 1.0).max(0.0));
            let x0 = sx.floor() as usize;
            let x1 = (x0 + 1).min(src_w - 1);
            let fx = sx - x0 as f32;
            let p00 = (y0 * src_w + x0) * 3;
            let p10 = (y0 * src_w + x1) * 3;
            let p01 = (y1 * src_w + x0) * 3;
            let p11 = (y1 * src_w + x1) * 3;
            let di = dy * dst + dx;
            for (c, &src_c) in channel_order.iter().enumerate() {
                let top =
                    frame.rgb[p00 + src_c] as f32 * (1.0 - fx) + frame.rgb[p10 + src_c] as f32 * fx;
                let bottom =
                    frame.rgb[p01 + src_c] as f32 * (1.0 - fx) + frame.rgb[p11 + src_c] as f32 * fx;
                out[c * plane + di] = top * (1.0 - fy) + bottom * fy;
            }
        }
    }
    Ok(out)
}

#[cfg(feature = "onnx")]
use crate::manifest::{ModelEntry, ModelInputSpec, ModelManifest};
#[cfg(feature = "onnx")]
use crate::onnx::{OrtRuntime, OrtSession};
#[cfg(feature = "onnx")]
use std::path::Path;

/// ONNX Runtime-backed YuNet detector with 5 face keypoints.
#[cfg(feature = "onnx")]
pub struct YunetDetector {
    model: OrtSession,
    input: ModelInputSpec,
    id: String,
    input_size: u32,
    score_threshold: f32,
    nms_iou: f32,
}

#[cfg(feature = "onnx")]
impl YunetDetector {
    pub fn new(
        runtime: &OrtRuntime,
        manifest: &ModelManifest,
        base_dir: &Path,
        entry: &ModelEntry,
        input_size: u32,
    ) -> Result<Self, VisionError> {
        let input = entry
            .input
            .clone()
            .ok_or_else(|| VisionError::Model(format!("model {} has no input spec", entry.id)))?;
        if input.channels != 3 || input.width != input.height {
            return Err(VisionError::Model(format!(
                "YuNet model {} requires square 3-channel input",
                entry.id
            )));
        }
        let input_size = if input_size == 0 { input.width } else { input_size };
        if input_size != input.width {
            return Err(VisionError::Model(format!(
                "YuNet model {} expects input size {}, got {input_size}",
                entry.id, input.width
            )));
        }
        let model = runtime.load(manifest, base_dir, entry)?;
        Ok(Self {
            model,
            input,
            id: entry.id.clone(),
            input_size,
            score_threshold: 0.6,
            nms_iou: 0.3,
        })
    }

    pub fn with_thresholds(mut self, score_threshold: f32, nms_iou: f32) -> Self {
        self.score_threshold = score_threshold.clamp(0.0, 1.0);
        self.nms_iou = nms_iou.clamp(0.0, 1.0);
        self
    }
}

#[cfg(feature = "onnx")]
impl KeypointFaceDetector for YunetDetector {
    fn detect_faces(&mut self, frame: &Frame) -> Result<Vec<DetectedFace>, VisionError> {
        if !frame.has_valid_pixels() {
            return Ok(Vec::new());
        }
        let data = preprocess_yunet_input(frame, self.input_size, self.input.rgb)?;
        let shape = [
            1usize,
            self.input.channels as usize,
            self.input.height as usize,
            self.input.width as usize,
        ];
        let values = self.model.run_f32(shape, data)?;
        let names = self.model.output_names().to_vec();
        if names.len() != values.len() {
            return Err(VisionError::Inference(format!(
                "YuNet returned {} tensors for {} named outputs",
                values.len(),
                names.len()
            )));
        }
        let named: Vec<(&str, &[f32])> =
            names.iter().zip(values.iter()).map(|(n, v)| (n.as_str(), v.as_slice())).collect();
        decode_yunet_outputs(&named, self.input_size, self.score_threshold, self.nms_iou)
    }

    fn name(&self) -> &str {
        &self.id
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use heimdall_core::session::SessionEpoch;

    const INPUT_SIZE: u32 = 640;

    fn blank_outputs() -> Vec<(String, Vec<f32>)> {
        let mut outputs = Vec::new();
        for stride in YUNET_STRIDES {
            let cells = (INPUT_SIZE as usize / stride).pow(2);
            outputs.push((format!("cls_{stride}"), vec![0.0; cells]));
            outputs.push((format!("obj_{stride}"), vec![0.0; cells]));
            outputs.push((format!("bbox_{stride}"), vec![0.0; cells * 4]));
            outputs.push((format!("kps_{stride}"), vec![0.0; cells * 10]));
        }
        outputs
    }

    fn named(outputs: &[(String, Vec<f32>)]) -> Vec<(&str, &[f32])> {
        outputs.iter().map(|(name, data)| (name.as_str(), data.as_slice())).collect()
    }

    fn set_candidate(
        outputs: &mut [(String, Vec<f32>)],
        stride: usize,
        row: usize,
        col: usize,
        cls: f32,
        obj: f32,
        bbox: [f32; 4],
        kps: [f32; 10],
    ) {
        let grid = INPUT_SIZE as usize / stride;
        let idx = row * grid + col;
        for (name, data) in outputs.iter_mut() {
            match name.as_str() {
                n if n == format!("cls_{stride}") => data[idx] = cls,
                n if n == format!("obj_{stride}") => data[idx] = obj,
                n if n == format!("bbox_{stride}") => {
                    data[idx * 4..idx * 4 + 4].copy_from_slice(&bbox)
                }
                n if n == format!("kps_{stride}") => {
                    data[idx * 10..idx * 10 + 10].copy_from_slice(&kps)
                }
                _ => {}
            }
        }
    }

    fn assert_close(actual: f32, expected: f32) {
        assert!((actual - expected).abs() < 1e-4, "actual {actual} != expected {expected}");
    }

    #[test]
    fn decodes_known_grid_cell() {
        let mut outputs = blank_outputs();
        let kps = [0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9, 1.0];
        set_candidate(
            &mut outputs,
            8,
            10,
            10,
            0.9,
            0.8,
            [0.5, 0.5, 2.0_f32.ln(), 3.0_f32.ln()],
            kps,
        );
        let faces = decode_yunet_outputs(&named(&outputs), INPUT_SIZE, 0.6, 0.3).expect("decode");
        assert_eq!(faces.len(), 1);
        let face = &faces[0];
        assert_close(face.confidence, (0.9_f32 * 0.8).sqrt());
        assert_close(face.face.x, ((10.0 + 0.5) * 8.0 - 8.0) / INPUT_SIZE as f32);
        assert_close(face.face.y, ((10.0 + 0.5) * 8.0 - 12.0) / INPUT_SIZE as f32);
        assert_close(face.face.w, 16.0 / INPUT_SIZE as f32);
        assert_close(face.face.h, 24.0 / INPUT_SIZE as f32);
        let expected_point = |offset: usize| {
            [
                (10.0 + kps[offset]) * 8.0 / INPUT_SIZE as f32,
                (10.0 + kps[offset + 1]) * 8.0 / INPUT_SIZE as f32,
            ]
        };
        let assert_point = |actual: [f32; 2], expected: [f32; 2]| {
            assert_close(actual[0], expected[0]);
            assert_close(actual[1], expected[1]);
        };
        assert_point(face.keypoints.right_eye, expected_point(0));
        assert_point(face.keypoints.left_eye, expected_point(2));
        assert_point(face.keypoints.nose, expected_point(4));
        assert_point(face.keypoints.right_mouth, expected_point(6));
        assert_point(face.keypoints.left_mouth, expected_point(8));
    }

    #[test]
    fn decodes_every_stride() {
        for stride in YUNET_STRIDES {
            let mut outputs = blank_outputs();
            set_candidate(&mut outputs, stride, 1, 1, 0.9, 0.9, [0.5, 0.5, 0.0, 0.0], [0.0; 10]);
            let faces =
                decode_yunet_outputs(&named(&outputs), INPUT_SIZE, 0.6, 0.3).expect("decode");
            assert_eq!(faces.len(), 1, "stride {stride}");
            let face = &faces[0];
            let expected_cx = (1.0 + 0.5) * stride as f32 / INPUT_SIZE as f32;
            let expected_half = stride as f32 * 0.5 / INPUT_SIZE as f32;
            assert_close(face.face.x + face.face.w * 0.5, expected_cx);
            assert_close(face.face.w, stride as f32 / INPUT_SIZE as f32);
            assert_close(face.face.x, expected_cx - expected_half);
        }
    }

    #[test]
    fn low_scores_are_dropped() {
        let mut outputs = blank_outputs();
        set_candidate(&mut outputs, 8, 4, 4, 0.99, 0.1, [0.5, 0.5, 0.0, 0.0], [0.0; 10]);
        let faces = decode_yunet_outputs(&named(&outputs), INPUT_SIZE, 0.6, 0.3).expect("decode");
        assert!(faces.is_empty());
    }

    #[test]
    fn nms_suppresses_overlap_and_keeps_separated_faces() {
        let mut outputs = blank_outputs();
        set_candidate(
            &mut outputs,
            8,
            10,
            10,
            0.95,
            0.95,
            [0.5, 0.5, 4.0_f32.ln(), 4.0_f32.ln()],
            [0.0; 10],
        );
        set_candidate(
            &mut outputs,
            8,
            10,
            11,
            0.80,
            0.80,
            [0.5, 0.5, 4.0_f32.ln(), 4.0_f32.ln()],
            [0.0; 10],
        );
        let faces = decode_yunet_outputs(&named(&outputs), INPUT_SIZE, 0.6, 0.3).expect("decode");
        assert_eq!(faces.len(), 1);
        assert_close(
            faces[0].face.x + faces[0].face.w * 0.5,
            (10.0 + 0.5) * 8.0 / INPUT_SIZE as f32,
        );

        set_candidate(
            &mut outputs,
            8,
            25,
            25,
            0.90,
            0.90,
            [0.5, 0.5, 4.0_f32.ln(), 4.0_f32.ln()],
            [0.0; 10],
        );
        let faces = decode_yunet_outputs(&named(&outputs), INPUT_SIZE, 0.6, 0.3).expect("decode");
        assert_eq!(faces.len(), 2);
    }

    #[test]
    fn malformed_or_missing_outputs_error() {
        let mut outputs = blank_outputs();
        outputs.retain(|(name, _)| name != "kps_16");
        let err = decode_yunet_outputs(&named(&outputs), INPUT_SIZE, 0.6, 0.3).unwrap_err();
        assert!(matches!(err, VisionError::Inference(_)));

        let mut outputs = blank_outputs();
        for (name, data) in outputs.iter_mut() {
            if name == "bbox_32" {
                data.truncate(4);
            }
        }
        let err = decode_yunet_outputs(&named(&outputs), INPUT_SIZE, 0.6, 0.3).unwrap_err();
        assert!(matches!(err, VisionError::Inference(_)));
    }

    #[test]
    fn preprocess_produces_chw_pixels_with_optional_bgr_swap() {
        let frame = Frame::new(SessionEpoch(0), 0, 0, 1, 1, vec![10, 20, 30]);
        let rgb = preprocess_yunet_input(&frame, 2, true).expect("preprocess");
        assert_eq!(rgb.len(), 3 * 4);
        for plane in 0..3 {
            for pixel in 0..4 {
                assert_close(rgb[plane * 4 + pixel], [10.0, 20.0, 30.0][plane]);
            }
        }
        let bgr = preprocess_yunet_input(&frame, 2, false).expect("preprocess bgr");
        assert_close(bgr[0], 30.0);
        assert_close(bgr[4], 20.0);
        assert_close(bgr[8], 10.0);
    }

    #[test]
    fn preprocess_rejects_metadata_only_frames() {
        let frame = Frame::empty(SessionEpoch(0), 0, 0, 320, 240);
        let err = preprocess_yunet_input(&frame, 320, true).unwrap_err();
        assert!(matches!(err, VisionError::Preprocess(_)));
    }
}
