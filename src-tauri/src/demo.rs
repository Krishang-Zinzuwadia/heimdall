//! Demo driver for the desktop shell: runs the deterministic scripted session
//! (arm → calibration → tracking with dwell/blink clicks → disarm) and a
//! scripted blink-setup routine, emitting [`ControllerEvent`]s to the webview
//! and syncing overlay-window visibility.

use crate::AppState;
use heimdall_app::blink_setup::{BlinkSetupParams, BlinkSetupPhase};
use heimdall_app::controller::ControllerEvent;
use heimdall_app::sim::encode_features;
use heimdall_core::chord_detector::ChordAction;
use heimdall_core::session::SessionState;
use heimdall_vision::scripted::ScriptedSample;
use heimdall_vision::{EyeClosureSignal, Frame, FrameQuality, GazeSample, SampleDropReason};
use std::sync::atomic::Ordering;
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager, PhysicalPosition, PhysicalSize};

/// Current wall time in milliseconds since the Unix epoch.
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DemoMode {
    Session,
    BlinkSetup,
}

/// Starts a demo thread if none is running.
pub fn spawn_demo(app: AppHandle, mode: DemoMode) {
    let state = app.state::<AppState>();
    if state.demo_running.swap(true, Ordering::SeqCst) {
        let _ = app.emit("heimdall://toast", "A demo session is already running.");
        return;
    }
    state.demo_abort.store(false, Ordering::SeqCst);
    let handle = app.clone();
    let spawned = std::thread::Builder::new().name("heimdall-demo".into()).spawn(move || {
        match mode {
            DemoMode::Session => run_session(&handle),
            DemoMode::BlinkSetup => run_blink_setup(&handle),
        }
        let state = handle.state::<AppState>();
        state.demo_running.store(false, Ordering::SeqCst);
        let _ = handle.emit(
            "heimdall://demo-finished",
            match mode {
                DemoMode::Session => "session",
                DemoMode::BlinkSetup => "blink_setup",
            },
        );
    });
    if spawned.is_err() {
        state.demo_running.store(false, Ordering::SeqCst);
        let _ = app.emit("heimdall://toast", "Failed to start the demo thread.");
    }
}

/// Requests the running demo/session to stop and disarms immediately.
pub fn request_stop(app: &AppHandle) {
    let state = app.state::<AppState>();
    state.demo_abort.store(true, Ordering::SeqCst);
    let events = match state.controller.lock() {
        Ok(mut ctrl) => {
            if ctrl.state().is_armed() {
                ctrl.handle_chord_action(ChordAction::CancelKey, now_ms())
            } else {
                Vec::new()
            }
        }
        Err(_) => Vec::new(),
    };
    emit_controller_events(app, events);
}

/// Deletes the stored calibration, reloads profiles, and starts a calibration demo.
pub fn recalibrate(app: &AppHandle) {
    let state = app.state::<AppState>();
    if state.demo_running.load(Ordering::SeqCst) {
        let _ = app.emit("heimdall://toast", "Stop the running demo first.");
        return;
    }
    if let Err(err) = state.store.delete_calibration() {
        let _ = app.emit("heimdall://toast", format!("Could not clear calibration: {err}"));
        return;
    }
    if let Ok(mut ctrl) = state.controller.lock() {
        ctrl.reload_profiles();
    }
    spawn_demo(app.clone(), DemoMode::Session);
}

/// Emits one controller event to the UI and syncs overlay visibility and the
/// tray tooltip. The always-on-top indicator window updates itself from the
/// same broadcast event stream.
pub fn emit_controller_event(app: &AppHandle, event: &ControllerEvent) {
    let _ = app.emit("heimdall://event", event);
    if let ControllerEvent::StateChanged { state, .. } = event {
        sync_overlay(app, *state);
        sync_tray_tooltip(app, *state);
    }
}

fn state_label(state: SessionState) -> &'static str {
    match state {
        SessionState::Disarmed => "Off",
        SessionState::Arming => "Arming",
        SessionState::Calibrating => "Calibrating",
        SessionState::Tracking => "Active",
        SessionState::Paused => "Paused",
        SessionState::Disarming => "Stopping",
        SessionState::Fault => "Fault",
    }
}

fn sync_tray_tooltip(app: &AppHandle, state: SessionState) {
    if let Some(tray) = app.tray_by_id("heimdall-tray") {
        let tip = format!("Heimdall — {}", state_label(state));
        let _ = tray.set_tooltip(Some(tip));
    }
}

/// Emits a batch of controller events.
pub fn emit_controller_events(app: &AppHandle, events: Vec<ControllerEvent>) {
    for event in &events {
        emit_controller_event(app, event);
    }
}

fn sync_overlay(app: &AppHandle, state: SessionState) {
    let Some(overlay) = app.get_webview_window("overlay") else {
        return;
    };
    let show =
        matches!(state, SessionState::Calibrating | SessionState::Tracking | SessionState::Paused);
    if show {
        if let Ok(Some(monitor)) = app.primary_monitor() {
            let pos = monitor.position();
            let size = monitor.size();
            let _ = overlay.set_position(PhysicalPosition::new(pos.x, pos.y));
            let _ = overlay.set_size(PhysicalSize::new(size.width, size.height));
        }
        let _ = overlay.set_ignore_cursor_events(true);
        let _ = overlay.show();
        let _ = overlay.set_always_on_top(true);
    } else {
        let _ = overlay.hide();
    }
}

fn pump(
    app: &AppHandle,
    sample: ScriptedSample,
    ts: u64,
    frame_index: u64,
) -> Vec<ControllerEvent> {
    let state = app.state::<AppState>();
    state.vision_handle.set(sample);
    let events = match state.controller.lock() {
        Ok(mut ctrl) => {
            let epoch = ctrl.epoch();
            let rect = ctrl.active_display().rect;
            let frame = Frame::empty(
                epoch,
                frame_index,
                ts,
                rect.w.round().max(1.0) as u32,
                rect.h.round().max(1.0) as u32,
            );
            let mut events = ctrl.tick(ts);
            events.extend(ctrl.process_frame(frame));
            events
        }
        Err(_) => Vec::new(),
    };
    for event in &events {
        emit_controller_event(app, event);
    }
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

fn sample_at(app: &AppHandle, u: f32, v: f32) -> ScriptedSample {
    let state = app.state::<AppState>();
    let epoch = match state.controller.lock() {
        Ok(ctrl) => ctrl.epoch(),
        Err(_) => heimdall_core::session::SessionEpoch::initial(),
    };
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

fn controller_state(app: &AppHandle) -> SessionState {
    app.state::<AppState>()
        .controller
        .lock()
        .map(|ctrl| ctrl.state())
        .unwrap_or(SessionState::Disarmed)
}

fn run_session(app: &AppHandle) {
    let interval_ms: u64 = 33;
    let mut ts: u64 = 1_000;
    let mut frame_index: u64 = 0;

    let arm_events = {
        let state = app.state::<AppState>();
        let result = match state.controller.lock() {
            Ok(mut ctrl) => ctrl.handle_chord_action(ChordAction::Toggle, ts),
            Err(_) => Vec::new(),
        };
        result
    };
    emit_controller_events(app, arm_events);

    // Arm → calibration (if needed) → tracking.
    let mut guard_frames = 0u64;
    loop {
        if app.state::<AppState>().demo_abort.load(Ordering::SeqCst) {
            break;
        }
        let state_now = controller_state(app);
        if matches!(state_now, SessionState::Tracking | SessionState::Disarmed)
            || guard_frames >= 5_000
        {
            break;
        }
        let sample = match state_now {
            SessionState::Arming => ScriptedSample::face_only(),
            SessionState::Calibrating => {
                let target = app
                    .state::<AppState>()
                    .controller
                    .lock()
                    .ok()
                    .and_then(|ctrl| ctrl.calibration_target());
                match target {
                    Some((u, v)) => sample_at(app, u, v),
                    None => ScriptedSample::face_only(),
                }
            }
            _ => ScriptedSample::no_face(),
        };
        ts += interval_ms;
        frame_index += 1;
        guard_frames += 1;
        let _ = pump(app, sample, ts, frame_index);
        std::thread::sleep(Duration::from_millis(8));
    }

    if controller_state(app) == SessionState::Tracking {
        let tracking_start = ts;
        let script_len = 10_850u64;
        loop {
            if app.state::<AppState>().demo_abort.load(Ordering::SeqCst) {
                break;
            }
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
                sample_at(app, u, v)
            };
            let _ = pump(app, sample, ts, frame_index);
            if controller_state(app) == SessionState::Disarmed {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    // Final disarm (Esc) if still armed.
    if controller_state(app).is_armed() {
        let events = {
            let state = app.state::<AppState>();
            let result = match state.controller.lock() {
                Ok(mut ctrl) => ctrl.handle_chord_action(ChordAction::CancelKey, ts + interval_ms),
                Err(_) => Vec::new(),
            };
            result
        };
        emit_controller_events(app, events);
    }
}

fn run_blink_setup(app: &AppHandle) {
    let mut ts: u64 = 1_000;
    let interval: u64 = 33;

    {
        let state = app.state::<AppState>();
        let mut ctrl = match state.controller.lock() {
            Ok(guard) => guard,
            Err(_) => return,
        };
        if ctrl.state() != SessionState::Disarmed {
            let _ = app.emit("heimdall://toast", "Disarm the session before running blink setup.");
            return;
        }
        let events = ctrl.start_blink_setup(ts, BlinkSetupParams::default());
        drop(ctrl);
        emit_controller_events(app, events);
    }

    let mut phase = BlinkSetupPhase::Baseline;
    let mut phase_started = ts;
    let mut guard = 0u64;

    loop {
        if app.state::<AppState>().demo_abort.load(Ordering::SeqCst) {
            break;
        }
        let current_phase = app
            .state::<AppState>()
            .controller
            .lock()
            .ok()
            .and_then(|ctrl| ctrl.blink_setup_phase())
            .unwrap_or(BlinkSetupPhase::Done);
        if current_phase != phase {
            phase = current_phase;
            phase_started = ts;
        }
        if matches!(phase, BlinkSetupPhase::Done | BlinkSetupPhase::Idle) || guard > 4_000 {
            break;
        }
        let elapsed = ts.saturating_sub(phase_started);
        let (left, right) = match phase {
            BlinkSetupPhase::Baseline => {
                if within(elapsed, 1_200, 140)
                    || within(elapsed, 3_100, 150)
                    || within(elapsed, 4_400, 120)
                {
                    (1.0, 1.0)
                } else {
                    (0.0, 0.0)
                }
            }
            BlinkSetupPhase::LongBlinkTrials => {
                if within(elapsed, 400, 650)
                    || within(elapsed, 1_500, 700)
                    || within(elapsed, 2_600, 600)
                {
                    (1.0, 1.0)
                } else {
                    (0.0, 0.0)
                }
            }
            BlinkSetupPhase::WinkTrials => {
                if within(elapsed, 400, 420)
                    || within(elapsed, 1_300, 420)
                    || within(elapsed, 2_200, 420)
                {
                    (1.0, 0.0)
                } else {
                    (0.0, 0.0)
                }
            }
            _ => (0.0, 0.0),
        };
        let events = {
            let state = app.state::<AppState>();
            let result = match state.controller.lock() {
                Ok(mut ctrl) => ctrl.update_blink_setup(ts, Some(left), Some(right), true),
                Err(_) => Vec::new(),
            };
            result
        };
        emit_controller_events(app, events);
        ts += interval;
        guard += 1;
        std::thread::sleep(Duration::from_millis(3));
    }
}
