//! Rust research, replay, and benchmark tooling for Heimdall.
//!
//! All tooling shares `heimdall-core` with the application so benchmark metrics
//! transfer directly to the shipped pipeline (ADR-0001, ADR-0002).

pub mod metrics;
pub mod replay;
pub mod synthetic;
