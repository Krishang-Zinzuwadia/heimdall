//! Vision pipeline traits and the trait-generic [`VisionPipeline`].

use crate::features::assemble_features;
use crate::frame::Frame;
use crate::observation::{
    EyeClosureSignal, FaceDetection, GazeSample, GazeVector, LandmarkResult, SampleDropReason,
    VisionOutput,
};
use crate::quality::{evaluate_quality, FrameQuality, QualityConfig};
use thiserror::Error;

/// Errors produced by capture, model loading, or inference stages.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum VisionError {
    #[error("camera error: {0}")]
    Camera(String),
    #[error("model error: {0}")]
    Model(String),
    #[error("inference failed: {0}")]
    Inference(String),
    #[error("manifest error: {0}")]
    Manifest(String),
    #[error("preprocess error: {0}")]
    Preprocess(String),
    #[error("I/O error: {0}")]
    Io(String),
    #[error("unsupported: {0}")]
    Unsupported(String),
}

impl From<crate::manifest::ManifestError> for VisionError {
    fn from(value: crate::manifest::ManifestError) -> Self {
        Self::Manifest(value.to_string())
    }
}

impl From<crate::preprocess::PreprocessError> for VisionError {
    fn from(value: crate::preprocess::PreprocessError) -> Self {
        Self::Preprocess(value.to_string())
    }
}

impl From<std::io::Error> for VisionError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value.to_string())
    }
}

/// Stage 1: locate faces in a frame.
pub trait FaceDetector: Send {
    fn detect(&mut self, frame: &Frame) -> Result<Vec<FaceDetection>, VisionError>;
    fn name(&self) -> &str;
}

/// Stage 2: landmarks, iris offsets, head pose, closure scores, and frame stats.
pub trait LandmarkDetector: Send {
    fn detect(
        &mut self,
        frame: &Frame,
        face: &FaceDetection,
    ) -> Result<LandmarkResult, VisionError>;
    fn name(&self) -> &str;
}

/// Stage 3: appearance-based gaze direction.
pub trait GazeEstimator: Send {
    fn estimate(
        &mut self,
        frame: &Frame,
        face: &FaceDetection,
        landmarks: &LandmarkResult,
    ) -> Result<GazeVector, VisionError>;
    fn name(&self) -> &str;
}

/// Anything the controller can call once per frame to obtain a [`VisionOutput`].
pub trait VisionProcessor: Send {
    fn process(&mut self, frame: &Frame) -> Result<VisionOutput, VisionError>;
    fn name(&self) -> String;

    fn set_calibration_mode(&mut self, _enabled: bool) {}

    fn eye_diagnostics(
        &self,
    ) -> Option<(crate::webcam::EyeDiagnostics, crate::webcam::EyeDiagnostics)> {
        None
    }
}

/// Generic production pipeline: detect -> landmarks -> gaze -> quality gates -> features.
pub struct VisionPipeline<D, L, G> {
    detector: D,
    landmarks: L,
    gaze: G,
    quality: QualityConfig,
}

impl<D, L, G> VisionPipeline<D, L, G>
where
    D: FaceDetector,
    L: LandmarkDetector,
    G: GazeEstimator,
{
    pub fn new(detector: D, landmarks: L, gaze: G, quality: QualityConfig) -> Self {
        Self { detector, landmarks, gaze, quality }
    }

    pub fn component_names(&self) -> (String, String, String) {
        (
            self.detector.name().to_string(),
            self.landmarks.name().to_string(),
            self.gaze.name().to_string(),
        )
    }

    /// Runs all stages for one frame.
    pub fn process_frame(&mut self, frame: &Frame) -> Result<VisionOutput, VisionError> {
        let faces = self.detector.detect(frame)?;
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

        let mut sorted = faces.clone();
        sorted.sort_by(|a, b| {
            b.face.area().partial_cmp(&a.face.area()).unwrap_or(std::cmp::Ordering::Equal)
        });
        let primary = sorted[0];
        let multiple_faces = sorted.len() > 1 && sorted[1].face.area() >= primary.face.area() * 0.5;

        let landmarks = self.landmarks.detect(frame, &primary)?;
        let (quality, drop_reason) = evaluate_quality(
            &self.quality,
            &primary.face,
            &landmarks.head_pose,
            &landmarks.stats,
            landmarks.confidence,
            &landmarks.closure,
            multiple_faces,
        );

        if quality.is_ok() && drop_reason.is_none() {
            let gaze = self.gaze.estimate(frame, &primary, &landmarks)?;
            let features = assemble_features(
                &primary.face,
                &gaze,
                &landmarks.head_pose,
                &landmarks.iris,
                landmarks.interocular_ratio,
                landmarks.face_aspect,
            );
            let confidence =
                (gaze.confidence * landmarks.confidence * primary.confidence).clamp(0.0, 1.0);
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
                blink: landmarks.closure,
                quality,
                drop_reason: None,
                confidence,
            })
        } else {
            Ok(VisionOutput {
                epoch: frame.epoch,
                frame_index: frame.index,
                ts_ms: frame.ts_ms,
                face_present: true,
                sample: None,
                blink: landmarks.closure,
                quality,
                drop_reason,
                confidence: landmarks.confidence,
            })
        }
    }
}

impl<D, L, G> VisionProcessor for VisionPipeline<D, L, G>
where
    D: FaceDetector + 'static,
    L: LandmarkDetector + 'static,
    G: GazeEstimator + 'static,
{
    fn process(&mut self, frame: &Frame) -> Result<VisionOutput, VisionError> {
        self.process_frame(frame)
    }

    fn name(&self) -> String {
        let (d, l, g) = self.component_names();
        format!("pipeline[{d}|{l}|{g}]")
    }
}
