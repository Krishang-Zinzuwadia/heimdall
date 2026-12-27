//! Frame quality gates (`docs/02-gaze-estimation.md` §3.6).

use crate::observation::{EyeClosureSignal, FaceBox, FrameStats, HeadPose, SampleDropReason};
use serde::{Deserialize, Serialize};

/// Quality gate thresholds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct QualityConfig {
    pub min_face_ratio: f32,
    pub max_face_ratio: f32,
    pub max_yaw_deg: f32,
    pub max_pitch_deg: f32,
    pub max_roll_deg: f32,
    pub min_luma: f32,
    pub max_clipped_fraction: f32,
    pub min_blur_variance: f32,
    pub min_landmark_confidence: f32,
    pub eye_closed_threshold: f32,
    /// Fraction of the face box allowed outside the frame before `face_clipped`.
    pub max_clip_outside_fraction: f32,
}

impl Default for QualityConfig {
    fn default() -> Self {
        Self {
            min_face_ratio: 0.12,
            max_face_ratio: 0.75,
            max_yaw_deg: 35.0,
            max_pitch_deg: 30.0,
            max_roll_deg: 25.0,
            min_luma: 40.0,
            max_clipped_fraction: 0.15,
            min_blur_variance: 20.0,
            min_landmark_confidence: 0.5,
            eye_closed_threshold: 0.55,
            max_clip_outside_fraction: 0.20,
        }
    }
}

/// Quality flags attached to every vision output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct FrameQuality {
    pub low_light: bool,
    pub overexposed: bool,
    pub blurry: bool,
    pub face_clipped: bool,
    pub extreme_pose: bool,
    pub multiple_faces: bool,
    pub face_too_small: bool,
    pub face_too_large: bool,
    pub eyes_closed: bool,
}

impl FrameQuality {
    /// No quality flags set.
    pub fn ok() -> Self {
        Self::default()
    }

    pub fn any_issue(&self) -> bool {
        self.low_light
            || self.overexposed
            || self.blurry
            || self.face_clipped
            || self.extreme_pose
            || self.multiple_faces
            || self.face_too_small
            || self.face_too_large
    }

    /// True when all gaze-quality gates pass. Note: `eyes_closed` is reported
    /// separately for blink logic; closed eyes invalidate gaze but not the
    /// blink signal.
    pub fn is_ok(&self) -> bool {
        !self.any_issue()
    }

    /// Short HUD hint for the dominant quality issue (docs/02 §3.6).
    pub fn hint(&self) -> Option<&'static str> {
        if self.multiple_faces {
            Some("Multiple faces detected — click paused")
        } else if self.face_too_small {
            Some("Move closer to the camera")
        } else if self.face_too_large {
            Some("Move a little farther from the camera")
        } else if self.face_clipped {
            Some("Center your face in the camera")
        } else if self.extreme_pose {
            Some("Look toward the screen")
        } else if self.low_light {
            Some("Low light — find a brighter spot")
        } else if self.overexposed {
            Some("Too bright — reduce glare")
        } else if self.blurry {
            Some("Hold your head still")
        } else {
            None
        }
    }
}

/// Evaluates quality gates and returns flags plus the highest-priority drop reason.
pub fn evaluate_quality(
    cfg: &QualityConfig,
    face: &FaceBox,
    pose: &HeadPose,
    stats: &FrameStats,
    landmark_confidence: f32,
    closure: &EyeClosureSignal,
    multiple_faces: bool,
) -> (FrameQuality, Option<SampleDropReason>) {
    let mut q = FrameQuality::ok();
    q.multiple_faces = multiple_faces;
    q.face_too_small = face.w < cfg.min_face_ratio;
    q.face_too_large = face.w > cfg.max_face_ratio;
    q.face_clipped = face.clipped_fraction() > cfg.max_clip_outside_fraction;
    q.extreme_pose = pose.yaw_deg.abs() > cfg.max_yaw_deg
        || pose.pitch_deg.abs() > cfg.max_pitch_deg
        || pose.roll_deg.abs() > cfg.max_roll_deg;
    q.low_light = stats.luma_mean < cfg.min_luma;
    q.overexposed = stats.clipped_fraction > cfg.max_clipped_fraction;
    q.blurry = stats.blur_variance < cfg.min_blur_variance;
    q.eyes_closed = closure.left.map(|s| s >= cfg.eye_closed_threshold).unwrap_or(false)
        || closure.right.map(|s| s >= cfg.eye_closed_threshold).unwrap_or(false);

    let reason = if q.multiple_faces {
        Some(SampleDropReason::MultipleFaces)
    } else if q.face_too_small {
        Some(SampleDropReason::FaceTooSmall)
    } else if q.face_too_large {
        Some(SampleDropReason::FaceTooLarge)
    } else if q.face_clipped {
        Some(SampleDropReason::FaceClipped)
    } else if q.extreme_pose {
        Some(SampleDropReason::ExtremePose)
    } else if q.low_light {
        Some(SampleDropReason::LowLight)
    } else if q.overexposed {
        Some(SampleDropReason::Overexposed)
    } else if q.blurry {
        Some(SampleDropReason::Blurry)
    } else if landmark_confidence < cfg.min_landmark_confidence {
        Some(SampleDropReason::LowConfidence)
    } else if q.eyes_closed {
        Some(SampleDropReason::EyesClosed)
    } else {
        None
    };
    (q, reason)
}
