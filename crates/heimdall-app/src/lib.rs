//! Heimdall application library.
//!
//! Orchestration, controller wiring, CLI, and tray/UI bridges live here in later phases.

/// Application version reported by the CLI and diagnostics.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
