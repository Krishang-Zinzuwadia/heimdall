//! Controller orchestration: executes activation-FSM effects, gates frames by
//! epoch, runs vision → tracker → intent → injector, and handles disarm
//! ordering (`docs/01-architecture.md` §5–7, `docs/05-activation-and-hotkeys.md`).

use crate::blink_setup::{BlinkSetup, BlinkSetupEvent, BlinkSetupParams};
use crate::calibration_flow::{
    CalibrationEvent, CalibrationFlow, CalibrationOutcome, CalibrationParams, CalibrationPhase,
    DEFAULT_COLLECT_MS, DEFAULT_SETTLE_MS,
};
use crate::performance::{
    DegradationLevel, PerformanceMonitor, PerformanceMonitorConfig, PerformanceSnapshot,
};
use crate::profile_store::{IntentProfile, ProfileStore, StoreError};
use heimdall_config::{Config, HotkeyMode, Paths};
use heimdall_core::calibration::{
    compute_layout_fingerprint, CalibrationProfile, FingerprintDisplay, FingerprintInputs,
    ScreenMapping, ValidationStatus, FEATURE_VERSION, PROFILE_SCHEMA_VERSION,
};
use heimdall_core::chord::ModifierMask;
use heimdall_core::chord_detector::ChordAction;
use heimdall_core::intent::{
    ClickButton, GestureKind, GuardDenial, IntentEngine, IntentEvent, IntentGuards, IntentState,
    IntentTick,
};
use heimdall_core::session::{
    ActivationEffect, ActivationEvent, ActivationFsm, ArmSource, DisarmReason, SessionEpoch,
    SessionState, Transition,
};
use heimdall_core::tracker::{
    DisplayRect, MousePreemption, Point, PointerTarget, Tracker, TrackerSample,
};
use heimdall_platform::{DisplayInfo, DisplayProvider, ForegroundMonitor, PointerBackend};
use heimdall_vision::{Frame, FrameSource, VisionOutput, VisionProcessor};
use serde::{Deserialize, Serialize};
use std::time::Instant;
use thiserror::Error;

/// Tracking-mode per-frame diagnostic dump, enabled with
/// `HEIMDALL_TRACKING_DUMP=<base>` (CLI or desktop). Writes
/// `<base>.tracking.csv` with the raw calibration-mapping prediction
/// (normalised u/v + screen px), the smoothed tracker target, and the last
/// injected pointer position, so live tracking accuracy can be analysed
/// against known look targets.
#[allow(clippy::too_many_arguments)]
fn dump_tracking_frame(
    out: &heimdall_vision::VisionOutput,
    calibration: &Option<CalibrationProfile>,
    active_display: &heimdall_platform::DisplayInfo,
    predicted: Option<heimdall_core::tracker::Point>,
    target: Option<&heimdall_core::tracker::PointerTarget>,
    last_injected: Option<(f32, f32)>,
    eyes: Option<(heimdall_vision::EyeDiagnostics, heimdall_vision::EyeDiagnostics)>,
) {
    use std::io::Write;
    let Ok(base) = std::env::var("HEIMDALL_TRACKING_DUMP") else {
        return;
    };
    let path = format!("{base}.tracking.csv");
    let exists = std::path::Path::new(&path).exists();
    let display_id = active_display.id.to_string();
    let uv = out.sample.as_ref().and_then(|sample| {
        calibration.as_ref().and_then(|profile| profile.predict_uv(&display_id, &sample.features))
    });
    let mut line = String::new();
    if !exists {
        line.push_str(
            "ts_ms,epoch,face,quality_ok,eyes_closed,drop,confidence,u_pred,v_pred,pred_x,pred_y,target_x,target_y,target_fixation,inj_x,inj_y",
        );
        for i in 0..heimdall_core::calibration::FEATURE_DIM {
            line.push_str(&format!(",f{i}"));
        }
        line.push_str(
            ",ccon_l,ccon_r,open_l,open_r,base_l,base_r,roi_luma_l,roi_luma_r,blink_l,blink_r\n",
        );
    }
    let (px, py) = predicted.map(|p| (p.x, p.y)).unwrap_or((f32::NAN, f32::NAN));
    let (tu, tv) = uv.unwrap_or((f32::NAN, f32::NAN));
    let (tx, ty, fix) =
        target.map(|t| (t.x, t.y, t.fixation)).unwrap_or((f32::NAN, f32::NAN, false));
    let (ix, iy) = last_injected.unwrap_or((f32::NAN, f32::NAN));
    line.push_str(&format!(
        "{},{},{},{},{},{},{:.4},{:.4},{:.4},{:.1},{:.1},{:.1},{:.1},{},{:.1},{:.1}",
        out.ts_ms,
        out.epoch.0,
        out.face_present,
        out.quality.is_ok(),
        out.quality.eyes_closed,
        out.drop_reason.map(|r| r.as_str()).unwrap_or("none"),
        out.confidence,
        tu,
        tv,
        px,
        py,
        tx,
        ty,
        fix,
        ix,
        iy,
    ));
    if let Some(sample) = &out.sample {
        for value in sample.features.as_slice() {
            line.push_str(&format!(",{value:.6}"));
        }
    } else {
        for _ in 0..heimdall_core::calibration::FEATURE_DIM {
            line.push_str(",-");
        }
    }
    if let Some((le, re)) = eyes {
        line.push_str(&format!(
            ",{:.4},{:.4},{:.4},{:.4},{:.4},{:.4},{:.1},{:.1}",
            le.center_contrast,
            re.center_contrast,
            le.openness,
            re.openness,
            le.baseline,
            re.baseline,
            le.mean_luma,
            re.mean_luma,
        ));
    } else {
        line.push_str(",-,-,-,-,-,-,-,-");
    }
    match (out.blink.left, out.blink.right) {
        (Some(l), Some(r)) => line.push_str(&format!(",{l:.3},{r:.3}")),
        (Some(l), None) => line.push_str(&format!(",{l:.3},-")),
        (None, Some(r)) => line.push_str(&format!(",-,{r:.3}")),
        (None, None) => line.push_str(",-,-"),
    }
    line.push('\n');
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = file.write_all(line.as_bytes());
    }
}

fn dump_calibration_frame(
    base: &str,
    phase: CalibrationPhase,
    flow: &CalibrationFlow,
    out: &VisionOutput,
    eyes: Option<(heimdall_vision::EyeDiagnostics, heimdall_vision::EyeDiagnostics)>,
) {
    use std::io::Write;
    let path = format!("{base}.frames.csv");
    let exists = std::path::Path::new(&path).exists();
    let (u, v) = flow.current_target().unwrap_or((0.0, 0.0));
    let (le, re) = eyes.unwrap_or((
        heimdall_vision::EyeDiagnostics::default(),
        heimdall_vision::EyeDiagnostics::default(),
    ));
    let mut line = String::new();
    if !exists {
        line.push_str(
            "ts_ms,phase,u,v,face,quality_ok,eyes_closed,drop,low_light,overexposed,blurry,face_clipped,extreme_pose,multiple_faces,face_too_small,face_too_large,confidence,sample_conf,blink_l,blink_r,ccon_l,ccon_r,open_l,open_r,base_l,base_r,raw_l,raw_r",
        );
        for i in 0..heimdall_core::calibration::FEATURE_DIM {
            line.push_str(&format!(",f{i}"));
        }
        line.push('\n');
    }
    line.push_str(&format!(
        "{},{:?},{:.4},{:.4},{},{},{},{},{},{},{},{},{},{},{},{},{:.3},",
        out.ts_ms,
        phase,
        u,
        v,
        out.face_present,
        out.quality.is_ok(),
        out.quality.eyes_closed,
        out.drop_reason.map(|r| r.as_str()).unwrap_or("none"),
        out.quality.low_light,
        out.quality.overexposed,
        out.quality.blurry,
        out.quality.face_clipped,
        out.quality.extreme_pose,
        out.quality.multiple_faces,
        out.quality.face_too_small,
        out.quality.face_too_large,
        out.confidence,
    ));
    let blink_l = match out.blink.left {
        Some(v) => format!("{:.3}", v),
        None => "-".to_string(),
    };
    let blink_r = match out.blink.right {
        Some(v) => format!("{:.3}", v),
        None => "-".to_string(),
    };
    let diag = format!(
        "{:.4},{:.4},{:.4},{:.4},{:.4},{:.4},{:.4},{:.4}",
        le.center_contrast,
        re.center_contrast,
        le.openness,
        re.openness,
        le.baseline,
        re.baseline,
        le.raw_closure,
        re.raw_closure
    );
    if let Some(sample) = &out.sample {
        line.push_str(&format!("{:.3},{},{},{}", sample.confidence, blink_l, blink_r, diag));
        for value in sample.features.as_slice() {
            line.push_str(&format!(",{:.6}", value));
        }
    } else {
        line.truncate(line.len().saturating_sub(1));
        line.push_str(&format!(",0,{},{},{}", blink_l, blink_r, diag));
        for _ in 0..heimdall_core::calibration::FEATURE_DIM {
            line.push(',');
        }
    }
    line.push('\n');
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = file.write_all(line.as_bytes());
    }
}

#[derive(Debug, Error)]
pub enum ControllerError {
    #[error("profile store error: {0}")]
    Store(#[from] StoreError),
    #[error("no displays available")]
    NoDisplays,
}

/// Controller construction options.
#[derive(Debug, Clone)]
pub struct ControllerOptions {
    pub config: Config,
    pub paths: Paths,
    pub model_id: String,
    pub model_version: String,
    pub camera_name: String,
    pub camera_id: String,
    pub pixels_per_degree: f32,
    /// When false, a `Warn` calibration waits for explicit acceptance.
    pub accept_degraded_calibration: bool,
    /// Per-point collection window in milliseconds.
    pub calibration_collect_ms: u64,
    /// Per-point settle delay before sampling in milliseconds.
    pub calibration_settle_ms: u64,
    /// Training grid density for live calibration sessions.
    pub calibration_grid: heimdall_core::calibration::GridSpec,
}

impl ControllerOptions {
    pub fn new(config: Config, paths: Paths) -> Self {
        Self {
            config,
            paths,
            model_id: "auto".into(),
            model_version: "0".into(),
            camera_name: "camera".into(),
            camera_id: "default".into(),
            pixels_per_degree: heimdall_config::REFERENCE_PIXELS_PER_DEGREE,
            accept_degraded_calibration: false,
            calibration_collect_ms: DEFAULT_COLLECT_MS,
            calibration_settle_ms: DEFAULT_SETTLE_MS,
            calibration_grid: heimdall_core::calibration::GridSpec::default(),
        }
    }
}

/// Runtime dependencies injected into the controller.
pub struct ControllerDeps {
    pub vision: Box<dyn VisionProcessor>,
    pub pointer: Box<dyn PointerBackend>,
    pub displays: Box<dyn DisplayProvider>,
    pub foreground: Box<dyn ForegroundMonitor>,
    pub camera: Box<dyn FrameSource>,
    pub store: ProfileStore,
}

/// Observable controller events (for CLI logs, tests, and the desktop UI).
///
/// Serialized with serde's default external tagging (`{"Variant": {...}}`) so
/// nested internally-tagged events (intent/calibration/blink setup) keep their
/// own `type` field without conflicting.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ControllerEvent {
    StateChanged { state: SessionState, epoch: SessionEpoch, ts_ms: u64, reason: Option<String> },
    PointerMoved { target: PointerTarget, ts_ms: u64 },
    Click { button: ClickButton, gesture: GestureKind, x: f32, y: f32, display_id: u32, ts_ms: u64 },
    ClickSuppressed { gesture: GestureKind, reason: GuardDenial, ts_ms: u64 },
    Intent(IntentEvent),
    Calibration(CalibrationEvent),
    CalibrationCompleted { status: ValidationStatus, median_deg: f32, p90_deg: f32, ts_ms: u64 },
    BlinkSetup(BlinkSetupEvent),
    FaceLost { ts_ms: u64 },
    FaceReacquired { ts_ms: u64 },
    MouseOverride { active: bool, ts_ms: u64 },
    QualityHint { hint: String, ts_ms: u64 },
    Error { message: String, ts_ms: u64 },
    Log { message: String, ts_ms: u64 },
}

/// Orchestrates the whole gaze session.
pub struct Controller {
    options: ControllerOptions,
    fsm: ActivationFsm,
    tracker: Tracker,
    intent: IntentEngine,
    store: ProfileStore,
    vision: Box<dyn VisionProcessor>,
    pointer: Box<dyn PointerBackend>,
    foreground: Box<dyn ForegroundMonitor>,
    camera: Box<dyn FrameSource>,
    display_list: Vec<DisplayInfo>,
    active_display: DisplayInfo,
    calibration: Option<CalibrationProfile>,
    calibration_valid: bool,
    calibration_flow: Option<CalibrationFlow>,
    pending_calibration: Option<CalibrationOutcome>,
    intent_profile: Option<IntentProfile>,
    blink_setup: Option<BlinkSetup>,
    profile_fingerprint: String,
    physical_chord_mask: ModifierMask,
    foreground_changed: bool,
    last_pointer_sent: Option<(f32, f32)>,
    /// Directory to save calibration camera frames (HEIMDALL_CALIBRATION_FRAMES).
    calibration_frames_dir: Option<std::path::PathBuf>,
    /// (point index, frames captured) for the current calibration capture point.
    calibration_capture: (usize, u32),
    last_quality_hint_ms: Option<u64>,
    clicks_injected: u32,
    frames_processed: u64,
    perf: PerformanceMonitor,
    last_perf_probe_ms: u64,
}

impl Controller {
    /// Builds a controller: loads the blink profile and current calibration,
    /// validates the calibration fingerprint against the current display layout.
    pub fn new(options: ControllerOptions, deps: ControllerDeps) -> Result<Self, ControllerError> {
        let timing = options.config.activation_timing();
        let fsm = ActivationFsm::new(timing);
        let tracker = Tracker::new(options.config.tracker_config(options.pixels_per_degree));

        let mut display_list = deps.displays.displays().unwrap_or_default();
        if display_list.is_empty() {
            display_list.push(DisplayInfo {
                id: 0,
                name: "fallback-display".into(),
                rect: DisplayRect { id: 0, x: 0.0, y: 0.0, w: 1920.0, h: 1080.0 },
                scale: 1.0,
            });
        }
        let active_display = display_list[0].clone();
        let profile_fingerprint =
            compute_layout_fingerprint(&Self::fingerprint_inputs(&display_list, &options));

        let intent_profile = deps.store.load_intent().ok().flatten();
        let wink_enabled = intent_profile.as_ref().map(|p| p.wink_passed).unwrap_or(false);
        let mut intent_cfg = options.config.intent_config(options.pixels_per_degree, wink_enabled);
        if let Some(profile) = &intent_profile {
            intent_cfg.thresholds = profile.thresholds;
        }
        let intent = IntentEngine::new(intent_cfg);

        let (calibration, calibration_valid) = match deps.store.load_calibration() {
            Ok(Some(profile)) => {
                let valid = profile.layout_fingerprint == profile_fingerprint
                    && matches!(
                        profile.status,
                        heimdall_core::calibration::ProfileStatus::Valid
                            | heimdall_core::calibration::ProfileStatus::Degraded
                    );
                (Some(profile), valid)
            }
            _ => (None, false),
        };

        Ok(Self {
            options,
            fsm,
            tracker,
            intent,
            store: deps.store,
            vision: deps.vision,
            pointer: deps.pointer,
            foreground: deps.foreground,
            camera: deps.camera,
            display_list,
            active_display,
            calibration,
            calibration_valid,
            calibration_flow: None,
            pending_calibration: None,
            intent_profile,
            blink_setup: None,
            profile_fingerprint,
            physical_chord_mask: ModifierMask::empty(),
            foreground_changed: false,
            last_pointer_sent: None,
            calibration_frames_dir: None,
            calibration_capture: (usize::MAX, 0),
            last_quality_hint_ms: None,
            clicks_injected: 0,
            frames_processed: 0,
            perf: PerformanceMonitor::new(PerformanceMonitorConfig::default()),
            last_perf_probe_ms: 0,
        })
    }

    // --- accessors --------------------------------------------------------

    pub fn state(&self) -> SessionState {
        self.fsm.state()
    }

    pub fn epoch(&self) -> SessionEpoch {
        self.fsm.epoch()
    }

    pub fn fsm(&self) -> &ActivationFsm {
        &self.fsm
    }

    pub fn config(&self) -> &Config {
        &self.options.config
    }

    pub fn options(&self) -> &ControllerOptions {
        &self.options
    }

    pub fn calibration(&self) -> Option<&CalibrationProfile> {
        self.calibration.as_ref()
    }

    pub fn calibration_valid(&self) -> bool {
        self.calibration_valid
    }

    pub fn calibration_phase(&self) -> Option<CalibrationPhase> {
        self.calibration_flow.as_ref().map(|flow| flow.phase())
    }

    pub fn calibration_target(&self) -> Option<(f32, f32)> {
        self.calibration_flow.as_ref().and_then(|flow| flow.current_target())
    }

    pub fn calibration_target_px(&self) -> Option<(f32, f32)> {
        self.calibration_flow.as_ref().and_then(|flow| flow.current_target_px())
    }

    pub fn has_pending_calibration(&self) -> bool {
        self.pending_calibration.is_some()
    }

    pub fn intent_state(&self) -> IntentState {
        self.intent.state()
    }

    pub fn intent_profile(&self) -> Option<&IntentProfile> {
        self.intent_profile.as_ref()
    }

    /// Current cursor trim (recentre bias) for the active display, in logical
    /// pixels `[x, y]`, or `None` when the display is not calibrated.
    pub fn cursor_bias(&self) -> Option<[f32; 2]> {
        let profile = self.calibration.as_ref()?;
        let display_id = self.active_display.id.to_string();
        profile
            .mapping
            .displays
            .iter()
            .find(|d| d.display_id == display_id)
            .map(|d| d.bias_recentre_px)
    }

    /// Live cursor trim: nudges the active display's recentre bias by
    /// `(dx_px, dy_px)` logical pixels, applies immediately to gaze
    /// prediction, and persists the profile so the trim survives restarts.
    /// Positive `dx` moves the gaze target right, positive `dy` moves it down.
    pub fn nudge_cursor(&mut self, dx_px: f32, dy_px: f32) -> Result<[f32; 2], String> {
        self.adjust_cursor_bias(|bias| {
            bias[0] = (bias[0] + dx_px).clamp(-600.0, 600.0);
            bias[1] = (bias[1] + dy_px).clamp(-600.0, 600.0);
        })
    }

    /// Clears the cursor trim for the active display (and persists).
    pub fn reset_cursor_bias(&mut self) -> Result<[f32; 2], String> {
        self.adjust_cursor_bias(|bias| *bias = [0.0, 0.0])
    }

    fn adjust_cursor_bias(
        &mut self,
        apply: impl FnOnce(&mut [f32; 2]),
    ) -> Result<[f32; 2], String> {
        let display_id = self.active_display.id.to_string();
        let (updated, profile) = {
            let profile = self
                .calibration
                .as_mut()
                .ok_or_else(|| "no stored calibration to trim".to_string())?;
            let display = profile
                .mapping
                .displays
                .iter_mut()
                .find(|d| d.display_id == display_id)
                .ok_or_else(|| "the active display has no calibration".to_string())?;
            apply(&mut display.bias_recentre_px);
            (display.bias_recentre_px, profile.clone())
        };
        self.store
            .save_calibration(&profile)
            .map_err(|e| format!("saving cursor trim failed: {e}"))?;
        Ok(updated)
    }

    pub fn active_display(&self) -> &DisplayInfo {
        &self.active_display
    }

    pub fn displays(&self) -> &[DisplayInfo] {
        &self.display_list
    }

    pub fn profile_fingerprint(&self) -> &str {
        &self.profile_fingerprint
    }

    pub fn clicks_injected(&self) -> u32 {
        self.clicks_injected
    }

    pub fn frames_processed(&self) -> u64 {
        self.frames_processed
    }

    pub fn pointer_backend(&self) -> &dyn PointerBackend {
        self.pointer.as_ref()
    }

    pub fn store(&self) -> &ProfileStore {
        &self.store
    }

    pub fn vision_name(&self) -> String {
        self.vision.name()
    }

    /// Fetches the next captured camera frame from the active frame source,
    /// re-stamping it with the controller's current session epoch (arming and
    /// calibration transitions bump the epoch after the camera was opened).
    pub fn next_camera_frame(&mut self) -> Result<Option<Frame>, heimdall_vision::VisionError> {
        let epoch = self.fsm.epoch();
        Ok(self.camera.next_frame()?.map(|mut frame| {
            frame.epoch = epoch;
            frame
        }))
    }

    pub fn camera_description(&self) -> String {
        self.camera.description()
    }

    pub fn camera_is_open(&self) -> bool {
        self.camera.is_open()
    }

    pub fn physical_chord_mask(&self) -> ModifierMask {
        self.physical_chord_mask
    }

    fn fingerprint_inputs(
        displays: &[DisplayInfo],
        options: &ControllerOptions,
    ) -> FingerprintInputs {
        FingerprintInputs {
            displays: displays
                .iter()
                .map(|d| FingerprintDisplay {
                    id: d.id.to_string(),
                    name: d.name.clone(),
                    width: d.rect.w.round().max(1.0) as u32,
                    height: d.rect.h.round().max(1.0) as u32,
                    scale_millis: (d.scale * 1000.0).round() as u32,
                    x: d.rect.x.round() as i32,
                    y: d.rect.y.round() as i32,
                })
                .collect(),
            camera_id: options.camera_id.clone(),
            model_id: options.model_id.clone(),
            model_version: options.model_version.clone(),
            feature_version: FEATURE_VERSION,
            schema_version: PROFILE_SCHEMA_VERSION,
        }
    }

    fn chord_modifiers_physically_down(&self) -> bool {
        // Hold mode relies on the listener suppressing chord key events so the
        // OS sees a clean modifier state; toggle mode uses the physical mask.
        if self.options.config.hotkey.mode == HotkeyMode::Hold {
            return false;
        }
        let chord_mask = self.options.config.effective_chord().modifier_mask();
        self.physical_chord_mask.bits() & chord_mask.bits() != 0
    }

    // --- public input methods --------------------------------------------

    /// Feeds an activation event into the FSM and executes resulting effects.
    pub fn handle_activation(
        &mut self,
        event: ActivationEvent,
        now_ms: u64,
    ) -> Vec<ControllerEvent> {
        let mut events = Vec::new();
        self.process_fsm_event(event, now_ms, &mut events);
        events
    }

    /// Updates the physical chord-modifier mask (from the hotkey listener or sim).
    pub fn set_physical_modifiers(
        &mut self,
        mask: ModifierMask,
        now_ms: u64,
    ) -> Vec<ControllerEvent> {
        self.physical_chord_mask = mask;
        let down = self.chord_modifiers_physically_down();
        let mut events = Vec::new();
        self.process_fsm_event(ActivationEvent::ChordKeysChanged { down }, now_ms, &mut events);
        events
    }

    /// Routes a [`ChordAction`] from the chord listener.
    pub fn handle_chord_action(
        &mut self,
        action: ChordAction,
        now_ms: u64,
    ) -> Vec<ControllerEvent> {
        let mut events = Vec::new();
        match action {
            ChordAction::PhysicalModifiersChanged(mask) => {
                self.physical_chord_mask = mask;
                let down = self.chord_modifiers_physically_down();
                self.process_fsm_event(
                    ActivationEvent::ChordKeysChanged { down },
                    now_ms,
                    &mut events,
                );
            }
            ChordAction::Toggle => {
                let down = self.chord_modifiers_physically_down();
                self.process_fsm_event(
                    ActivationEvent::ArmRequested {
                        source: ArmSource::Chord,
                        chord_keys_down: down,
                    },
                    now_ms,
                    &mut events,
                );
            }
            ChordAction::HoldEngaged => {
                if self.fsm.state() == SessionState::Disarmed {
                    self.process_fsm_event(
                        ActivationEvent::ArmRequested {
                            source: ArmSource::Chord,
                            chord_keys_down: false,
                        },
                        now_ms,
                        &mut events,
                    );
                }
            }
            ChordAction::HoldReleased => {
                if self.fsm.state().is_armed() {
                    self.process_fsm_event(
                        ActivationEvent::DisarmRequested { reason: DisarmReason::HoldReleased },
                        now_ms,
                        &mut events,
                    );
                }
            }
            ChordAction::CancelKey => {
                if self.fsm.state().is_armed() {
                    self.process_fsm_event(
                        ActivationEvent::DisarmRequested { reason: DisarmReason::CancelKey },
                        now_ms,
                        &mut events,
                    );
                }
            }
        }
        events
    }

    /// Polls timers and the foreground monitor; advances the activation FSM.
    pub fn tick(&mut self, now_ms: u64) -> Vec<ControllerEvent> {
        let mut events = Vec::new();
        if self.fsm.state().is_armed() && self.foreground.poll_foreground_changed() {
            self.foreground_changed = true;
        }
        let transition = self.fsm.advance(now_ms);
        self.apply_transition(transition, now_ms, &mut events);
        events
    }

    /// Marks a foreground change for the next intent tick (tests/tray hooks).
    pub fn set_foreground_changed(&mut self) {
        self.foreground_changed = true;
    }

    /// Handles physical mouse movement during tracking (mouse preemption).
    pub fn on_physical_mouse_moved(&mut self, moved_px: f32, now_ms: u64) -> Vec<ControllerEvent> {
        let mut events = Vec::new();
        if self.fsm.state() != SessionState::Tracking {
            return events;
        }
        match self.tracker.on_physical_mouse_activity(now_ms, moved_px) {
            MousePreemption::Ignore => {}
            MousePreemption::Suspend => {
                events.push(ControllerEvent::MouseOverride { active: true, ts_ms: now_ms });
            }
            MousePreemption::Disarm => {
                events.push(ControllerEvent::MouseOverride { active: true, ts_ms: now_ms });
                self.process_fsm_event(
                    ActivationEvent::DisarmRequested { reason: DisarmReason::MouseOverride },
                    now_ms,
                    &mut events,
                );
            }
        }
        events
    }

    /// Feeds one captured frame through vision, tracker, intent, and injection,
    /// recording per-frame processing time for the adaptive degradation ladder.
    pub fn process_frame(&mut self, frame: Frame) -> Vec<ControllerEvent> {
        let now_ms = frame.ts_ms;
        let started = Instant::now();
        let mut events = self.process_frame_inner(frame);
        let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
        if let Some(change) = self.perf.record(now_ms, elapsed_ms as f32) {
            events.push(ControllerEvent::Log {
                message: format!(
                    "Performance level {} -> {} (avg {:.1} ms/frame)",
                    change.from.as_u8(),
                    change.to.as_u8(),
                    change.avg_frame_ms
                ),
                ts_ms: now_ms,
            });
        }
        events
    }

    fn process_frame_inner(&mut self, frame: Frame) -> Vec<ControllerEvent> {
        let mut events = Vec::new();
        let now_ms = frame.ts_ms;
        self.frames_processed = self.frames_processed.saturating_add(1);

        let current_state = self.fsm.state();
        if !matches!(
            current_state,
            SessionState::Arming
                | SessionState::Calibrating
                | SessionState::Tracking
                | SessionState::Paused
        ) {
            return events;
        }
        if frame.epoch != self.fsm.epoch() {
            return events;
        }
        if current_state == SessionState::Tracking {
            // Adaptive degradation: stride frames according to the current level;
            // at `Paused` only occasional probe frames are processed so the
            // monitor can recover if load drops.
            let skip = match self.perf.level() {
                DegradationLevel::Full
                | DegradationLevel::FaceDetectSkip
                | DegradationLevel::LightweightModel => false,
                DegradationLevel::LowFps20 => frame.index % 3 == 2,
                DegradationLevel::LowFps15 => frame.index % 2 == 1,
                DegradationLevel::Paused => {
                    if now_ms.saturating_sub(self.last_perf_probe_ms) < 250 {
                        true
                    } else {
                        self.last_perf_probe_ms = now_ms;
                        false
                    }
                }
            };
            if skip {
                return events;
            }
        }

        self.vision.set_calibration_mode(self.fsm.state() == SessionState::Calibrating);
        let out = match self.vision.process(&frame) {
            Ok(out) => out,
            Err(err) => {
                self.process_fsm_event(
                    ActivationEvent::CameraFailed { message: format!("vision error: {err}") },
                    now_ms,
                    &mut events,
                );
                return events;
            }
        };
        if out.epoch != self.fsm.epoch() {
            return events;
        }
        if current_state == SessionState::Calibrating {
            self.capture_calibration_frame(&frame, &out);
        }

        match self.fsm.state() {
            SessionState::Arming => {
                if out.face_present {
                    self.process_fsm_event(
                        ActivationEvent::FaceLocked { calibration_valid: self.calibration_valid },
                        now_ms,
                        &mut events,
                    );
                }
                return events;
            }
            SessionState::Calibrating => {
                self.calibration_flow_update(&out, now_ms, &mut events);
                return events;
            }
            _ => {}
        }

        if self.fsm.state() == SessionState::Paused {
            if out.face_present {
                self.process_fsm_event(ActivationEvent::FaceReacquired, now_ms, &mut events);
                events.push(ControllerEvent::FaceReacquired { ts_ms: now_ms });
                self.tracker.reset();
                self.intent.reset();
            } else {
                return events;
            }
        }
        if self.fsm.state() == SessionState::Tracking && !out.face_present {
            self.process_fsm_event(ActivationEvent::FaceLost, now_ms, &mut events);
            events.push(ControllerEvent::FaceLost { ts_ms: now_ms });
            return events;
        }
        if self.fsm.state() != SessionState::Tracking {
            return events;
        }
        let epoch = self.fsm.epoch();
        if out.epoch != epoch {
            return events;
        }

        if let Some(hint) = out.quality.hint() {
            let due = self
                .last_quality_hint_ms
                .map(|last| now_ms.saturating_sub(last) >= 1000)
                .unwrap_or(true);
            if due {
                self.last_quality_hint_ms = Some(now_ms);
                events.push(ControllerEvent::QualityHint { hint: hint.to_string(), ts_ms: now_ms });
            }
        }

        let eyes_open = !out.quality.eyes_closed;
        let predicted = if eyes_open {
            out.sample.as_ref().and_then(|sample| self.predict_screen(&sample.features))
        } else {
            None
        };
        let tracker_sample = TrackerSample {
            epoch,
            ts_ms: now_ms,
            display: self.active_display.rect,
            position: predicted,
            confidence: out.sample.as_ref().map(|s| s.confidence).unwrap_or(0.0),
            eyes_open,
            quality_ok: out.quality.is_ok(),
        };
        let target = self.tracker.update(&tracker_sample);

        dump_tracking_frame(
            &out,
            &self.calibration,
            &self.active_display,
            predicted,
            target.as_ref(),
            self.last_pointer_sent,
            self.vision.eye_diagnostics(),
        );

        if let Some(target) = &target {
            if target.epoch == epoch {
                let changed = self
                    .last_pointer_sent
                    .map(|(x, y)| (x - target.x).abs() > 0.5 || (y - target.y).abs() > 0.5)
                    .unwrap_or(true);
                if changed {
                    if let Err(err) = self.pointer.move_pointer(target.x, target.y) {
                        self.process_fsm_event(
                            ActivationEvent::InjectorFailed {
                                message: format!("pointer move failed: {err}"),
                            },
                            now_ms,
                            &mut events,
                        );
                        return events;
                    }
                    self.last_pointer_sent = Some((target.x, target.y));
                    events.push(ControllerEvent::PointerMoved {
                        target: target.clone(),
                        ts_ms: now_ms,
                    });
                }
            }
        }

        let guards = IntentGuards {
            session_tracking: self.fsm.state() == SessionState::Tracking,
            chord_modifiers_up: !self.chord_modifiers_physically_down(),
            arm_grace_elapsed: self.fsm.arm_grace_elapsed(now_ms),
            foreground_changed: self.foreground_changed,
        };
        let tick = IntentTick {
            epoch,
            ts_ms: now_ms,
            pointer: target,
            left_score: out.blink.left,
            right_score: out.blink.right,
            blink_observed: out.face_present && out.blink.observed(),
            guards,
        };
        let intent_events = self.intent.update(tick);
        self.foreground_changed = false;

        for intent_event in intent_events {
            match intent_event {
                IntentEvent::ClickIntent {
                    epoch: click_epoch,
                    button,
                    gesture,
                    target: click_target,
                    ts_ms,
                } => {
                    let permit = self.fsm.injection_permit(
                        now_ms,
                        click_epoch,
                        self.chord_modifiers_physically_down(),
                    );
                    if permit.allowed()
                        && self.fsm.state() == SessionState::Tracking
                        && self.fsm.epoch() == click_epoch
                    {
                        if let Err(err) = self.pointer.move_pointer(click_target.x, click_target.y)
                        {
                            self.process_fsm_event(
                                ActivationEvent::InjectorFailed {
                                    message: format!("click move failed: {err}"),
                                },
                                now_ms,
                                &mut events,
                            );
                            return events;
                        }
                        match self.pointer.click(button) {
                            Ok(()) => {
                                self.last_pointer_sent = Some((click_target.x, click_target.y));
                                self.clicks_injected = self.clicks_injected.saturating_add(1);
                                events.push(ControllerEvent::Click {
                                    button,
                                    gesture,
                                    x: click_target.x,
                                    y: click_target.y,
                                    display_id: click_target.display_id,
                                    ts_ms,
                                });
                            }
                            Err(err) => {
                                self.process_fsm_event(
                                    ActivationEvent::InjectorFailed {
                                        message: format!("click injection failed: {err}"),
                                    },
                                    now_ms,
                                    &mut events,
                                );
                                return events;
                            }
                        }
                    } else {
                        let reason = match permit.denial() {
                            Some(heimdall_core::session::PermitDenial::NotTracking) => {
                                GuardDenial::NotTracking
                            }
                            Some(heimdall_core::session::PermitDenial::EpochMismatch) => {
                                GuardDenial::NotTracking
                            }
                            Some(heimdall_core::session::PermitDenial::GracePeriod) => {
                                GuardDenial::ArmGrace
                            }
                            Some(heimdall_core::session::PermitDenial::ChordModifiersDown) => {
                                GuardDenial::ChordModifiersDown
                            }
                            None => GuardDenial::NotTracking,
                        };
                        events.push(ControllerEvent::ClickSuppressed { gesture, reason, ts_ms });
                    }
                }
                IntentEvent::ClickSuppressed { gesture, reason, ts_ms, .. } => {
                    events.push(ControllerEvent::ClickSuppressed { gesture, reason, ts_ms });
                }
                IntentEvent::PointerFreeze { frozen, .. } => {
                    if frozen {
                        self.tracker.on_blink_start();
                    } else {
                        self.tracker.on_blink_end(now_ms);
                    }
                    events.push(ControllerEvent::Intent(intent_event));
                }
                other => events.push(ControllerEvent::Intent(other)),
            }
        }

        events
    }

    /// Accepts or rejects a pending degraded (Warn) calibration.
    pub fn accept_pending_calibration(
        &mut self,
        accept: bool,
        now_ms: u64,
    ) -> Vec<ControllerEvent> {
        let mut events = Vec::new();
        let Some(outcome) = self.pending_calibration.take() else {
            return events;
        };
        if accept {
            if let Err(err) = self.store.save_calibration(&outcome.profile) {
                events.push(ControllerEvent::Error {
                    message: format!("failed to save calibration: {err}"),
                    ts_ms: now_ms,
                });
                self.process_fsm_event(ActivationEvent::CalibrationAborted, now_ms, &mut events);
                return events;
            }
            self.calibration = Some(outcome.profile.clone());
            self.calibration_valid = true;
            events.push(ControllerEvent::CalibrationCompleted {
                status: outcome.validation.status,
                median_deg: outcome.validation.median_deg,
                p90_deg: outcome.validation.p90_deg,
                ts_ms: now_ms,
            });
            self.process_fsm_event(
                ActivationEvent::CalibrationCompleted { accepted: true },
                now_ms,
                &mut events,
            );
        } else {
            self.process_fsm_event(ActivationEvent::CalibrationAborted, now_ms, &mut events);
        }
        events
    }

    // --- blink setup -------------------------------------------------------

    pub fn start_blink_setup(
        &mut self,
        ts_ms: u64,
        params: BlinkSetupParams,
    ) -> Vec<ControllerEvent> {
        let mut setup = BlinkSetup::new(params);
        let events = setup.start(ts_ms);
        self.blink_setup = Some(setup);
        events.into_iter().map(ControllerEvent::BlinkSetup).collect()
    }

    pub fn abort_blink_setup(&mut self) {
        if let Some(setup) = self.blink_setup.as_mut() {
            setup.abort();
        }
        self.blink_setup = None;
    }

    pub fn blink_setup_phase(&self) -> Option<crate::blink_setup::BlinkSetupPhase> {
        self.blink_setup.as_ref().map(|s| s.phase())
    }

    pub fn update_blink_setup(
        &mut self,
        ts_ms: u64,
        left_score: Option<f32>,
        right_score: Option<f32>,
        observed: bool,
    ) -> Vec<ControllerEvent> {
        let Some(mut setup) = self.blink_setup.take() else {
            return Vec::new();
        };
        let setup_events = setup.update(ts_ms, left_score, right_score, observed);
        let mut events: Vec<ControllerEvent> =
            setup_events.into_iter().map(ControllerEvent::BlinkSetup).collect();
        if setup.is_done() {
            if let Some(result) = setup.result().cloned() {
                if setup.failure().is_none() {
                    let _ = self.store.save_intent(&result);
                    self.intent_profile = Some(result);
                    self.refresh_intent_config();
                    events.push(ControllerEvent::Log {
                        message: "Blink profile saved".into(),
                        ts_ms,
                    });
                }
            }
        } else {
            self.blink_setup = Some(setup);
        }
        events
    }

    fn refresh_intent_config(&mut self) {
        let wink_enabled = self.intent_profile.as_ref().map(|p| p.wink_passed).unwrap_or(false);
        let mut cfg =
            self.options.config.intent_config(self.options.pixels_per_degree, wink_enabled);
        if let Some(profile) = &self.intent_profile {
            cfg.thresholds = profile.thresholds;
        }
        self.intent.set_config(cfg);
    }

    // --- internals ---------------------------------------------------------

    fn predict_screen(
        &self,
        features: &heimdall_core::calibration::FeatureVector,
    ) -> Option<Point> {
        let profile = self.calibration.as_ref()?;
        let display = &self.active_display;
        let display_id = display.id.to_string();
        let (u, v) = profile.predict_uv(&display_id, features)?;
        let cu = u.clamp(0.0, 1.0);
        let cv = v.clamp(0.0, 1.0);
        Some(display.rect.clamp(Point::new(
            display.rect.x + cu * display.rect.w,
            display.rect.y + cv * display.rect.h,
        )))
    }

    fn process_fsm_event(
        &mut self,
        event: ActivationEvent,
        now_ms: u64,
        out: &mut Vec<ControllerEvent>,
    ) {
        let transition = self.fsm.handle(event, now_ms);
        self.apply_transition(transition, now_ms, out);
    }

    fn apply_transition(
        &mut self,
        transition: Transition,
        now_ms: u64,
        out: &mut Vec<ControllerEvent>,
    ) {
        let mut post_event: Option<ActivationEvent> = None;

        for effect in transition.effects.clone() {
            match effect {
                ActivationEffect::OpenCamera => {
                    if let Err(err) = self.camera.open(transition.epoch) {
                        post_event =
                            Some(ActivationEvent::CameraFailed { message: err.to_string() });
                    }
                }
                ActivationEffect::StartInference => {}
                ActivationEffect::StopInference => {}
                ActivationEffect::CloseCamera => {
                    self.camera.close();
                    post_event = Some(ActivationEvent::CameraClosed);
                }
                ActivationEffect::ShowCalibration => {
                    self.start_calibration_flow();
                }
                ActivationEffect::HideCalibration => {
                    self.calibration_flow = None;
                    self.pending_calibration = None;
                }
                ActivationEffect::EnterTracking => {
                    self.tracker.reset();
                    self.intent.reset();
                    self.last_pointer_sent = None;
                    self.last_quality_hint_ms = None;
                    self.foreground_changed = false;
                }
                ActivationEffect::PausePointer => {}
                ActivationEffect::ResumePointer => {}
                ActivationEffect::CancelIntents => {
                    self.intent.reset();
                    self.calibration_flow = None;
                }
                ActivationEffect::EnsureInjectorIdle => {}
                ActivationEffect::HideOverlay => {}
                ActivationEffect::EmitState { state, epoch } => {
                    out.push(ControllerEvent::StateChanged {
                        state,
                        epoch,
                        ts_ms: now_ms,
                        reason: transition.disarm_reason.map(|r| format!("{r:?}")),
                    });
                    if state == SessionState::Disarmed {
                        self.last_pointer_sent = None;
                        self.foreground_changed = false;
                        self.calibration_flow = None;
                        self.pending_calibration = None;
                    }
                }
                ActivationEffect::NotifyError(message) => {
                    out.push(ControllerEvent::Error { message, ts_ms: now_ms });
                }
            }
        }

        if let Some(event) = post_event {
            self.process_fsm_event(event, now_ms, out);
        } else if self.fsm.state() == SessionState::Fault {
            // Fault is transient: close camera and return to Disarmed.
            self.process_fsm_event(ActivationEvent::FaultResolved, now_ms, out);
        }
    }

    /// Saves a camera frame during a calibration collect window when
    /// `HEIMDALL_CALIBRATION_FRAMES` is set (up to 8 frames per point,
    /// every 3rd frame), tagged with the point they calibrate.
    fn capture_calibration_frame(&mut self, frame: &heimdall_vision::Frame, out: &VisionOutput) {
        let Some(dir) = self.calibration_frames_dir.clone() else {
            return;
        };
        let Some((phase, point)) =
            self.calibration_flow.as_ref().and_then(|flow| flow.capture_hint(out.ts_ms))
        else {
            self.calibration_capture = (usize::MAX, 0);
            return;
        };
        if self.calibration_capture.0 != point {
            self.calibration_capture = (point, 0);
        }
        if self.calibration_capture.1 >= 8 || out.frame_index % 3 != 0 {
            return;
        }
        self.calibration_capture.1 += 1;
        let prefix = match phase {
            CalibrationPhase::Training => "point",
            CalibrationPhase::Validating => "val",
            _ => "other",
        };
        let name = format!("{prefix}-{point:02}-f{frame_index}.bmp", frame_index = out.frame_index);
        let bmp =
            crate::bmp::encode_bmp_rgb(&frame.rgb, frame.width as usize, frame.height as usize);
        let _ = std::fs::write(dir.join(name), bmp);
    }

    fn start_calibration_flow(&mut self) {
        let display = self.active_display.clone();
        let mut params = CalibrationParams::new(
            display.id.to_string(),
            display.rect,
            display.scale,
            self.options.pixels_per_degree,
            heimdall_core::calibration::ModelRef {
                id: self.options.model_id.clone(),
                version: self.options.model_version.clone(),
            },
            heimdall_core::calibration::CameraRef {
                name: self.options.camera_name.clone(),
                id: self.options.camera_id.clone(),
            },
            self.profile_fingerprint.clone(),
        );
        params.collect_ms = self.options.calibration_collect_ms;
        params.settle_ms = self.options.calibration_settle_ms;
        params.grid = self.options.calibration_grid;
        self.pending_calibration = None;
        self.calibration_frames_dir = std::env::var("HEIMDALL_CALIBRATION_FRAMES")
            .ok()
            .map(std::path::PathBuf::from)
            .filter(|dir| {
                let _ = std::fs::create_dir_all(dir);
                dir.is_dir()
            });
        self.calibration_capture = (usize::MAX, 0);
        self.calibration_flow = Some(CalibrationFlow::new(params));
    }

    fn calibration_flow_update(
        &mut self,
        out: &VisionOutput,
        now_ms: u64,
        events: &mut Vec<ControllerEvent>,
    ) {
        let Some(mut flow) = self.calibration_flow.take() else {
            return;
        };
        if let Ok(base) = std::env::var("HEIMDALL_CALIBRATION_DUMP") {
            let phase = flow.phase();
            if matches!(phase, CalibrationPhase::Training | CalibrationPhase::Validating) {
                let eyes = self.vision.eye_diagnostics();
                dump_calibration_frame(&base, phase, &flow, out, eyes);
            }
        }
        let flow_events = flow.update(out);
        for event in flow_events {
            events.push(ControllerEvent::Calibration(event));
        }

        if flow.failure().is_some() {
            self.process_fsm_event(ActivationEvent::CalibrationAborted, now_ms, events);
            return;
        }

        if let Some(outcome) = flow.outcome_cloned() {
            let status = outcome.validation.status;
            let accept_now = matches!(status, ValidationStatus::Pass)
                || (matches!(status, ValidationStatus::Warn)
                    && self.options.accept_degraded_calibration);
            if accept_now {
                if let Err(err) = self.store.save_calibration(&outcome.profile) {
                    events.push(ControllerEvent::Error {
                        message: format!("failed to save calibration: {err}"),
                        ts_ms: now_ms,
                    });
                    self.process_fsm_event(ActivationEvent::CalibrationAborted, now_ms, events);
                    return;
                }
                self.calibration = Some(outcome.profile.clone());
                self.calibration_valid = true;
                events.push(ControllerEvent::CalibrationCompleted {
                    status,
                    median_deg: outcome.validation.median_deg,
                    p90_deg: outcome.validation.p90_deg,
                    ts_ms: now_ms,
                });
                self.process_fsm_event(
                    ActivationEvent::CalibrationCompleted { accepted: true },
                    now_ms,
                    events,
                );
            } else if matches!(status, ValidationStatus::Warn) {
                if self.pending_calibration.is_none() {
                    events.push(ControllerEvent::CalibrationCompleted {
                        status,
                        median_deg: outcome.validation.median_deg,
                        p90_deg: outcome.validation.p90_deg,
                        ts_ms: now_ms,
                    });
                    events.push(ControllerEvent::Log {
                        message: "Calibration degraded (Warn) - awaiting confirmation".into(),
                        ts_ms: now_ms,
                    });
                }
                self.pending_calibration = Some(outcome);
            } else {
                self.process_fsm_event(ActivationEvent::CalibrationAborted, now_ms, events);
            }
            return;
        }

        if !flow.is_finished() {
            self.calibration_flow = Some(flow);
        }
    }

    /// Applies a new configuration at runtime (timers, tracker, intent; profiles kept).
    /// If the activation hotkey changed while armed, the session is disarmed first.
    pub fn apply_config(&mut self, config: Config, now_ms: u64) -> Vec<ControllerEvent> {
        let mut events = Vec::new();
        let hotkey_changed = self.options.config.hotkey.chord != config.hotkey.chord
            || self.options.config.hotkey.secondary_chord != config.hotkey.secondary_chord
            || self.options.config.hotkey.mode != config.hotkey.mode;
        if hotkey_changed && self.fsm.state().is_armed() {
            self.process_fsm_event(
                ActivationEvent::DisarmRequested { reason: DisarmReason::ConfigChanged },
                now_ms,
                &mut events,
            );
        }
        self.fsm.set_timing(config.activation_timing());
        self.tracker.update_config(config.tracker_config(self.options.pixels_per_degree));
        self.options.config = config;
        self.refresh_intent_config();
        events
    }

    // --- lifecycle notifications ------------------------------------------

    /// OS session locked (auto-disarms when armed).
    pub fn notify_session_locked(&mut self, now_ms: u64) -> Vec<ControllerEvent> {
        self.handle_activation(ActivationEvent::SessionLocked, now_ms)
    }

    /// System suspending / sleeping.
    pub fn notify_suspended(&mut self, now_ms: u64) -> Vec<ControllerEvent> {
        self.handle_activation(ActivationEvent::Suspended, now_ms)
    }

    /// Display layout or scale changed.
    pub fn notify_display_changed(&mut self, now_ms: u64) -> Vec<ControllerEvent> {
        self.handle_activation(ActivationEvent::DisplayChanged, now_ms)
    }

    /// OS permission (hotkey/input) was revoked.
    pub fn notify_permission_revoked(&mut self, now_ms: u64) -> Vec<ControllerEvent> {
        self.handle_activation(ActivationEvent::PermissionRevoked, now_ms)
    }

    /// Camera was unplugged / capture device vanished.
    pub fn notify_camera_unplugged(&mut self, now_ms: u64) -> Vec<ControllerEvent> {
        self.handle_activation(ActivationEvent::CameraUnplugged, now_ms)
    }

    /// Runtime performance snapshot (degradation ladder + rolling frame time).
    pub fn performance_snapshot(&self) -> PerformanceSnapshot {
        self.perf.snapshot()
    }

    /// Current adaptive degradation level.
    pub fn performance_level(&self) -> DegradationLevel {
        self.perf.level()
    }

    /// Reloads calibration and blink profiles from the store and re-validates
    /// the layout fingerprint. Call after deleting/rolling back profiles.
    pub fn reload_profiles(&mut self) {
        self.calibration = match self.store.load_calibration() {
            Ok(Some(profile)) => Some(profile),
            _ => None,
        };
        self.calibration_valid = self
            .calibration
            .as_ref()
            .map(|profile| {
                profile.layout_fingerprint == self.profile_fingerprint
                    && matches!(
                        profile.status,
                        heimdall_core::calibration::ProfileStatus::Valid
                            | heimdall_core::calibration::ProfileStatus::Degraded
                    )
            })
            .unwrap_or(false);
        self.intent_profile = self.store.load_intent().ok().flatten();
        self.pending_calibration = None;
        self.calibration_flow = None;
        self.refresh_intent_config();
    }
}
