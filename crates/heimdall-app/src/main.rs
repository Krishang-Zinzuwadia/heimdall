//! Heimdall CLI entry point.
//!
//! Phase 1 provides the binary scaffold only; the headless runtime, simulation
//! runner, and calibration CLI are added in Phase 2, and the desktop shell in Phase 3.

fn main() {
    println!("heimdall {}", env!("CARGO_PKG_VERSION"));
}
