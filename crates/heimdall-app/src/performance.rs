//! Rolling performance monitor and adaptive degradation ladder
//! (`docs/08-latency-and-performance.md` §5–8).
//!
//! One-second windows of per-frame processing time drive levels 0–5:
//! 0 full → 1 face-detect skip → 2 lightweight model → 3 20 fps → 4 15 fps →
//! 5 paused (probe-only). Worsening is immediate; improvement requires
//! `improve_hold_ms` at a lower load, and level 5 requires `severe_hold_ms`
//! of sustained severe frames before engaging.

use serde::{Deserialize, Serialize};

/// Adaptive degradation levels (docs/08 §5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DegradationLevel {
    Full,
    FaceDetectSkip,
    LightweightModel,
    LowFps20,
    LowFps15,
    Paused,
}

impl DegradationLevel {
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::Full => 0,
            Self::FaceDetectSkip => 1,
            Self::LightweightModel => 2,
            Self::LowFps20 => 3,
            Self::LowFps15 => 4,
            Self::Paused => 5,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::FaceDetectSkip => "face-detect-skip",
            Self::LightweightModel => "lightweight-model",
            Self::LowFps20 => "low-fps-20",
            Self::LowFps15 => "low-fps-15",
            Self::Paused => "paused-probe",
        }
    }
}

/// Serializable performance state for diagnostics and the HUD.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PerformanceSnapshot {
    pub level: u8,
    pub level_name: String,
    pub avg_frame_ms: f32,
    pub effective_fps: f32,
    pub frames_recorded: u64,
    pub level_changes: u32,
    pub last_change_ms: u64,
}

/// Reported when the degradation level changes.
#[derive(Debug, Clone, PartialEq)]
pub struct LevelChange {
    pub from: DegradationLevel,
    pub to: DegradationLevel,
    pub avg_frame_ms: f32,
    pub ts_ms: u64,
}

/// Monitor tuning (defaults from docs/08 §5).
#[derive(Debug, Clone, PartialEq)]
pub struct PerformanceMonitorConfig {
    pub window_ms: u64,
    pub improve_hold_ms: u64,
    pub severe_hold_ms: u64,
    /// Thresholds for levels 1..=5 in milliseconds (24, 28, 33, 50, 80).
    pub thresholds_ms: [f32; 5],
}

impl Default for PerformanceMonitorConfig {
    fn default() -> Self {
        Self {
            window_ms: 1_000,
            improve_hold_ms: 5_000,
            severe_hold_ms: 2_000,
            thresholds_ms: [24.0, 28.0, 33.0, 50.0, 80.0],
        }
    }
}

/// Sliding-window frame-time monitor with hysteresis.
#[derive(Debug, Clone)]
pub struct PerformanceMonitor {
    cfg: PerformanceMonitorConfig,
    level: DegradationLevel,
    window_start_ms: Option<u64>,
    sum_ms: f64,
    count: u32,
    window_avg_ms: f32,
    frames: u64,
    level_changes: u32,
    last_change_ms: u64,
    severe_since_ms: Option<u64>,
}

impl PerformanceMonitor {
    pub fn new(cfg: PerformanceMonitorConfig) -> Self {
        Self {
            cfg,
            level: DegradationLevel::Full,
            window_start_ms: None,
            sum_ms: 0.0,
            count: 0,
            window_avg_ms: 0.0,
            frames: 0,
            level_changes: 0,
            last_change_ms: 0,
            severe_since_ms: None,
        }
    }

    pub fn level(&self) -> DegradationLevel {
        self.level
    }

    pub fn average_frame_ms(&self) -> f32 {
        self.window_avg_ms
    }

    pub fn effective_fps(&self) -> f32 {
        if self.window_avg_ms > 0.0 {
            1000.0 / self.window_avg_ms
        } else {
            0.0
        }
    }

    pub fn frames_recorded(&self) -> u64 {
        self.frames
    }

    /// Resets rolling stats and returns to the full-performance level.
    pub fn reset(&mut self) {
        self.level = DegradationLevel::Full;
        self.window_start_ms = None;
        self.sum_ms = 0.0;
        self.count = 0;
        self.window_avg_ms = 0.0;
        self.severe_since_ms = None;
    }

    fn set_level(&mut self, to: DegradationLevel, avg_frame_ms: f32, ts_ms: u64) -> LevelChange {
        let from = self.level;
        self.level = to;
        self.level_changes = self.level_changes.saturating_add(1);
        self.last_change_ms = ts_ms;
        LevelChange { from, to, avg_frame_ms, ts_ms }
    }

    /// Records one frame's processing duration. Returns `Some(change)` when the
    /// degradation level changed on this window boundary.
    pub fn record(&mut self, ts_ms: u64, frame_ms: f32) -> Option<LevelChange> {
        if !frame_ms.is_finite() || frame_ms < 0.0 {
            return None;
        }
        self.frames = self.frames.saturating_add(1);
        let start = *self.window_start_ms.get_or_insert(ts_ms);
        self.sum_ms += frame_ms as f64;
        self.count = self.count.saturating_add(1);
        if ts_ms.saturating_sub(start) < self.cfg.window_ms {
            return None;
        }

        let avg = (self.sum_ms / self.count.max(1) as f64) as f32;
        self.window_avg_ms = avg;
        self.sum_ms = 0.0;
        self.count = 0;
        self.window_start_ms = Some(ts_ms);

        let [t1, t2, t3, t4, t5] = self.cfg.thresholds_ms;
        let severe = avg > t5;
        if severe {
            let since = *self.severe_since_ms.get_or_insert(ts_ms);
            if ts_ms.saturating_sub(since) < self.cfg.severe_hold_ms {
                // Sustained severe load not yet long enough for level 5.
            }
        } else {
            self.severe_since_ms = None;
        }

        let mut target = if avg > t4 {
            4
        } else if avg > t3 {
            3
        } else if avg > t2 {
            2
        } else if avg > t1 {
            1
        } else {
            0
        };
        if severe {
            if let Some(since) = self.severe_since_ms {
                if ts_ms.saturating_sub(since) >= self.cfg.severe_hold_ms {
                    target = 5;
                }
            }
        }

        let current = self.level.as_u8();
        if target > current {
            let to = Self::level_from_u8(target);
            return Some(self.set_level(to, avg, ts_ms));
        }
        if target < current && ts_ms.saturating_sub(self.last_change_ms) >= self.cfg.improve_hold_ms
        {
            let to = Self::level_from_u8(target);
            return Some(self.set_level(to, avg, ts_ms));
        }
        None
    }

    fn level_from_u8(value: u8) -> DegradationLevel {
        match value {
            0 => DegradationLevel::Full,
            1 => DegradationLevel::FaceDetectSkip,
            2 => DegradationLevel::LightweightModel,
            3 => DegradationLevel::LowFps20,
            4 => DegradationLevel::LowFps15,
            _ => DegradationLevel::Paused,
        }
    }

    pub fn snapshot(&self) -> PerformanceSnapshot {
        PerformanceSnapshot {
            level: self.level.as_u8(),
            level_name: self.level.label().to_string(),
            avg_frame_ms: self.window_avg_ms,
            effective_fps: self.effective_fps(),
            frames_recorded: self.frames,
            level_changes: self.level_changes,
            last_change_ms: self.last_change_ms,
        }
    }
}

impl Default for PerformanceMonitor {
    fn default() -> Self {
        Self::new(PerformanceMonitorConfig::default())
    }
}
