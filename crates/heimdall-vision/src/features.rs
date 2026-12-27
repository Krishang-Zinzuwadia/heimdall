//! Assembly of the 19-dimensional calibration feature vector
//! (`docs/02-gaze-estimation.md` §4).

use crate::observation::{FaceBox, GazeVector, HeadPose, IrisOffsets};
use heimdall_core::calibration::feature_index as fi;
use heimdall_core::calibration::FeatureVector;

/// Combines face, gaze, head pose, and iris features into a calibration vector.
pub fn assemble_features(
    face: &FaceBox,
    gaze: &GazeVector,
    pose: &HeadPose,
    iris: &IrisOffsets,
    interocular_ratio: f32,
    face_aspect: f32,
) -> FeatureVector {
    let mut values = [0.0_f32; heimdall_core::calibration::FEATURE_DIM];
    values[fi::BIAS] = 1.0;
    values[fi::GAZE_YAW] = gaze.yaw_deg;
    values[fi::GAZE_PITCH] = gaze.pitch_deg;
    values[fi::GAZE_X] = gaze.x;
    values[fi::GAZE_Y] = gaze.y;
    values[fi::GAZE_CONF] = gaze.confidence;
    values[fi::GAZE_ENTROPY] = gaze.entropy;
    let (cx, cy) = face.center();
    values[fi::FACE_CX] = cx;
    values[fi::FACE_CY] = cy;
    values[fi::FACE_W] = face.w;
    values[fi::HEAD_YAW] = pose.yaw_deg;
    values[fi::HEAD_PITCH] = pose.pitch_deg;
    values[fi::HEAD_ROLL] = pose.roll_deg;
    values[fi::IRIS_LX] = iris.left[0];
    values[fi::IRIS_LY] = iris.left[1];
    values[fi::IRIS_RX] = iris.right[0];
    values[fi::IRIS_RY] = iris.right[1];
    values[fi::IOD] = interocular_ratio;
    values[fi::FACE_ASPECT] = face_aspect;
    FeatureVector::new(values)
}
