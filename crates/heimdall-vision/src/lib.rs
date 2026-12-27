//! Vision pipeline for Heimdall.
//!
//! Phase 1 provides the crate scaffold only. The frame types, quality gates,
//! estimator traits, synthetic provider, and ONNX preprocessing are implemented
//! in Phase 2, with the real `ort` runtime added in Phase 4.

/// Crate identifier used in diagnostics.
pub const COMPONENT: &str = "heimdall-vision";
