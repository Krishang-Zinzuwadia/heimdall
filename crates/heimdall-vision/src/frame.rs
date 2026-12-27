//! Captured frame metadata and pixels.

use heimdall_core::session::SessionEpoch;
use std::sync::Arc;

/// One captured RGB frame. Pixels are shared (`Arc`) so clones are cheap; an
/// empty buffer marks a synthetic/metadata-only frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub epoch: SessionEpoch,
    pub index: u64,
    pub ts_ms: u64,
    pub width: u32,
    pub height: u32,
    pub rgb: Arc<[u8]>,
}

impl Frame {
    pub fn new(
        epoch: SessionEpoch,
        index: u64,
        ts_ms: u64,
        width: u32,
        height: u32,
        rgb: Vec<u8>,
    ) -> Self {
        Self { epoch, index, ts_ms, width, height, rgb: Arc::from(rgb) }
    }

    /// Metadata-only frame with no pixel buffer (used by scripted vision).
    pub fn empty(epoch: SessionEpoch, index: u64, ts_ms: u64, width: u32, height: u32) -> Self {
        Self { epoch, index, ts_ms, width, height, rgb: Arc::from(Vec::new()) }
    }

    /// True when this frame carries no pixel data.
    pub fn is_synthetic(&self) -> bool {
        self.rgb.is_empty()
    }

    /// True when the pixel buffer is present and sized for RGB8.
    pub fn has_valid_pixels(&self) -> bool {
        self.rgb.len() == (self.width as usize) * (self.height as usize) * 3
    }
}
