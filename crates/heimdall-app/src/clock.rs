//! Shared wall-clock helper (Unix epoch milliseconds) for live runtime,
//! controller timers, and captured frame stamps.

use std::time::{SystemTime, UNIX_EPOCH};

/// Milliseconds since the Unix epoch, clamped to 0 on pre-epoch clocks.
pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}
