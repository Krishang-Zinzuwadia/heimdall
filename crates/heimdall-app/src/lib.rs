//! Heimdall application library: controller orchestration, calibration flow,
//! blink setup, encrypted profile storage, and the headless simulation runner.

pub mod blink_setup;
pub mod bmp;
pub mod calibration_flow;
#[cfg(feature = "live")]
pub mod camera_check;
pub mod clock;
pub mod controller;
#[cfg(feature = "live")]
pub mod live;
pub mod models;
pub mod offline_fit;
pub mod performance;
pub mod profile_store;
pub mod refine;
pub mod sim;

/// Application version reported by the CLI and diagnostics.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
