//! Deterministic end-to-end simulation runner: drives the real Controller,
//! calibration flow, tracker, intent engine, and profile store with a scripted
//! vision provider and a recording pointer backend. No hardware is required.

use crate::controller::{Controller, ControllerDeps, ControllerEvent, ControllerOptions};
use crate::profile_store::ProfileStore;
use heimdall_config::{Config, Paths};
use heimdall_core::calibration::FeatureVector;
use heimdall_core::chord_detector::ChordAction;
use heimdall_core::intent::IntentEvent;
use heimdall_core::session::SessionState;
use heimdall_platform::mock::{
    NullForegroundMonitor, PointerAction, RecordingPointerBackend, SingleDisplayProvider,
};
use heimdall_vision::scripted::{ScriptedSample, ScriptedVisionProcessor, VisionStateHandle};
use heimdall_vision::{
    assemble_features, EyeClosureSignal, FaceBox, Frame, FrameQuality, GazeSample, GazeVector,
    HeadPose, IrisOffsets, NoopFrameSource, SampleDropReason,
};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::time::Instant;

/// Options for [`run_simulation`].
#[derive(Debug, Clone)]
pub struct SimOptions {
    pub fps: u32,
    pub seed: u64,
    pub accept_degraded_calibration: bool,
    pub data_dir: Option<PathBuf>,
    pub verbose: bool,
    pub keep_data: bool,
}

impl Default for SimOptions {
    fn default() -> Self {
        Self {
            fps: 30,
            seed: 1,
            accept_degraded_calibration: true,
            data_dir: None,
            verbose: false,
            keep_data: false,
        }
    }
}

/// Summary of one simulated click.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SimClick {
    pub ts_ms: u64,
    pub button: String,
    pub gesture: String,
    pub x: f32,
    pub y: f32,
}

/// Summary of one state transition.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SimStateChange {
    pub ts_ms: u64,
    pub state: String,
    pub epoch: u64,
    pub reason: Option<String>,
}

/// Calibration outcome captured from the simulation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SimCalibration {
    pub status: String,
    pub median_deg: f32,
    pub p90_deg: f32,
}

/// End-to-end simulation report.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SimReport {
    pub final_state: String,
    pub frames_processed: u64,
    pub simulated_ms: u64,
    pub elapsed_real_ms: u128,
    pub calibration: Option<SimCalibration>,
    pub clicks: Vec<SimClick>,
    pub clicks_injected: u32,
    pub pointer_actions: usize,
    pub pointer_moves: usize,
    pub clicks_recorded: usize,
    pub suppressed_clicks: usize,
    pub ignored_blinks: usize,
    pub errors: Vec<String>,
    pub states: Vec<SimStateChange>,
    pub pointer_log: Vec<PointerAction>,
    pub event_count: usize,
}

/// Encodes a synthetic gaze target `(u, v)` into the 19-dim feature vector.
/// Both calibration and the tracking script use this same encoder so the
/// calibrated mapping recovers target coordinates.
pub fn encode_features(u: f32, v: f32) -> FeatureVector {
    let yaw = (u - 0.5) * 40.0;
    let pitch = (v - 0.5) * 30.0;
    let yaw_rad = yaw.to_radians();
    let pitch_rad = pitch.to_radians();
    let face = FaceBox::new(0.5 + (u - 0.5) * 0.1 - 0.15, 0.5 + (v - 0.5) * 0.1 - 0.18, 0.3, 0.36);
    let gaze = GazeVector {
        yaw_deg: yaw,
        pitch_deg: pitch,
        x: yaw_rad.sin() * pitch_rad.cos(),
        y: pitch_rad.sin(),
        confidence: 0.95,
        entropy: 0.1,
    };
    let pose = HeadPose { yaw_deg: (u - 0.5) * 4.0, pitch_deg: (v - 0.5) * 3.0, roll_deg: 0.0 };
    let iris = IrisOffsets {
        left: [(u - 0.5) * 0.8, (v - 0.5) * 0.8],
        right: [(u - 0.5) * 0.8, (v - 0.5) * 0.8],
    };
    assemble_features(&face, &gaze, &pose, &iris, 0.35, 1.2)
}

fn gaze_sample(epoch: heimdall_core::session::SessionEpoch, u: f32, v: f32) -> ScriptedSample {
    let sample = GazeSample {
        epoch,
        frame_index: 0,
        ts_ms: 0,
        features: encode_features(u, v),
        confidence: 0.95,
    };
    ScriptedSample::with_sample(sample, EyeClosureSignal::both(0.0))
}

fn closed_sample(left: f32, right: f32) -> ScriptedSample {
    let mut quality = FrameQuality::ok();
    quality.eyes_closed = true;
    ScriptedSample {
        face_present: true,
        sample: None,
        blink: EyeClosureSignal { left: Some(left), right: Some(right) },
        quality,
        drop_reason: Some(SampleDropReason::EyesClosed),
        confidence: 0.5,
    }
}

fn pump_frame(
    controller: &mut Controller,
    handle: &VisionStateHandle,
    sample: ScriptedSample,
    ts_ms: u64,
    frame_index: u64,
) -> Vec<ControllerEvent> {
    handle.set(sample);
    let epoch = controller.epoch();
    let rect = controller.active_display().rect;
    let frame = Frame::empty(
        epoch,
        frame_index,
        ts_ms,
        rect.w.round().max(1.0) as u32,
        rect.h.round().max(1.0) as u32,
    );
    let mut events = controller.tick(ts_ms);
    events.extend(controller.process_frame(frame));
    events
}

fn within(elapsed: u64, at_ms: u64, duration_ms: u64) -> bool {
    elapsed >= at_ms && elapsed < at_ms.saturating_add(duration_ms)
}

fn script_gaze_uv(elapsed: u64) -> (f32, f32) {
    const SCRIPT: [(u64, f32, f32); 5] = [
        (0, 0.25, 0.25),
        (2_500, 0.75, 0.75),
        (4_200, 0.50, 0.30),
        (6_200, 0.40, 0.60),
        (8_600, 0.60, 0.35),
    ];
    let mut current = (SCRIPT[0].1, SCRIPT[0].2);
    for (at_ms, u, v) in SCRIPT {
        if elapsed >= at_ms {
            current = (u, v);
        } else {
            break;
        }
    }
    current
}

/// Runs the deterministic end-to-end simulated session.
pub fn run_simulation(options: SimOptions) -> Result<SimReport, anyhow::Error> {
    let real_start = Instant::now();
    let (paths, temp_dir) = match &options.data_dir {
        Some(dir) => (Paths::from_root(dir.clone()), false),
        None => {
            let dir = std::env::temp_dir().join(format!(
                "heimdall-sim-{}-{}",
                std::process::id(),
                options.seed
            ));
            let _ = std::fs::remove_dir_all(&dir);
            (Paths::from_root(dir), true)
        }
    };
    paths.ensure_dirs()?;
    let store = ProfileStore::new(paths.clone());
    let _ = store.delete_calibration();
    let _ = store.delete_intent();

    let mut controller_options = ControllerOptions::new(Config::default(), paths.clone());
    controller_options.model_id = "synthetic".into();
    controller_options.model_version = "0".into();
    controller_options.camera_name = "synthetic".into();
    controller_options.camera_id = "synthetic".into();
    controller_options.accept_degraded_calibration = options.accept_degraded_calibration;

    let (vision, vision_handle) =
        ScriptedVisionProcessor::new("scripted-sim", ScriptedSample::no_face());
    let pointer = RecordingPointerBackend::new();
    let pointer_handle = pointer.clone();
    let deps = ControllerDeps {
        vision: Box::new(vision),
        pointer: Box::new(pointer),
        displays: Box::new(SingleDisplayProvider::default()),
        foreground: Box::new(NullForegroundMonitor),
        camera: Box::new(NoopFrameSource::new()),
        store,
    };
    let mut controller = Controller::new(controller_options, deps)?;

    let interval_ms = (1000.0 / options.fps.max(1) as f32).round().max(1.0) as u64;
    let mut ts: u64 = 1_000;
    let mut frame_index: u64 = 0;
    let mut events: Vec<ControllerEvent> = Vec::new();
    let mut verbose_events: Vec<String> = Vec::new();

    // Arm the session through the chord action path.
    let arm_events = controller.handle_chord_action(ChordAction::Toggle, ts);
    record_events(&mut events, &mut verbose_events, arm_events, options.verbose);

    // Arm -> calibration -> tracking (no profile stored).
    let mut guard_frames = 0u64;
    while !matches!(controller.state(), SessionState::Tracking | SessionState::Disarmed)
        && guard_frames < 5_000
    {
        let state = controller.state();
        let sample = match state {
            SessionState::Arming => ScriptedSample::face_only(),
            SessionState::Calibrating => {
                if let Some((u, v)) = controller.calibration_target() {
                    gaze_sample(controller.epoch(), u, v)
                } else {
                    ScriptedSample::face_only()
                }
            }
            _ => ScriptedSample::no_face(),
        };
        ts += interval_ms;
        frame_index += 1;
        guard_frames += 1;
        let ev = pump_frame(&mut controller, &vision_handle, sample, ts, frame_index);
        record_events(&mut events, &mut verbose_events, ev, options.verbose);
    }

    // Tracking script (~10.85 s): dwell clicks, long-blink click, prolonged
    // closure (ignored), wink (ignored with right-click off), face-loss pause.
    if controller.state() == SessionState::Tracking {
        let tracking_start = ts;
        let script_len = 10_850u64;
        loop {
            ts += interval_ms;
            frame_index += 1;
            let elapsed = ts.saturating_sub(tracking_start);
            if elapsed >= script_len {
                break;
            }
            let sample = if within(elapsed, 9_000, 400) {
                ScriptedSample::no_face()
            } else if within(elapsed, 1_800, 120)
                || within(elapsed, 4_700, 650)
                || within(elapsed, 6_500, 1_300)
            {
                closed_sample(1.0, 1.0)
            } else if within(elapsed, 8_000, 420) {
                closed_sample(1.0, 0.0)
            } else {
                let (u, v) = script_gaze_uv(elapsed);
                gaze_sample(controller.epoch(), u, v)
            };
            let ev = pump_frame(&mut controller, &vision_handle, sample, ts, frame_index);
            record_events(&mut events, &mut verbose_events, ev, options.verbose);
            if controller.state() == SessionState::Disarmed {
                break;
            }
        }
    }

    // Disarm via the cancel key (Esc).
    if controller.state() != SessionState::Disarmed {
        ts += interval_ms;
        let disarm_events = controller.handle_chord_action(ChordAction::CancelKey, ts);
        record_events(&mut events, &mut verbose_events, disarm_events, options.verbose);
    }

    let pointer_log = pointer_handle.actions();
    let pointer_moves =
        pointer_log.iter().filter(|a| matches!(a, PointerAction::Move { .. })).count();
    let clicks_recorded =
        pointer_log.iter().filter(|a| matches!(a, PointerAction::Click { .. })).count();

    let mut states = Vec::new();
    let mut clicks = Vec::new();
    let mut suppressed_clicks = 0usize;
    let mut ignored_blinks = 0usize;
    let mut errors = Vec::new();
    let mut calibration = None;

    for event in &events {
        match event {
            ControllerEvent::StateChanged { state, epoch, ts_ms, reason } => {
                states.push(SimStateChange {
                    ts_ms: *ts_ms,
                    state: format!("{state:?}"),
                    epoch: epoch.0,
                    reason: reason.clone(),
                });
            }
            ControllerEvent::Click { button, gesture, x, y, ts_ms, .. } => {
                clicks.push(SimClick {
                    ts_ms: *ts_ms,
                    button: format!("{button:?}"),
                    gesture: format!("{gesture:?}"),
                    x: *x,
                    y: *y,
                });
            }
            ControllerEvent::ClickSuppressed { .. } => suppressed_clicks += 1,
            ControllerEvent::Intent(IntentEvent::BlinkIgnored { .. }) => ignored_blinks += 1,
            ControllerEvent::CalibrationCompleted { status, median_deg, p90_deg, .. } => {
                calibration = Some(SimCalibration {
                    status: format!("{status:?}"),
                    median_deg: *median_deg,
                    p90_deg: *p90_deg,
                });
            }
            ControllerEvent::Error { message, .. } => errors.push(message.clone()),
            _ => {}
        }
    }

    let report = SimReport {
        final_state: format!("{:?}", controller.state()),
        frames_processed: controller.frames_processed(),
        simulated_ms: ts.saturating_sub(1_000),
        elapsed_real_ms: real_start.elapsed().as_millis(),
        calibration,
        clicks,
        clicks_injected: controller.clicks_injected(),
        pointer_actions: pointer_log.len(),
        pointer_moves,
        clicks_recorded,
        suppressed_clicks,
        ignored_blinks,
        errors,
        states,
        pointer_log,
        event_count: events.len(),
    };

    if options.verbose {
        for line in verbose_events {
            println!("{line}");
        }
    }

    if temp_dir && !options.keep_data {
        let _ = std::fs::remove_dir_all(paths.root());
    }
    Ok(report)
}

fn record_events(
    sink: &mut Vec<ControllerEvent>,
    verbose: &mut Vec<String>,
    events: Vec<ControllerEvent>,
    is_verbose: bool,
) {
    for event in &events {
        match event {
            ControllerEvent::StateChanged { state, epoch, ts_ms, reason } => {
                if is_verbose {
                    verbose.push(format!(
                        "state -> {state:?} (epoch {}, t={ts_ms}ms{})",
                        epoch.0,
                        reason.as_ref().map(|r| format!(", reason={r}")).unwrap_or_default()
                    ));
                }
            }
            ControllerEvent::Click { button, gesture, x, y, ts_ms, .. } => {
                if is_verbose {
                    verbose.push(format!(
                        "CLICK {button:?} via {gesture:?} at ({x:.1}, {y:.1}) t={ts_ms}ms"
                    ));
                }
            }
            ControllerEvent::CalibrationCompleted { status, median_deg, p90_deg, ts_ms } => {
                if is_verbose {
                    verbose.push(format!(
                        "calibration complete: {status:?} median={median_deg:.3}deg p90={p90_deg:.3}deg t={ts_ms}ms"
                    ));
                }
            }
            ControllerEvent::Error { message, ts_ms } => {
                if is_verbose {
                    verbose.push(format!("ERROR t={ts_ms}ms: {message}"));
                }
            }
            _ => {}
        }
    }
    sink.extend(events);
}
