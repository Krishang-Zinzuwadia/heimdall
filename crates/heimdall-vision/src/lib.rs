//! Vision pipeline types, quality gates, ONNX preprocessing/manifest helpers,
//! scripted synthetic vision provider, and camera capture primitives.
//!
//! Real ONNX Runtime inference (`ort`) and hardware webcam capture (`nokhwa`)
//! are available behind the optional `onnx` and `camera` Cargo features.

pub mod camera;
#[cfg(feature = "camera")]
pub mod camera_nokhwa;
pub mod decode;
pub mod features;
pub mod frame;
pub mod manifest;
pub mod observation;
#[cfg(feature = "onnx")]
pub mod onnx;
pub mod pipeline;
pub mod preprocess;
pub mod quality;
pub mod scripted;

pub use camera::{FrameSource, LatestFrameSlot, NoopFrameSource, SyntheticFrameSource};
#[cfg(feature = "camera")]
pub use camera_nokhwa::NokhwaFrameSource;
pub use decode::{decode_gaze_bins, normalized_entropy, softmax};
pub use features::assemble_features;
pub use frame::Frame;
pub use manifest::{
    sha256_bytes, sha256_file, ModelEntry, ModelInputSpec, ModelKind, ModelManifest,
    ModelOutputSpec, MANIFEST_SCHEMA_VERSION,
};
pub use observation::{
    EyeClosureSignal, FaceBox, FaceDetection, FrameStats, GazeSample, GazeVector, HeadPose,
    IrisOffsets, LandmarkResult, SampleDropReason, VisionOutput,
};
#[cfg(feature = "onnx")]
pub use onnx::{OnnxFaceDetector, OnnxGazeEstimator, OnnxLandmarkDetector, OrtRuntime, OrtSession};
pub use pipeline::{
    FaceDetector, GazeEstimator, LandmarkDetector, VisionError, VisionPipeline, VisionProcessor,
};
pub use preprocess::{
    expand_face_crop, letterbox_params, preprocess_crop_to_chw, CropBox, Letterbox,
};
pub use quality::{evaluate_quality, FrameQuality, QualityConfig};
pub use scripted::{ScriptedVisionProcessor, VisionStateHandle};

/// Crate identifier used in diagnostics.
pub const COMPONENT: &str = "heimdall-vision";
