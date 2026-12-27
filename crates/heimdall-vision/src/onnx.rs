//! ONNX Runtime integration via `ort` (enabled by the `onnx` Cargo feature).
//!
//! Loads models from a SHA-256-verified [`ModelManifest`] and implements the
//! [`FaceDetector`], [`LandmarkDetector`], and [`GazeEstimator`] traits:
//!
//! * `OnnxGazeEstimator` expects the manifest `output` layout
//!   `[yaw_bins..., pitch_bins...]` optionally followed by two regression
//!   values, and uses [`decode_gaze_bins`] with the manifest angle ranges.
//! * `OnnxFaceDetector` expects a single-face `5`-value normalised output
//!   `[x, y, w, h, confidence]` (`output.kind = "box5"`).
//! * `OnnxLandmarkDetector` expects the `geometry_v1` contract:
//!   `[yaw, pitch, roll, iris_lx, iris_ly, iris_rx, iris_ry, interocular,
//!     landmark_conf, blink_left, blink_right, luma, clipped_fraction,
//!     blur_variance]`.
//!
//! Converting upstream research checkpoints into ONNX artifacts that follow
//! these output contracts is an offline artifact step; the manifest records
//! input shape, normalisation, output kind, and angle ranges so the runtime
//! stays model-agnostic.

use crate::decode::decode_gaze_bins;
use crate::frame::Frame;
use crate::manifest::{ModelEntry, ModelInputSpec, ModelManifest, ModelOutputSpec};
use crate::observation::{
    EyeClosureSignal, FaceBox, FaceDetection, FrameStats, GazeVector, HeadPose, IrisOffsets,
    LandmarkResult,
};
use crate::pipeline::{FaceDetector, GazeEstimator, LandmarkDetector, VisionError};
use crate::preprocess::{expand_face_crop, preprocess_crop_to_chw};
use std::path::Path;

fn model_err(err: impl std::fmt::Display) -> VisionError {
    VisionError::Model(err.to_string())
}

fn inference_err(err: impl std::fmt::Display) -> VisionError {
    VisionError::Inference(err.to_string())
}

/// Shared ONNX Runtime environment (one per process).
pub struct OrtRuntime {
    env: ort::environment::Environment,
}

impl OrtRuntime {
    pub fn new() -> Result<Self, VisionError> {
        let env = ort::environment::init().with_name("heimdall").build().map_err(model_err)?;
        Ok(Self { env })
    }

    /// Verifies the model's SHA-256 against the manifest and loads an ORT session.
    pub fn load(
        &self,
        manifest: &ModelManifest,
        base_dir: &Path,
        entry: &ModelEntry,
    ) -> Result<OrtSession, VisionError> {
        manifest.verify_entry(base_dir, entry)?;
        let path = base_dir.join(&entry.path);
        let mut builder = ort::session::Session::builder(&self.env).map_err(model_err)?;
        let session = builder
            .commit_from_file(&path)
            .map_err(|e| model_err(format!("failed to load model {}: {e}", entry.id)))?;
        let input_name = session
            .inputs()
            .first()
            .map(|input| input.name().to_string())
            .unwrap_or_else(|| "input".to_string());
        let output_names =
            session.outputs().iter().map(|output| output.name().to_string()).collect();
        Ok(OrtSession { session, input_name, output_names })
    }
}

/// Loaded ONNX session with named-input f32 execution.
pub struct OrtSession {
    session: ort::session::Session,
    input_name: String,
    output_names: Vec<String>,
}

impl OrtSession {
    /// Runs a single `f32` NCHW input and returns all outputs as flat vectors.
    pub fn run_f32(
        &mut self,
        shape: [usize; 4],
        data: Vec<f32>,
    ) -> Result<Vec<Vec<f32>>, VisionError> {
        use ort::inputs;
        use ort::value::Tensor;

        let input = Tensor::<f32>::from_array((shape, data)).map_err(inference_err)?;
        let mut outputs =
            self.session.run(inputs![self.input_name.as_str() => input]).map_err(inference_err)?;
        let mut values = Vec::with_capacity(self.output_names.len());
        for name in self.output_names.clone() {
            if let Some(tensor) = outputs.remove(name.as_str()) {
                let (_shape, data) = tensor.try_extract_tensor::<f32>().map_err(inference_err)?;
                values.push(data.to_vec());
            }
        }
        Ok(values)
    }

    pub fn input_name(&self) -> &str {
        &self.input_name
    }

    pub fn output_names(&self) -> &[String] {
        &self.output_names
    }
}

/// ONNX face detector expecting a normalised `box5` output.
pub struct OnnxFaceDetector {
    model: OrtSession,
    input: ModelInputSpec,
    id: String,
}

impl OnnxFaceDetector {
    pub fn new(
        runtime: &OrtRuntime,
        manifest: &ModelManifest,
        base_dir: &Path,
        entry: &ModelEntry,
    ) -> Result<Self, VisionError> {
        let input = entry
            .input
            .clone()
            .ok_or_else(|| model_err(format!("model {} has no input spec", entry.id)))?;
        let model = runtime.load(manifest, base_dir, entry)?;
        Ok(Self { model, input, id: entry.id.clone() })
    }
}

impl FaceDetector for OnnxFaceDetector {
    fn detect(&mut self, frame: &Frame) -> Result<Vec<FaceDetection>, VisionError> {
        if !frame.has_valid_pixels() {
            // Without real pixel data (synthetic frames) there is nothing to infer.
            return Ok(Vec::new());
        }
        // Run the detector over the full frame letterboxed into the model input.
        let crop = crate::preprocess::CropBox {
            x0: 0.0,
            y0: 0.0,
            x1: frame.width as f32,
            y1: frame.height as f32,
        };
        let data =
            preprocess_crop_to_chw(&frame.rgb, frame.width, frame.height, crop, &self.input)?;
        let shape = [
            1usize,
            self.input.channels as usize,
            self.input.height as usize,
            self.input.width as usize,
        ];
        let outputs = self.model.run_f32(shape, data)?;
        let last = outputs.last().map(|v| v.as_slice()).unwrap_or(&[]);
        if last.len() < 5 {
            return Err(inference_err(format!(
                "face detector {} output has {} values, expected 5 ([x,y,w,h,conf])",
                self.id,
                last.len()
            )));
        }
        let confidence = last[4];
        if confidence < 0.5 {
            return Ok(Vec::new());
        }
        let face = FaceBox::new(last[0], last[1], last[2].max(0.0), last[3].max(0.0));
        if face.area() <= 0.0 {
            return Ok(Vec::new());
        }
        Ok(vec![FaceDetection { face, confidence }])
    }

    fn name(&self) -> &str {
        &self.id
    }
}

/// ONNX landmark/geometry model expecting the `geometry_v1` output contract.
pub struct OnnxLandmarkDetector {
    model: OrtSession,
    input: ModelInputSpec,
    output_kind: String,
    expand: f32,
    id: String,
}

impl OnnxLandmarkDetector {
    pub fn new(
        runtime: &OrtRuntime,
        manifest: &ModelManifest,
        base_dir: &Path,
        entry: &ModelEntry,
    ) -> Result<Self, VisionError> {
        let input = entry
            .input
            .clone()
            .ok_or_else(|| model_err(format!("model {} has no input spec", entry.id)))?;
        let output_kind = entry.output.as_ref().map(|o| o.kind.clone()).unwrap_or_default();
        let model = runtime.load(manifest, base_dir, entry)?;
        Ok(Self { model, input, output_kind, expand: 0.25, id: entry.id.clone() })
    }
}

impl LandmarkDetector for OnnxLandmarkDetector {
    fn detect(
        &mut self,
        frame: &Frame,
        face: &FaceDetection,
    ) -> Result<LandmarkResult, VisionError> {
        if self.output_kind != "geometry_v1" {
            return Err(VisionError::Unsupported(format!(
                "landmark model {} uses output kind '{}' — only 'geometry_v1' is decoded",
                self.id, self.output_kind
            )));
        }
        if !frame.has_valid_pixels() {
            return Ok(LandmarkResult::default());
        }
        let crop = expand_face_crop(&face.face, frame.width, frame.height, self.expand);
        let data =
            preprocess_crop_to_chw(&frame.rgb, frame.width, frame.height, crop, &self.input)?;
        let shape = [
            1usize,
            self.input.channels as usize,
            self.input.height as usize,
            self.input.width as usize,
        ];
        let outputs = self.model.run_f32(shape, data)?;
        let last = outputs.last().map(|v| v.as_slice()).unwrap_or(&[]);
        if last.len() < 14 {
            return Err(inference_err(format!(
                "landmark model {} geometry_v1 output has {} values, expected 14",
                self.id,
                last.len()
            )));
        }
        Ok(LandmarkResult {
            head_pose: HeadPose { yaw_deg: last[0], pitch_deg: last[1], roll_deg: last[2] },
            iris: IrisOffsets { left: [last[3], last[4]], right: [last[5], last[6]] },
            interocular_ratio: last[7],
            face_aspect: (face.face.h / face.face.w.max(1e-4)).max(0.1),
            confidence: last[8],
            closure: EyeClosureSignal { left: Some(last[9]), right: Some(last[10]) },
            stats: FrameStats {
                luma_mean: last[11],
                clipped_fraction: last[12],
                blur_variance: last[13],
            },
        })
    }

    fn name(&self) -> &str {
        &self.id
    }
}

/// ONNX appearance-based gaze estimator (L2CS-style bins + optional regression).
pub struct OnnxGazeEstimator {
    model: OrtSession,
    input: ModelInputSpec,
    output: ModelOutputSpec,
    expand: f32,
    id: String,
}

impl OnnxGazeEstimator {
    pub fn new(
        runtime: &OrtRuntime,
        manifest: &ModelManifest,
        base_dir: &Path,
        entry: &ModelEntry,
    ) -> Result<Self, VisionError> {
        let input = entry
            .input
            .clone()
            .ok_or_else(|| model_err(format!("model {} has no input spec", entry.id)))?;
        let output = entry
            .output
            .clone()
            .ok_or_else(|| model_err(format!("model {} has no output spec", entry.id)))?;
        let model = runtime.load(manifest, base_dir, entry)?;
        Ok(Self { model, input, output, expand: 0.25, id: entry.id.clone() })
    }
}

impl GazeEstimator for OnnxGazeEstimator {
    fn estimate(
        &mut self,
        frame: &Frame,
        face: &FaceDetection,
        _landmarks: &LandmarkResult,
    ) -> Result<GazeVector, VisionError> {
        if !frame.has_valid_pixels() {
            return Err(inference_err("gaze estimation requires an RGB frame"));
        }
        let crop = expand_face_crop(&face.face, frame.width, frame.height, self.expand);
        let data =
            preprocess_crop_to_chw(&frame.rgb, frame.width, frame.height, crop, &self.input)?;
        let shape = [
            1usize,
            self.input.channels as usize,
            self.input.height as usize,
            self.input.width as usize,
        ];
        let outputs = self.model.run_f32(shape, data)?;
        let flat = outputs.first().map(|v| v.as_slice()).unwrap_or(&[]);
        let bins = self.output.bins.max(1) as usize;
        if flat.len() < bins * 2 {
            return Err(inference_err(format!(
                "gaze model {} output has {} values, expected at least {} (yaw/pitch bins)",
                self.id,
                flat.len(),
                bins * 2
            )));
        }
        let yaw_logits = &flat[..bins];
        let pitch_logits = &flat[bins..bins * 2];
        let (yaw_reg, pitch_reg) = if flat.len() >= bins * 2 + 2 {
            (Some(flat[bins * 2]), Some(flat[bins * 2 + 1]))
        } else {
            (None, None)
        };
        let yaw_range = (self.output.yaw_range_deg[0], self.output.yaw_range_deg[1]);
        let pitch_range = (self.output.pitch_range_deg[0], self.output.pitch_range_deg[1]);
        Ok(decode_gaze_bins(yaw_logits, pitch_logits, yaw_reg, pitch_reg, yaw_range, pitch_range))
    }

    fn name(&self) -> &str {
        &self.id
    }
}
