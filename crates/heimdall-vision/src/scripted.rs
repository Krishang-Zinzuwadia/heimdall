//! Deterministic scripted vision provider for CLI simulation and tests.
//!
//! The runtime updates a shared [`VisionStateHandle`] before each frame, and
//! the processor stamps the current frame's epoch/index/timestamp onto it.

use crate::frame::Frame;
use crate::observation::{EyeClosureSignal, GazeSample, SampleDropReason, VisionOutput};
use crate::pipeline::{VisionError, VisionProcessor};
use crate::quality::FrameQuality;
use std::sync::{Arc, Mutex};

/// Template for one scripted vision output.
#[derive(Debug, Clone, PartialEq)]
pub struct ScriptedSample {
    pub face_present: bool,
    pub sample: Option<GazeSample>,
    pub blink: EyeClosureSignal,
    pub quality: FrameQuality,
    pub drop_reason: Option<SampleDropReason>,
    pub confidence: f32,
}

impl ScriptedSample {
    pub fn no_face() -> Self {
        Self {
            face_present: false,
            sample: None,
            blink: EyeClosureSignal::default(),
            quality: FrameQuality::ok(),
            drop_reason: Some(SampleDropReason::NoFace),
            confidence: 0.0,
        }
    }

    pub fn with_sample(sample: GazeSample, blink: EyeClosureSignal) -> Self {
        Self {
            face_present: true,
            sample: Some(sample),
            blink,
            quality: FrameQuality::ok(),
            drop_reason: None,
            confidence: 0.9,
        }
    }

    /// Eyes closed: closure signal present, gaze sample dropped.
    pub fn eyes_closed(blink: EyeClosureSignal) -> Self {
        let mut quality = FrameQuality::ok();
        quality.eyes_closed = true;
        Self {
            face_present: true,
            sample: None,
            blink,
            quality,
            drop_reason: Some(SampleDropReason::EyesClosed),
            confidence: 0.5,
        }
    }

    /// Face visible for framing/acquisition but no usable gaze sample yet.
    pub fn face_only() -> Self {
        Self {
            face_present: true,
            sample: None,
            blink: EyeClosureSignal::both(0.0),
            quality: FrameQuality::ok(),
            drop_reason: Some(SampleDropReason::LowConfidence),
            confidence: 0.5,
        }
    }
}

/// Shared handle used by the simulation driver to swap the current template.
#[derive(Debug, Clone)]
pub struct VisionStateHandle {
    inner: Arc<Mutex<ScriptedSample>>,
}

impl VisionStateHandle {
    pub fn new(initial: ScriptedSample) -> Self {
        Self { inner: Arc::new(Mutex::new(initial)) }
    }

    pub fn set(&self, sample: ScriptedSample) {
        if let Ok(mut guard) = self.inner.lock() {
            *guard = sample;
        }
    }

    pub fn get(&self) -> ScriptedSample {
        self.inner.lock().map(|guard| guard.clone()).unwrap_or_else(|_| ScriptedSample::no_face())
    }
}

/// A [`VisionProcessor`] that returns the current shared scripted template.
pub struct ScriptedVisionProcessor {
    state: VisionStateHandle,
    name: String,
}

impl ScriptedVisionProcessor {
    /// Returns the processor and its shared handle.
    pub fn new(name: impl Into<String>, initial: ScriptedSample) -> (Self, VisionStateHandle) {
        let handle = VisionStateHandle::new(initial);
        let processor = Self { state: handle.clone(), name: name.into() };
        (processor, handle)
    }
}

impl VisionProcessor for ScriptedVisionProcessor {
    fn process(&mut self, frame: &Frame) -> Result<VisionOutput, VisionError> {
        let template = self.state.get();
        let sample = template.sample.map(|mut sample| {
            sample.epoch = frame.epoch;
            sample.frame_index = frame.index;
            sample.ts_ms = frame.ts_ms;
            sample
        });
        Ok(VisionOutput {
            epoch: frame.epoch,
            frame_index: frame.index,
            ts_ms: frame.ts_ms,
            face_present: template.face_present,
            sample,
            blink: template.blink,
            quality: template.quality,
            drop_reason: template.drop_reason,
            confidence: template.confidence,
        })
    }

    fn name(&self) -> String {
        self.name.clone()
    }
}
