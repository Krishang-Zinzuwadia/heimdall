//! Observation and output types shared by vision stages and the runtime.

use crate::quality::FrameQuality;
use heimdall_core::calibration::FeatureVector;
use heimdall_core::session::SessionEpoch;
use serde::{Deserialize, Serialize};

/// Normalised face bounding box (relative to frame width/height; may extend
/// outside `[0, 1]` when the face is partially out of frame).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub struct FaceBox {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl FaceBox {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn center(&self) -> (f32, f32) {
        (self.x + self.w * 0.5, self.y + self.h * 0.5)
    }

    pub fn area(&self) -> f32 {
        (self.w.max(0.0)) * (self.h.max(0.0))
    }

    /// Fraction of the face box lying outside the `[0, 1] x [0, 1]` frame.
    pub fn clipped_fraction(&self) -> f32 {
        let area = self.area();
        if area <= 1e-9 {
            return 1.0;
        }
        let x0 = self.x.max(0.0);
        let y0 = self.y.max(0.0);
        let x1 = (self.x + self.w).min(1.0);
        let y1 = (self.y + self.h).min(1.0);
        let visible = ((x1 - x0).max(0.0)) * ((y1 - y0).max(0.0));
        (1.0 - visible / area).clamp(0.0, 1.0)
    }
}

/// Head pose estimate in degrees.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub struct HeadPose {
    pub yaw_deg: f32,
    pub pitch_deg: f32,
    pub roll_deg: f32,
}

/// Appearance-model gaze output (camera frame).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub struct GazeVector {
    pub yaw_deg: f32,
    pub pitch_deg: f32,
    /// Unit-vector x/y expectation (gaze bins converted to a direction).
    pub x: f32,
    pub y: f32,
    pub confidence: f32,
    pub entropy: f32,
}

/// Per-eye closure scores in `[0, 1]` (blendshape score or normalised EAR).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub struct EyeClosureSignal {
    pub left: Option<f32>,
    pub right: Option<f32>,
}

impl EyeClosureSignal {
    pub fn both(score: f32) -> Self {
        Self { left: Some(score), right: Some(score) }
    }

    pub fn max_score(&self) -> Option<f32> {
        match (self.left, self.right) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        }
    }

    pub fn observed(&self) -> bool {
        self.left.is_some() || self.right.is_some()
    }
}

/// Iris offsets normalised relative to each eye contour.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub struct IrisOffsets {
    pub left: [f32; 2],
    pub right: [f32; 2],
}

/// Frame-level quality measurements produced by the vision backend.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct FrameStats {
    pub luma_mean: f32,
    pub clipped_fraction: f32,
    pub blur_variance: f32,
}

impl Default for FrameStats {
    fn default() -> Self {
        Self { luma_mean: 128.0, clipped_fraction: 0.0, blur_variance: 200.0 }
    }
}

/// One detected face.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct FaceDetection {
    pub face: FaceBox,
    pub confidence: f32,
}

/// Output of the landmark/landmark-feature stage.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LandmarkResult {
    pub head_pose: HeadPose,
    pub iris: IrisOffsets,
    pub interocular_ratio: f32,
    pub face_aspect: f32,
    pub confidence: f32,
    pub closure: EyeClosureSignal,
    pub stats: FrameStats,
}

impl Default for LandmarkResult {
    fn default() -> Self {
        Self {
            head_pose: HeadPose::default(),
            iris: IrisOffsets::default(),
            interocular_ratio: 0.35,
            face_aspect: 1.3,
            confidence: 1.0,
            closure: EyeClosureSignal::default(),
            stats: FrameStats::default(),
        }
    }
}

/// Validated per-frame gaze sample ready for calibration mapping.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GazeSample {
    pub epoch: SessionEpoch,
    pub frame_index: u64,
    pub ts_ms: u64,
    pub features: FeatureVector,
    pub confidence: f32,
}

/// Why a frame did not produce a usable gaze sample.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SampleDropReason {
    NoFace,
    FaceNotPresent,
    MultipleFaces,
    FaceTooSmall,
    FaceTooLarge,
    ExtremePose,
    LowLight,
    Overexposed,
    Blurry,
    FaceClipped,
    LowConfidence,
    EyesClosed,
}

impl SampleDropReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NoFace => "no_face",
            Self::FaceNotPresent => "face_not_present",
            Self::MultipleFaces => "multiple_faces",
            Self::FaceTooSmall => "face_too_small",
            Self::FaceTooLarge => "face_too_large",
            Self::ExtremePose => "extreme_pose",
            Self::LowLight => "low_light",
            Self::Overexposed => "overexposed",
            Self::Blurry => "blurry",
            Self::FaceClipped => "face_clipped",
            Self::LowConfidence => "low_confidence",
            Self::EyesClosed => "eyes_closed",
        }
    }
}

/// Per-frame output handed to the controller/tracker/intent pipeline.
#[derive(Debug, Clone, PartialEq)]
pub struct VisionOutput {
    pub epoch: SessionEpoch,
    pub frame_index: u64,
    pub ts_ms: u64,
    pub face_present: bool,
    pub sample: Option<GazeSample>,
    pub blink: EyeClosureSignal,
    pub quality: FrameQuality,
    pub drop_reason: Option<SampleDropReason>,
    pub confidence: f32,
}
