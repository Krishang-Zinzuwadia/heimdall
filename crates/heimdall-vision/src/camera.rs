//! Camera lifecycle primitives: the latest-frame slot and `FrameSource` trait
//! (`docs/01-architecture.md` §5, `docs/05` §9). Hardware capture is added in
//! Phase 4; the synthetic and no-op sources live here for simulation and tests.

use crate::frame::Frame;
use crate::pipeline::VisionError;
use heimdall_core::session::SessionEpoch;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

/// One-slot, drop-oldest latest-frame buffer. Never queues frames.
#[derive(Debug, Default)]
pub struct LatestFrameSlot {
    inner: Mutex<Option<Frame>>,
    dropped: AtomicU64,
    stored: AtomicU64,
}

impl LatestFrameSlot {
    pub fn new() -> Self {
        Self::default()
    }

    /// Stores a frame, replacing any unconsumed previous frame (counted as dropped).
    pub fn put(&self, frame: Frame) {
        if let Ok(mut guard) = self.inner.lock() {
            if guard.take().is_some() {
                self.dropped.fetch_add(1, Ordering::Relaxed);
            }
            self.stored.fetch_add(1, Ordering::Relaxed);
            *guard = Some(frame);
        }
    }

    /// Takes the newest frame, leaving the slot empty.
    pub fn take(&self) -> Option<Frame> {
        self.inner.lock().ok().and_then(|mut guard| guard.take())
    }

    /// Clones the newest frame reference without consuming it.
    pub fn peek(&self) -> Option<Frame> {
        self.inner.lock().ok().and_then(|guard| guard.clone())
    }

    /// Drops any buffered frame (call on disarm).
    pub fn clear(&self) {
        if let Ok(mut guard) = self.inner.lock() {
            *guard = None;
        }
    }

    pub fn is_empty(&self) -> bool {
        self.inner.lock().map(|guard| guard.is_none()).unwrap_or(true)
    }

    pub fn dropped_count(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    pub fn stored_count(&self) -> u64 {
        self.stored.load(Ordering::Relaxed)
    }
}

/// A source of [`Frame`]s with explicit open/close lifecycle.
///
/// Callers must enforce the camera privacy gate: `open` is only called while
/// the session state allows camera access, and `close` must be bounded (≤ 1 s).
pub trait FrameSource: Send {
    fn open(&mut self, epoch: SessionEpoch) -> Result<(), VisionError>;
    fn close(&mut self);
    fn is_open(&self) -> bool;
    /// Returns the next frame, or `None` when no frame is currently available.
    fn next_frame(&mut self) -> Result<Option<Frame>, VisionError>;
    fn description(&self) -> String;
}

/// A frame source that opens and closes without producing frames. Used by
/// simulation runs where frames are injected directly, and as a safe default.
#[derive(Debug, Default)]
pub struct NoopFrameSource {
    open: bool,
    epoch: Option<SessionEpoch>,
}

impl NoopFrameSource {
    pub fn new() -> Self {
        Self::default()
    }
}

impl FrameSource for NoopFrameSource {
    fn open(&mut self, epoch: SessionEpoch) -> Result<(), VisionError> {
        self.open = true;
        self.epoch = Some(epoch);
        Ok(())
    }

    fn close(&mut self) {
        self.open = false;
        self.epoch = None;
    }

    fn is_open(&self) -> bool {
        self.open
    }

    fn next_frame(&mut self) -> Result<Option<Frame>, VisionError> {
        Ok(None)
    }

    fn description(&self) -> String {
        "noop".into()
    }
}

/// Deterministic synthetic frame generator for camera-lifecycle simulation.
#[derive(Debug)]
pub struct SyntheticFrameSource {
    open: bool,
    epoch: Option<SessionEpoch>,
    next_index: u64,
    start_ts_ms: u64,
    fps: u32,
    width: u32,
    height: u32,
    max_frames: Option<u64>,
}

impl SyntheticFrameSource {
    pub fn new(fps: u32, width: u32, height: u32) -> Self {
        Self {
            open: false,
            epoch: None,
            next_index: 0,
            start_ts_ms: 0,
            fps: fps.max(1),
            width: width.max(1),
            height: height.max(1),
            max_frames: None,
        }
    }

    pub fn with_start_ts(mut self, ts_ms: u64) -> Self {
        self.start_ts_ms = ts_ms;
        self
    }

    pub fn with_max_frames(mut self, max_frames: u64) -> Self {
        self.max_frames = Some(max_frames);
        self
    }
}

impl FrameSource for SyntheticFrameSource {
    fn open(&mut self, epoch: SessionEpoch) -> Result<(), VisionError> {
        self.open = true;
        self.epoch = Some(epoch);
        self.next_index = 0;
        Ok(())
    }

    fn close(&mut self) {
        self.open = false;
        self.epoch = None;
    }

    fn is_open(&self) -> bool {
        self.open
    }

    fn next_frame(&mut self) -> Result<Option<Frame>, VisionError> {
        if !self.open {
            return Ok(None);
        }
        if let Some(max) = self.max_frames {
            if self.next_index >= max {
                return Ok(None);
            }
        }
        let epoch = self.epoch.unwrap_or_else(SessionEpoch::initial);
        let ts_ms =
            self.start_ts_ms + (self.next_index as u128 * 1000 / self.fps.max(1) as u128) as u64;
        let index = self.next_index;
        self.next_index += 1;
        Ok(Some(Frame::empty(epoch, index, ts_ms, self.width, self.height)))
    }

    fn description(&self) -> String {
        format!("synthetic {}x{}@{}fps", self.width, self.height, self.fps)
    }
}
