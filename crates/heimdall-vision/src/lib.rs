//! Vision pipeline types, quality gates, ONNX preprocessing/manifest helpers,
//! scripted synthetic vision provider, and camera capture primitives.
//!
//! The real ONNX Runtime (`ort`) inference and hardware camera capture land in
//! Phase 4 behind the traits defined here.

pub mod camera;
pub mod decode;
pub mod features;
pub mod frame;
pub mod manifest;
pub mod observation;
pub mod pipeline;
pub mod preprocess;
pub mod quality;
pub mod scripted;

pub use camera::{FrameSource, LatestFrameSlot, NoopFrameSource, SyntheticFrameSource};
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
