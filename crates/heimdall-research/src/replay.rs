//! Replay/session JSON format shared by recording tools, the replay runner, and
//! golden fixtures (docs/09-evaluation-and-testing.md §4).

use heimdall_core::tracker::DisplayRect;
use serde::{Deserialize, Serialize};

/// Current replay schema version.
pub const REPLAY_SCHEMA_VERSION: u32 = 1;

/// Display geometry and scale used during a recorded session.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DisplayMeta {
    pub id: u32,
    pub name: String,
    pub rect: DisplayRect,
    pub scale: f32,
    pub viewing_distance_cm: f32,
    pub pixels_per_degree: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CameraMeta {
    pub name: String,
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelMeta {
    pub id: String,
    pub version: String,
}

/// A target shown on screen at a known time and place.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GroundTruthTarget {
    pub t_ms: u64,
    pub x: f32,
    pub y: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

impl GroundTruthTarget {
    pub fn new(t_ms: u64, x: f32, y: f32) -> Self {
        Self { t_ms, x, y, label: None }
    }

    pub fn labelled(t_ms: u64, x: f32, y: f32, label: impl Into<String>) -> Self {
        Self { t_ms, x, y, label: Some(label.into()) }
    }
}

/// Kind of gesture the participant was instructed to perform.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstructedGestureKind {
    DwellClick,
    LongBlinkClick,
    WinkRightClick,
    InvoluntaryBlink,
    ProlongedClosure,
}

/// A gesture instruction on the timeline (used for intent recall/precision).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InstructedGesture {
    pub start_ms: u64,
    pub end_ms: u64,
    pub kind: InstructedGestureKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y: Option<f32>,
}

/// Where the frames for this session come from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FrameSourceDesc {
    /// e.g. `"video"`, `"frame_sequence"`, or `"synthetic"`.
    pub kind: String,
    pub path: String,
    pub fps: u32,
    pub frame_count: u32,
    pub width: u32,
    pub height: u32,
}

/// Full session description persisted as `session.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReplaySession {
    pub schema_version: u32,
    pub session_id: String,
    pub recorded_at: String,
    pub app_version: String,
    pub display: DisplayMeta,
    pub camera: CameraMeta,
    pub model: ModelMeta,
    pub conditions: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub participant_id: Option<String>,
    pub consent: bool,
    pub targets: Vec<GroundTruthTarget>,
    pub gestures: Vec<InstructedGesture>,
    pub frame_source: FrameSourceDesc,
}

impl ReplaySession {
    /// Minimal structural validation for replay files.
    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version != REPLAY_SCHEMA_VERSION {
            return Err(format!(
                "unsupported replay schema_version {} (expected {})",
                self.schema_version, REPLAY_SCHEMA_VERSION
            ));
        }
        if self.session_id.trim().is_empty() {
            return Err("session_id must not be empty".into());
        }
        if self.frame_source.fps == 0 {
            return Err("frame_source.fps must be greater than 0".into());
        }
        if self.display.pixels_per_degree <= 0.0 {
            return Err("display.pixels_per_degree must be greater than 0".into());
        }
        if self.display.rect.w <= 0.0 || self.display.rect.h <= 0.0 {
            return Err("display rect must have positive dimensions".into());
        }
        Ok(())
    }
}
