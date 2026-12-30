//! Configuration schema, defaults, validation, and storage paths for Heimdall.
//!
//! Mirrors `docs/01-architecture.md` §8, `docs/05-activation-and-hotkeys.md` §11,
//! `docs/06-interaction-and-cursor.md` and `docs/04-blink-and-intent.md` §10.
//! Unknown TOML keys are ignored (docs: additive keys warn, never crash).

use heimdall_core::blink::BlinkThresholds;
use heimdall_core::chord::{Chord, ChordError};
use heimdall_core::intent::{IntentConfig as CoreIntentConfig, RightClickMode};
use heimdall_core::session::ActivationTiming;
use heimdall_core::tracker::{MouseOverridePolicy, OneEuroParams, SmoothingKind, TrackerConfig};
use serde::{Deserialize, Deserializer, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use thiserror::Error;

/// Config schema version. Bump when incompatible changes are made.
pub const CONFIG_SCHEMA_VERSION: u32 = 1;

/// Reference pixels-per-degree for the 24" 1080p display at 60 cm.
pub const REFERENCE_PIXELS_PER_DEGREE: f32 = 38.0;

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("invalid chord for {field}: {source}")]
    Chord {
        field: &'static str,
        #[source]
        source: ChordError,
    },
    #[error("failed to read config: {0}")]
    Io(#[from] std::io::Error),
    #[error("failed to parse TOML config: {0}")]
    TomlParse(String),
    #[error("failed to serialize TOML config: {0}")]
    TomlSerialize(String),
    #[error("invalid configuration:\n{}", format_issues(.0))]
    Validation(Vec<ValidationIssue>),
}

fn format_issues(issues: &[ValidationIssue]) -> String {
    issues.iter().map(|i| format!("  - {}: {}", i.field, i.message)).collect::<Vec<_>>().join("\n")
}

/// One validation problem tied to a config field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationIssue {
    pub field: &'static str,
    pub message: String,
}

impl ValidationIssue {
    fn new(field: &'static str, message: impl Into<String>) -> Self {
        Self { field, message: message.into() }
    }
}

fn deserialize_opt_chord<'de, D>(deserializer: D) -> Result<Option<Chord>, D::Error>
where
    D: Deserializer<'de>,
{
    let raw: Option<String> = Option::deserialize(deserializer)?;
    match raw {
        None => Ok(None),
        Some(s) if s.trim().is_empty() => Ok(None),
        Some(s) => s.parse::<Chord>().map(Some).map_err(serde::de::Error::custom),
    }
}

fn default_true() -> bool {
    true
}

// --- Sections --------------------------------------------------------------

/// Hotkey mode: toggle (default) or hold (push-to-arm).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum HotkeyMode {
    #[default]
    Toggle,
    Hold,
}

/// Dedicated cancel key (consumed while armed).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "PascalCase")]
pub enum CancelKey {
    #[default]
    Esc,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HotkeyConfig {
    /// `None` means platform default (docs/05 §3). An empty TOML string also maps to `None`.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_opt_chord"
    )]
    pub chord: Option<Chord>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_opt_chord"
    )]
    pub secondary_chord: Option<Chord>,
    pub mode: HotkeyMode,
    pub cancel_key: CancelKey,
    pub toggle_debounce_ms: u32,
    pub chord_window_ms: u32,
    pub release_window_ms: u32,
    pub listen_when_armed: bool,
    pub hide_start_menu_on_win_chord: bool,
    pub allow_external_toggle: bool,
}

impl Default for HotkeyConfig {
    fn default() -> Self {
        Self {
            chord: None,
            secondary_chord: None,
            mode: HotkeyMode::Toggle,
            cancel_key: CancelKey::Esc,
            toggle_debounce_ms: 250,
            chord_window_ms: 80,
            release_window_ms: 150,
            listen_when_armed: true,
            hide_start_menu_on_win_chord: true,
            allow_external_toggle: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ActivationConfig {
    pub arm_grace_ms: u64,
    pub gaze_valid_required_ms: u64,
    pub arm_timeout_ms: u64,
    pub face_lost_disarm_ms: u64,
    pub auto_disarm_idle_ms: u64,
    pub allow_external_toggle: bool,
}

impl Default for ActivationConfig {
    fn default() -> Self {
        Self {
            arm_grace_ms: 400,
            gaze_valid_required_ms: 250,
            arm_timeout_ms: 1500,
            face_lost_disarm_ms: 10_000,
            auto_disarm_idle_ms: 0,
            allow_external_toggle: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CursorConfig {
    pub smoothing: SmoothingKind,
    pub one_euro_min_cutoff_hz: f32,
    pub one_euro_beta: f32,
    pub one_euro_d_cutoff_hz: f32,
    pub deadband_deg: f32,
    /// Whether physical-mouse preemption is active at all. Disabled by
    /// default during the live-testing phase: cursor readback on scaled
    /// displays (DPI 125–150%) drifts far past `mouse_preempt_px` between
    /// injected logical targets and physical cursor positions, which made
    /// "mouse override" fire without any mouse movement. Re-enable once the
    /// readback path is calibrated against physical pixels.
    pub mouse_preempt_enabled: bool,
    pub mouse_preempt_px: f32,
    pub mouse_preempt_cooldown_ms: u32,
    pub mouse_override: MouseOverridePolicy,
}

impl Default for CursorConfig {
    fn default() -> Self {
        Self {
            smoothing: SmoothingKind::OneEuro,
            one_euro_min_cutoff_hz: 1.0,
            one_euro_beta: 0.01,
            one_euro_d_cutoff_hz: 1.0,
            deadband_deg: 0.4,
            mouse_preempt_enabled: false,
            mouse_preempt_px: 15.0,
            mouse_preempt_cooldown_ms: 1500,
            mouse_override: MouseOverridePolicy::Suspend,
        }
    }
}

/// Source of the eye-closure score.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SignalSource {
    #[default]
    Auto,
    Blendshape,
    Ear,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct IntentSettings {
    pub signal_source: SignalSource,
    pub close_threshold: f32,
    pub open_threshold: f32,
    pub ear_close_ratio: f32,
    pub ear_open_ratio: f32,
    pub join_gap_ms: u32,
    pub bypass_setup: bool,
    pub involuntary_blink_max_ms: u32,
    pub doublet_gap_ms: u32,
    pub overlap_ratio: f32,
    pub duration_match_ms: u32,
    pub dwell_ms: u32,
    pub dwell_radius_deg: f32,
    pub dwell_cancel_grace_ms: u32,
    pub dwell_pause_on_blink: bool,
    pub dwell_max_pauses: u32,
    pub intent_blink_min_ms: u32,
    pub intent_blink_max_ms: u32,
    pub wink_min_ms: u32,
    pub right_click: RightClickMode,
    pub click_cooldown_ms: u32,
    pub rearm_move_deg: f32,
    pub post_blink_reacquire_ms: u32,
    pub pre_blink_cluster_n: usize,
    pub pre_blink_cluster_radius_deg: f32,
}

impl Default for IntentSettings {
    fn default() -> Self {
        Self {
            signal_source: SignalSource::Auto,
            close_threshold: 0.55,
            open_threshold: 0.30,
            ear_close_ratio: 0.72,
            ear_open_ratio: 0.85,
            join_gap_ms: 120,
            bypass_setup: false,
            involuntary_blink_max_ms: 400,
            doublet_gap_ms: 250,
            overlap_ratio: 0.60,
            duration_match_ms: 150,
            dwell_ms: 700,
            dwell_radius_deg: 1.5,
            dwell_cancel_grace_ms: 150,
            dwell_pause_on_blink: true,
            dwell_max_pauses: 2,
            intent_blink_min_ms: 450,
            intent_blink_max_ms: 1200,
            wink_min_ms: 350,
            right_click: RightClickMode::Off,
            click_cooldown_ms: 400,
            rearm_move_deg: 2.0,
            post_blink_reacquire_ms: 120,
            pre_blink_cluster_n: 3,
            pre_blink_cluster_radius_deg: 1.5,
        }
    }
}

impl IntentSettings {
    /// Converts to core blink thresholds.
    pub fn blink_thresholds(&self) -> BlinkThresholds {
        BlinkThresholds {
            close_threshold: self.close_threshold,
            open_threshold: self.open_threshold,
            join_gap_ms: self.join_gap_ms,
            intent_blink_min_ms: self.intent_blink_min_ms,
            intent_blink_max_ms: self.intent_blink_max_ms,
            wink_min_ms: self.wink_min_ms,
            involuntary_blink_max_ms: self.involuntary_blink_max_ms,
            doublet_gap_ms: self.doublet_gap_ms,
            overlap_ratio: self.overlap_ratio,
            duration_match_ms: self.duration_match_ms,
        }
    }
}

/// Calibration collection settings: training grid density and per-point
/// sample windows. Higher density (e.g. the default 5x5) yields a better
/// conditioned mapping fit at the cost of a longer calibration session.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CalibrationSettings {
    /// Training grid columns.
    pub grid_cols: u32,
    /// Training grid rows.
    pub grid_rows: u32,
    /// Normalised screen margin for the outermost targets (0.0-0.4).
    pub grid_margin: f32,
    /// Per-point gaze settling window in ms before samples are collected.
    pub settle_ms: u64,
    /// Per-point sample collection window in ms.
    pub collect_ms: u64,
}

impl Default for CalibrationSettings {
    fn default() -> Self {
        Self { grid_cols: 5, grid_rows: 5, grid_margin: 0.08, settle_ms: 900, collect_ms: 2000 }
    }
}

impl CalibrationSettings {
    /// Resolves the training grid for the calibration flow.
    pub fn grid(&self) -> heimdall_core::calibration::GridSpec {
        heimdall_core::calibration::GridSpec {
            cols: self.grid_cols,
            rows: self.grid_rows,
            margin: self.grid_margin,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VisionConfig {
    pub model: String,
    pub fps: u32,
    pub face_detect_interval: u32,
    pub min_face_ratio: f32,
}

impl Default for VisionConfig {
    fn default() -> Self {
        Self { model: "auto".into(), fps: 30, face_detect_interval: 1, min_face_ratio: 0.12 }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CameraConfig {
    pub index: u32,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
}

impl Default for CameraConfig {
    fn default() -> Self {
        Self { index: 0, width: 640, height: 480, fps: 30 }
    }
}

/// Overlay reticle style.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ReticleStyle {
    #[default]
    Ring,
    Crosshair,
    Dot,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OverlayConfig {
    pub enabled: bool,
    pub reticle_style: ReticleStyle,
    pub show_dwell_ring: bool,
    pub show_quality_hint: bool,
    #[serde(default = "default_true")]
    pub exclude_from_capture: bool,
}

impl Default for OverlayConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            reticle_style: ReticleStyle::Ring,
            show_dwell_ring: true,
            show_quality_hint: true,
            exclude_from_capture: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct PrivacyConfig {
    pub debug_recording: bool,
    pub store_gaze_samples: bool,
    pub telemetry: bool,
}

/// Top-level Heimdall configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub schema_version: u32,
    pub hotkey: HotkeyConfig,
    pub activation: ActivationConfig,
    pub cursor: CursorConfig,
    pub intent: IntentSettings,
    pub vision: VisionConfig,
    pub camera: CameraConfig,
    pub overlay: OverlayConfig,
    pub privacy: PrivacyConfig,
    pub calibration: CalibrationSettings,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            schema_version: CONFIG_SCHEMA_VERSION,
            hotkey: HotkeyConfig::default(),
            activation: ActivationConfig::default(),
            cursor: CursorConfig::default(),
            intent: IntentSettings::default(),
            vision: VisionConfig::default(),
            camera: CameraConfig::default(),
            overlay: OverlayConfig::default(),
            privacy: PrivacyConfig::default(),
            calibration: CalibrationSettings::default(),
        }
    }
}

impl Config {
    /// Effective activation chord (`None` in config → platform default).
    pub fn effective_chord(&self) -> Chord {
        Chord::configured_or_default(self.hotkey.chord.clone())
    }

    pub fn effective_secondary_chord(&self) -> Option<Chord> {
        self.hotkey.secondary_chord.clone()
    }

    pub fn activation_timing(&self) -> ActivationTiming {
        ActivationTiming {
            arm_grace_ms: self.activation.arm_grace_ms,
            gaze_valid_required_ms: self.activation.gaze_valid_required_ms,
            arm_timeout_ms: self.activation.arm_timeout_ms,
            face_lost_disarm_ms: self.activation.face_lost_disarm_ms,
        }
    }

    /// Builds tracker parameters, using `pixels_per_degree` from the active display.
    pub fn tracker_config(&self, pixels_per_degree: f32) -> TrackerConfig {
        let mut cfg = TrackerConfig::default();
        cfg.smoothing = self.cursor.smoothing;
        cfg.one_euro = OneEuroParams {
            min_cutoff_hz: self.cursor.one_euro_min_cutoff_hz,
            beta: self.cursor.one_euro_beta,
            d_cutoff_hz: self.cursor.one_euro_d_cutoff_hz,
        };
        cfg.deadband_deg = self.cursor.deadband_deg;
        cfg.pixels_per_degree = pixels_per_degree;
        cfg.post_blink_reacquire_ms = self.intent.post_blink_reacquire_ms;
        cfg.mouse_preempt_px = self.cursor.mouse_preempt_px;
        cfg.mouse_preempt_cooldown_ms = self.cursor.mouse_preempt_cooldown_ms;
        cfg.mouse_override = self.cursor.mouse_override;
        cfg
    }

    /// Builds core intent parameters. `wink_enabled` comes from the user's blink profile.
    pub fn intent_config(&self, pixels_per_degree: f32, wink_enabled: bool) -> CoreIntentConfig {
        CoreIntentConfig {
            thresholds: self.intent.blink_thresholds(),
            right_click: self.intent.right_click,
            wink_enabled,
            dwell_ms: self.intent.dwell_ms,
            dwell_radius_deg: self.intent.dwell_radius_deg,
            dwell_cancel_grace_ms: self.intent.dwell_cancel_grace_ms,
            dwell_pause_on_blink: self.intent.dwell_pause_on_blink,
            dwell_max_pauses: self.intent.dwell_max_pauses,
            click_cooldown_ms: self.intent.click_cooldown_ms,
            rearm_move_deg: self.intent.rearm_move_deg,
            post_blink_reacquire_ms: self.intent.post_blink_reacquire_ms,
            pre_blink_cluster_n: self.intent.pre_blink_cluster_n,
            pre_blink_cluster_radius_deg: self.intent.pre_blink_cluster_radius_deg,
            gaze_valid_required_ms: self.activation.gaze_valid_required_ms,
            pixels_per_degree,
        }
    }

    /// Validates ranges and cross-field constraints. Returns all issues found.
    pub fn validate(&self) -> Result<(), Vec<ValidationIssue>> {
        let mut issues = Vec::new();
        let mut check_range = |cond: bool, field: &'static str, message: &str| {
            if !cond {
                issues.push(ValidationIssue::new(field, message));
            }
        };
        // All checks use `check_range` so the closure is the only borrow of `issues`
        // until the closure goes out of scope at the end of this function.

        check_range(
            self.schema_version == CONFIG_SCHEMA_VERSION,
            "schema_version",
            "unsupported config schema version",
        );

        // Hotkey
        if let (Some(a), Some(b)) = (&self.hotkey.chord, &self.hotkey.secondary_chord) {
            check_range(a != b, "hotkey.secondary_chord", "must differ from hotkey.chord");
        }
        check_range(
            (50..=1000).contains(&self.hotkey.toggle_debounce_ms),
            "hotkey.toggle_debounce_ms",
            "must be within 50..=1000",
        );
        check_range(
            (10..=300).contains(&self.hotkey.chord_window_ms),
            "hotkey.chord_window_ms",
            "must be within 10..=300",
        );
        check_range(
            (20..=500).contains(&self.hotkey.release_window_ms),
            "hotkey.release_window_ms",
            "must be within 20..=500",
        );

        // Activation
        check_range(
            (100..=2000).contains(&self.activation.arm_grace_ms),
            "activation.arm_grace_ms",
            "must be within 100..=2000",
        );
        check_range(
            self.activation.gaze_valid_required_ms <= 2000,
            "activation.gaze_valid_required_ms",
            "must be within 0..=2000",
        );
        check_range(
            (500..=5000).contains(&self.activation.arm_timeout_ms),
            "activation.arm_timeout_ms",
            "must be within 500..=5000",
        );
        check_range(
            (1000..=60_000).contains(&self.activation.face_lost_disarm_ms),
            "activation.face_lost_disarm_ms",
            "must be within 1000..=60000",
        );
        check_range(
            self.activation.auto_disarm_idle_ms == 0
                || (10_000..=3_600_000).contains(&self.activation.auto_disarm_idle_ms),
            "activation.auto_disarm_idle_ms",
            "must be 0 (off) or within 10000..=3600000",
        );

        // Calibration
        check_range(
            (1..=9).contains(&self.calibration.grid_cols),
            "calibration.grid_cols",
            "must be within 1..=9",
        );
        check_range(
            (1..=9).contains(&self.calibration.grid_rows),
            "calibration.grid_rows",
            "must be within 1..=9",
        );
        check_range(
            (0.0..=0.4).contains(&self.calibration.grid_margin),
            "calibration.grid_margin",
            "must be within 0.0..=0.4",
        );
        check_range(
            (100..=5000).contains(&self.calibration.settle_ms),
            "calibration.settle_ms",
            "must be within 100..=5000",
        );
        check_range(
            (250..=8000).contains(&self.calibration.collect_ms),
            "calibration.collect_ms",
            "must be within 250..=8000",
        );

        // Cursor
        check_range(
            (0.1..=10.0).contains(&self.cursor.one_euro_min_cutoff_hz),
            "cursor.one_euro_min_cutoff_hz",
            "must be within 0.1..=10.0",
        );
        check_range(
            (0.0..=1.0).contains(&self.cursor.one_euro_beta),
            "cursor.one_euro_beta",
            "must be within 0.0..=1.0",
        );
        check_range(
            (0.1..=10.0).contains(&self.cursor.one_euro_d_cutoff_hz),
            "cursor.one_euro_d_cutoff_hz",
            "must be within 0.1..=10.0",
        );
        check_range(
            (0.0..=3.0).contains(&self.cursor.deadband_deg),
            "cursor.deadband_deg",
            "must be within 0.0..=3.0",
        );
        check_range(
            (0.0..=200.0).contains(&self.cursor.mouse_preempt_px),
            "cursor.mouse_preempt_px",
            "must be within 0.0..=200.0",
        );
        check_range(
            self.cursor.mouse_preempt_cooldown_ms <= 10_000,
            "cursor.mouse_preempt_cooldown_ms",
            "must be within 0..=10000",
        );

        // Intent
        check_range(
            (0.3..=0.9).contains(&self.intent.close_threshold),
            "intent.close_threshold",
            "must be within 0.3..=0.9",
        );
        check_range(
            (0.05..=0.9).contains(&self.intent.open_threshold),
            "intent.open_threshold",
            "must be within 0.05..=0.9",
        );
        check_range(
            self.intent.open_threshold < self.intent.close_threshold,
            "intent.open_threshold",
            "must be lower than intent.close_threshold",
        );
        check_range(
            (0.3..=0.95).contains(&self.intent.ear_close_ratio),
            "intent.ear_close_ratio",
            "must be within 0.3..=0.95",
        );
        check_range(
            (0.3..=1.0).contains(&self.intent.ear_open_ratio),
            "intent.ear_open_ratio",
            "must be within 0.3..=1.0",
        );
        check_range(
            self.intent.ear_open_ratio > self.intent.ear_close_ratio,
            "intent.ear_open_ratio",
            "must be greater than intent.ear_close_ratio",
        );
        check_range(self.intent.join_gap_ms <= 500, "intent.join_gap_ms", "must be within 0..=500");
        check_range(
            self.intent.involuntary_blink_max_ms <= self.intent.intent_blink_min_ms,
            "intent.involuntary_blink_max_ms",
            "must not exceed intent.intent_blink_min_ms",
        );
        check_range(
            self.intent.doublet_gap_ms <= 500,
            "intent.doublet_gap_ms",
            "must be within 0..=500",
        );
        check_range(
            (0.1..=1.0).contains(&self.intent.overlap_ratio),
            "intent.overlap_ratio",
            "must be within 0.1..=1.0",
        );
        check_range(
            (400..=1200).contains(&self.intent.dwell_ms),
            "intent.dwell_ms",
            "must be within 400..=1200",
        );
        check_range(
            (0.3..=5.0).contains(&self.intent.dwell_radius_deg),
            "intent.dwell_radius_deg",
            "must be within 0.3..=5.0",
        );
        check_range(
            self.intent.dwell_cancel_grace_ms <= 1000,
            "intent.dwell_cancel_grace_ms",
            "must be within 0..=1000",
        );
        check_range(
            self.intent.dwell_max_pauses <= 10,
            "intent.dwell_max_pauses",
            "must be within 0..=10",
        );
        check_range(
            (350..=700).contains(&self.intent.intent_blink_min_ms),
            "intent.intent_blink_min_ms",
            "must be within 350..=700",
        );
        check_range(
            (600..=3000).contains(&self.intent.intent_blink_max_ms),
            "intent.intent_blink_max_ms",
            "must be within 600..=3000",
        );
        check_range(
            self.intent.intent_blink_max_ms > self.intent.intent_blink_min_ms,
            "intent.intent_blink_max_ms",
            "must be greater than intent.intent_blink_min_ms",
        );
        check_range(
            (200..=1000).contains(&self.intent.wink_min_ms),
            "intent.wink_min_ms",
            "must be within 200..=1000",
        );
        check_range(
            (100..=2000).contains(&self.intent.click_cooldown_ms),
            "intent.click_cooldown_ms",
            "must be within 100..=2000",
        );
        check_range(
            (0.5..=10.0).contains(&self.intent.rearm_move_deg),
            "intent.rearm_move_deg",
            "must be within 0.5..=10.0",
        );
        check_range(
            self.intent.post_blink_reacquire_ms <= 1000,
            "intent.post_blink_reacquire_ms",
            "must be within 0..=1000",
        );
        check_range(
            (1..=10).contains(&self.intent.pre_blink_cluster_n),
            "intent.pre_blink_cluster_n",
            "must be within 1..=10",
        );
        check_range(
            (0.3..=5.0).contains(&self.intent.pre_blink_cluster_radius_deg),
            "intent.pre_blink_cluster_radius_deg",
            "must be within 0.3..=5.0",
        );

        // Vision
        check_range(!self.vision.model.trim().is_empty(), "vision.model", "must not be empty");
        check_range((15..=60).contains(&self.vision.fps), "vision.fps", "must be within 15..=60");
        check_range(
            (1..=10).contains(&self.vision.face_detect_interval),
            "vision.face_detect_interval",
            "must be within 1..=10",
        );
        check_range(
            (0.02..=0.9).contains(&self.vision.min_face_ratio),
            "vision.min_face_ratio",
            "must be within 0.02..=0.9",
        );

        // Camera
        check_range(
            (160..=1920).contains(&self.camera.width),
            "camera.width",
            "must be within 160..=1920",
        );
        check_range(
            (120..=1080).contains(&self.camera.height),
            "camera.height",
            "must be within 120..=1080",
        );
        check_range((5..=60).contains(&self.camera.fps), "camera.fps", "must be within 5..=60");

        drop(check_range);
        if issues.is_empty() {
            Ok(())
        } else {
            Err(issues)
        }
    }

    /// Parses and validates TOML text.
    pub fn load_from_str(raw: &str) -> Result<Self, ConfigError> {
        let config: Config =
            toml::from_str(raw).map_err(|e| ConfigError::TomlParse(e.to_string()))?;
        config.validate().map_err(ConfigError::Validation)?;
        Ok(config)
    }

    /// Loads from `path`; missing files yield defaults.
    pub fn load_from_path(path: &Path) -> Result<Self, ConfigError> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let raw = fs::read_to_string(path)?;
        Self::load_from_str(&raw)
    }

    /// Resolves config with precedence CLI override path > `paths.config_file()` > defaults.
    pub fn load_resolving(cli_config: Option<&Path>, paths: &Paths) -> Result<Self, ConfigError> {
        let path = cli_config.map(|p| p.to_path_buf()).unwrap_or_else(|| paths.config_file());
        Self::load_from_path(&path)
    }

    pub fn save_to_path(&self, path: &Path) -> Result<(), ConfigError> {
        self.validate().map_err(ConfigError::Validation)?;
        let text =
            toml::to_string_pretty(self).map_err(|e| ConfigError::TomlSerialize(e.to_string()))?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, text)?;
        Ok(())
    }

    pub fn save(&self, paths: &Paths) -> Result<(), ConfigError> {
        self.save_to_path(&paths.config_file())
    }
}

/// Per-user data directory layout (docs/01 §8.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    root: PathBuf,
}

impl Paths {
    /// Resolves the data root: `HEIMDALL_DATA_DIR` env override, else the OS data dir.
    pub fn resolve() -> Self {
        if let Ok(dir) = std::env::var("HEIMDALL_DATA_DIR") {
            if !dir.trim().is_empty() {
                return Self { root: PathBuf::from(dir) };
            }
        }
        let base = dirs::data_dir().or_else(dirs::config_dir).unwrap_or_else(|| PathBuf::from("."));
        Self { root: base.join("heimdall") }
    }

    pub fn from_root(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn config_file(&self) -> PathBuf {
        self.root.join("config.toml")
    }

    pub fn profiles_dir(&self) -> PathBuf {
        self.root.join("profiles")
    }

    pub fn default_profile_dir(&self) -> PathBuf {
        self.profiles_dir().join("default")
    }

    pub fn calibration_file(&self) -> PathBuf {
        self.default_profile_dir().join("calibration.json.enc")
    }

    pub fn intent_file(&self) -> PathBuf {
        self.default_profile_dir().join("intent.json.enc")
    }

    pub fn logs_dir(&self) -> PathBuf {
        self.root.join("logs")
    }

    pub fn models_dir(&self) -> PathBuf {
        self.root.join("models")
    }

    /// Creates the data directory tree if missing.
    pub fn ensure_dirs(&self) -> std::io::Result<()> {
        fs::create_dir_all(self.default_profile_dir())?;
        fs::create_dir_all(self.logs_dir())?;
        fs::create_dir_all(self.models_dir())?;
        Ok(())
    }
}

impl Default for Paths {
    fn default() -> Self {
        Self::resolve()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calibration_settings_default_to_dense_grid() {
        let settings = CalibrationSettings::default();
        assert_eq!(settings.grid_cols, 5);
        assert_eq!(settings.grid_rows, 5);
        assert!((settings.grid_margin - 0.08).abs() < 1e-6);
        assert_eq!(settings.settle_ms, 900);
        assert_eq!(settings.collect_ms, 2000);
        let grid = settings.grid();
        assert_eq!(grid.cols, 5);
        assert_eq!(grid.rows, 5);
    }

    #[test]
    fn default_config_validates_and_carries_calibration_section() {
        let config = Config::default();
        assert!(config.validate().is_ok());
        assert_eq!(config.calibration, CalibrationSettings::default());
    }

    #[test]
    fn calibration_settings_validation_rejects_out_of_range() {
        let mut config = Config::default();
        config.calibration.grid_cols = 12;
        let issues = config.validate().unwrap_err();
        assert!(issues.iter().any(|i| i.field == "calibration.grid_cols"));
        config.calibration.grid_cols = 5;
        config.calibration.collect_ms = 10;
        let issues = config.validate().unwrap_err();
        assert!(issues.iter().any(|i| i.field == "calibration.collect_ms"));
    }

    #[test]
    fn config_without_calibration_section_uses_defaults() {
        let text = r#"
schema_version = 1
[hotkey]
chord = "Ctrl+F3"
"#;
        let config: Config = toml::from_str(text).expect("deserializes");
        assert_eq!(config.calibration.grid_cols, 5);
        assert_eq!(config.calibration.grid_rows, 5);
    }
}
