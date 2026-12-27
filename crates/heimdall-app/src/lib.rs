//! Heimdall application library: controller orchestration, calibration flow,
//! blink setup, encrypted profile storage, and the headless simulation runner.

pub mod blink_setup;
pub mod calibration_flow;
pub mod controller;
pub mod performance;
pub mod profile_store;
pub mod sim;

/// Application version reported by the CLI and diagnostics.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
