//! Platform adapters for Heimdall: global hotkeys, pointer/click injection,
//! display enumeration, overlay window glue, and permission checks.
//!
//! Phase 1 provides the crate scaffold only. Platform traits and the Windows
//! implementations arrive in Phase 2; macOS and Linux adapters arrive in Phase 4.

/// Crate identifier used in diagnostics.
pub const COMPONENT: &str = "heimdall-platform";
