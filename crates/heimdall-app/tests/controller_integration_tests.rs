//! Controller integration tests: full arm → calibration → tracking → click →
//! disarm flow with scripted vision and a recording pointer backend, plus
//! modifier-leak gating, foreground cancellation, pause/timeout, fault
//! recovery, mouse preemption, config reload and lifecycle notifications.

use heimdall_app::controller::{Controller, ControllerDeps, ControllerEvent, ControllerOptions};
use heimdall_app::profile_store::ProfileStore;
use heimdall_app::sim::encode_features;
use heimdall_config::{Config, Paths};
use heimdall_core::chord::ModifierMask;
use heimdall_core::chord_detector::ChordAction;
use heimdall_core::intent::{DwellCancelReason, GuardDenial, IntentEvent};
use heimdall_core::session::{SessionEpoch, SessionState};
use heimdall_platform::mock::{
    NullForegroundMonitor, PointerAction, RecordingPointerBackend, SingleDisplayProvider,
};
use heimdall_vision::camera::NoopFrameSource;
use heimdall_vision::scripted::{ScriptedSample, ScriptedVisionProcessor, VisionStateHandle};
use heimdall_vision::{EyeClosureSignal, Frame, FrameQuality, GazeSample, SampleDropReason};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

struct Harness {
    controller: Controller,
    vision: VisionStateHandle,
    pointer: RecordingPointerBackend,
    root: PathBuf,
    ts: u64,
    idx: u64,
}

impl Drop for Harness {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn unique_root(name: &str) -> PathBuf {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    std::env::temp_dir().join(format!("heimdall-ctrl-{name}-{}-{nanos}", std::process::id()))
}

fn sample_at(epoch: SessionEpoch, u: f32, v: f32) -> ScriptedSample {
    let sample = GazeSample {
        epoch,
        frame_index: 0,
        ts_ms: 0,
        features: encode_features(u, v),
        confidence: 0.95,
    };
    ScriptedSample::with_sample(sample, EyeClosureSignal::both(0.0))
}

fn new_harness(name: &str) -> Harness {
    let root = unique_root(name);
    let paths = Paths::from_root(&root);
    paths.ensure_dirs().unwrap();
    let store = ProfileStore::new(paths.clone());
    let mut options = ControllerOptions::new(Config::default(), paths);
    options.model_id = "synthetic".into();
    options.model_version = "0".into();
    options.camera_name = "synthetic".into();
    options.camera_id = "synthetic".into();
    options.accept_degraded_calibration = true;

    let (vision, vision_handle) =
        ScriptedVisionProcessor::new("test-scripted", ScriptedSample::no_face());
    let pointer = RecordingPointerBackend::new();
    let deps = ControllerDeps {
        vision: Box::new(vision),
        pointer: Box::new(pointer.clone()),
        displays: Box::new(SingleDisplayProvider::default()),
        foreground: Box::new(NullForegroundMonitor),
        camera: Box::new(NoopFrameSource::new()),
        store,
    };
    let controller = Controller::new(options, deps).expect("controller construction");
    Harness { controller, vision: vision_handle, pointer, root, ts: 1_000, idx: 0 }
}

impl Harness {
    fn step(&mut self, sample: ScriptedSample) -> Vec<ControllerEvent> {
        self.ts += 33;
        self.idx += 1;
        self.vision.set(sample);
        let epoch = self.controller.epoch();
        let rect = self.controller.active_display().rect;
        let frame = Frame::empty(epoch, self.idx, self.ts, rect.w as u32, rect.h as u32);
        let mut events = self.controller.tick(self.ts);
        events.extend(self.controller.process_frame(frame));
        events
    }

    fn open_gaze(&self, u: f32, v: f32) -> ScriptedSample {
        sample_at(self.controller.epoch(), u, v)
    }

    fn closed_sample(&self) -> ScriptedSample {
        let mut quality = FrameQuality::ok();
        quality.eyes_closed = true;
        ScriptedSample {
            face_present: true,
            sample: None,
            blink: EyeClosureSignal::both(1.0),
            quality,
            drop_reason: Some(SampleDropReason::EyesClosed),
            confidence: 0.5,
        }
    }

    fn arm_and_calibrate(&mut self) -> Vec<ControllerEvent> {
        let mut events = Vec::new();
        events.extend(self.controller.handle_chord_action(ChordAction::Toggle, self.ts + 1));
        let mut guard = 0u32;
        while !matches!(self.controller.state(), SessionState::Tracking | SessionState::Disarmed)
            && guard < 4_000
        {
            let sample = match self.controller.state() {
                SessionState::Arming => ScriptedSample::face_only(),
                SessionState::Calibrating => match self.controller.calibration_target() {
                    Some((u, v)) => self.open_gaze(u, v),
                    None => ScriptedSample::face_only(),
                },
                _ => ScriptedSample::no_face(),
            };
            events.extend(self.step(sample));
            guard += 1;
        }
        assert_eq!(
            self.controller.state(),
            SessionState::Tracking,
            "controller did not reach Tracking"
        );
        events
    }

    fn feed_until<F>(
        &mut self,
        u: f32,
        v: f32,
        max_steps: usize,
        mut done: F,
    ) -> Vec<ControllerEvent>
    where
        F: FnMut(&ControllerEvent) -> bool,
    {
        let mut events = Vec::new();
        for _ in 0..max_steps {
            let sample = self.open_gaze(u, v);
            let step_events = self.step(sample);
            let hit = step_events.iter().any(&mut done);
            events.extend(step_events);
            if hit {
                break;
            }
        }
        events
    }
}

fn clicks(events: &[ControllerEvent]) -> Vec<&ControllerEvent> {
    events.iter().filter(|e| matches!(e, ControllerEvent::Click { .. })).collect()
}

fn click_coords(event: &ControllerEvent) -> (f32, f32) {
    match event {
        ControllerEvent::Click { x, y, .. } => (*x, *y),
        other => panic!("not a click event: {other:?}"),
    }
}

#[test]
fn chord_release_gate_blocks_tracking_until_modifiers_lift() {
    let mut h = new_harness("chord-release");
    // Press chord while modifiers are physically held (default chord is Fn+Space).
    let mut mask = ModifierMask::empty();
    mask.insert(heimdall_core::chord::Modifier::Fn);
    h.controller.set_physical_modifiers(mask, h.ts);
    let events = h.controller.handle_chord_action(ChordAction::Toggle, h.ts + 1);
    assert_eq!(h.controller.state(), SessionState::Arming);
    assert!(events
        .iter()
        .any(|e| matches!(e, ControllerEvent::StateChanged { state: SessionState::Arming, .. })));

    // Face locks, but the chord keys are still down, so still Arming.
    let mut calm = 0;
    for _ in 0..5 {
        let evs = h.step(ScriptedSample::face_only());
        if evs.iter().any(|e| {
            matches!(e, ControllerEvent::StateChanged { state: SessionState::Tracking, .. })
        }) {
            calm += 1;
        }
    }
    assert_eq!(calm, 0);
    assert_eq!(h.controller.state(), SessionState::Arming);

    // Releasing the chord lets arming continue (no calibration -> Calibrating).
    h.controller.set_physical_modifiers(ModifierMask::empty(), h.ts);
    assert_eq!(h.controller.state(), SessionState::Calibrating);
}

#[test]
fn end_to_end_calibration_tracking_clicks_and_disarm() {
    let mut h = new_harness("e2e");
    let events = h.arm_and_calibrate();

    assert!(h.controller.calibration_valid());
    let profile = h.controller.store().load_calibration().unwrap().expect("profile saved");
    assert_eq!(profile.layout_fingerprint, h.controller.profile_fingerprint());
    assert_eq!(profile.mapping.displays.len(), 1);
    assert!(events.iter().any(|e| matches!(
        e,
        ControllerEvent::CalibrationCompleted {
            status: heimdall_core::calibration::ValidationStatus::Pass,
            ..
        }
    )));
    assert!(events.iter().any(|e| matches!(
        e,
        ControllerEvent::Calibration(
            heimdall_app::calibration_flow::CalibrationEvent::Completed { .. }
        )
    )));

    // Dwell click at (0.25, 0.25) -> (480, 270).
    let mut all = Vec::new();
    let dwell = h.feed_until(0.25, 0.25, 90, |e| matches!(e, ControllerEvent::Click { .. }));
    all.extend(dwell);
    let first = clicks(&all);
    assert!(!first.is_empty(), "expected a dwell click");
    let (x, y) = click_coords(first[0]);
    assert!((x - 480.0).abs() < 15.0, "x {x}");
    assert!((y - 270.0).abs() < 15.0, "y {y}");
    match first[0] {
        ControllerEvent::Click { button, gesture, .. } => {
            assert_eq!(*button, heimdall_core::intent::ClickButton::Left);
            assert_eq!(*gesture, heimdall_core::intent::GestureKind::Dwell);
        }
        _ => unreachable!(),
    }

    // Move to (0.75, 0.75) -> second dwell click at (1440, 810).
    let mut second_events = Vec::new();
    for _ in 0..85 {
        let sample = h.open_gaze(0.75, 0.75);
        let evs = h.step(sample);
        let hit = evs.iter().any(|e| matches!(e, ControllerEvent::Click { .. }));
        second_events.extend(evs);
        if hit {
            break;
        }
    }
    let second = clicks(&second_events);
    assert!(!second.is_empty(), "expected second dwell click");
    let (x2, y2) = click_coords(second[0]);
    assert!((x2 - 1440.0).abs() < 15.0, "x {x2}");
    assert!((y2 - 810.0).abs() < 15.0, "y {y2}");

    // The pointer backend recorded pointer moves and the clicks.
    let actions = h.pointer.actions();
    let moves = actions.iter().filter(|a| matches!(a, PointerAction::Move { .. })).count();
    let recorded_clicks =
        actions.iter().filter(|a| matches!(a, PointerAction::Click { .. })).count();
    assert!(moves > 0, "expected pointer moves");
    assert_eq!(recorded_clicks, 2, "expected exactly two recorded clicks");
    assert_eq!(h.controller.clicks_injected(), 2);
    assert!(!actions.iter().any(|a| matches!(
        a,
        PointerAction::Click { button: heimdall_core::intent::ClickButton::Right, .. }
    )));

    // Cancel key disarms synchronously (Disarming -> Disarmed after camera close).
    let disarm_events = h.controller.handle_chord_action(ChordAction::CancelKey, h.ts + 100);
    assert_eq!(h.controller.state(), SessionState::Disarmed);
    let states: Vec<SessionState> = disarm_events
        .iter()
        .filter_map(|e| match e {
            ControllerEvent::StateChanged { state, .. } => Some(*state),
            _ => None,
        })
        .collect();
    assert!(states.contains(&SessionState::Disarming));
    assert_eq!(states.last(), Some(&SessionState::Disarmed));
    assert!(disarm_events.iter().any(|e| matches!(
        e,
        ControllerEvent::StateChanged { state: SessionState::Disarming, reason: Some(r), .. } if r == "CancelKey"
    )));

    // Calibration profile survives a fresh controller instance (encrypted store + fingerprint).
    let root = h.root.clone();
    let paths = Paths::from_root(&root);
    let store = ProfileStore::new(paths.clone());
    let mut options = ControllerOptions::new(Config::default(), paths);
    options.model_id = "synthetic".into();
    options.model_version = "0".into();
    options.camera_name = "synthetic".into();
    options.camera_id = "synthetic".into();
    let (vision, _vh) = ScriptedVisionProcessor::new("test", ScriptedSample::no_face());
    let deps = ControllerDeps {
        vision: Box::new(vision),
        pointer: Box::new(RecordingPointerBackend::new()),
        displays: Box::new(SingleDisplayProvider::default()),
        foreground: Box::new(NullForegroundMonitor),
        camera: Box::new(NoopFrameSource::new()),
        store,
    };
    let fresh = Controller::new(options, deps).expect("fresh controller");
    assert!(fresh.calibration_valid(), "stored calibration should validate on startup");
}

#[test]
fn chord_modifiers_down_blocks_clicks_until_released() {
    let mut h = new_harness("modifier-guard");
    h.arm_and_calibrate();

    // Hold the activation modifier (Fn) while tracking.
    let mut mask = ModifierMask::empty();
    mask.insert(heimdall_core::chord::Modifier::Fn);
    h.controller.set_physical_modifiers(mask, h.ts);

    let mut events = Vec::new();
    for _ in 0..70 {
        let sample = h.open_gaze(0.25, 0.25);
        events.extend(h.step(sample));
    }
    assert!(clicks(&events).is_empty(), "no click while chord modifiers are held");
    assert!(events.iter().any(|e| matches!(
        e,
        ControllerEvent::ClickSuppressed { reason: GuardDenial::ChordModifiersDown, .. }
    )));
    assert_eq!(h.pointer.click_count(), 0);
    assert_eq!(h.controller.state(), SessionState::Tracking);

    // Release the modifiers: the next dwell completes and clicks.
    h.controller.set_physical_modifiers(ModifierMask::empty(), h.ts);
    let after = h.feed_until(0.25, 0.25, 45, |e| matches!(e, ControllerEvent::Click { .. }));
    assert!(!clicks(&after).is_empty(), "click should fire after modifiers are released");
    assert_eq!(h.pointer.click_count(), 1);
}

#[test]
fn foreground_change_cancels_dwell_and_demands_fresh_fixation() {
    let mut h = new_harness("foreground");
    h.arm_and_calibrate();

    // Run the dwell most of the way, then signal a foreground change.
    let mut pre = Vec::new();
    for _ in 0..25 {
        let sample = h.open_gaze(0.25, 0.25);
        pre.extend(h.step(sample));
    }
    assert!(clicks(&pre).is_empty());
    assert!(pre.iter().any(|e| matches!(
        e,
        ControllerEvent::Intent(
            IntentEvent::DwellStarted { .. } | IntentEvent::DwellProgress { .. }
        )
    )));

    h.controller.set_foreground_changed();
    let mut post = Vec::new();
    for _ in 0..25 {
        let sample = h.open_gaze(0.25, 0.25);
        post.extend(h.step(sample));
    }
    assert!(post.iter().any(|e| matches!(
        e,
        ControllerEvent::Intent(IntentEvent::DwellCanceled {
            reason: DwellCancelReason::ForegroundChanged,
            ..
        })
    )));
    assert!(clicks(&post).is_empty(), "foreground change must cancel the pending click");
    assert_eq!(h.pointer.click_count(), 0);
}

#[test]
fn face_lost_pauses_reacquires_and_timeout_disarms() {
    let mut h = new_harness("pause");
    h.arm_and_calibrate();

    // Establish a pointer first.
    for _ in 0..10 {
        let sample = h.open_gaze(0.25, 0.25);
        h.step(sample);
    }
    let lost = h.step(ScriptedSample::no_face());
    assert_eq!(h.controller.state(), SessionState::Paused);
    assert!(lost.iter().any(|e| matches!(e, ControllerEvent::FaceLost { .. })));
    assert!(lost
        .iter()
        .any(|e| matches!(e, ControllerEvent::StateChanged { state: SessionState::Paused, .. })));

    // Still paused while the face stays absent.
    h.step(ScriptedSample::no_face());
    assert_eq!(h.controller.state(), SessionState::Paused);

    // Face returns: tracking resumes with a new epoch.
    let epoch_before = h.controller.epoch();
    let sample = h.open_gaze(0.25, 0.25);
    let resumed = h.step(sample);
    assert_eq!(h.controller.state(), SessionState::Tracking);
    assert!(h.controller.epoch().0 > epoch_before.0);
    assert!(resumed.iter().any(|e| matches!(e, ControllerEvent::FaceReacquired { .. })));

    // Lose the face again and let the 10 s timeout expire.
    h.step(ScriptedSample::no_face());
    assert_eq!(h.controller.state(), SessionState::Paused);
    let timeout = h.controller.tick(h.ts + 10_000);
    assert_eq!(h.controller.state(), SessionState::Disarmed);
    assert!(timeout.iter().any(|e| matches!(
        e,
        ControllerEvent::StateChanged { state: SessionState::Disarming, reason: Some(r), .. }
            if r == "FaceLostTimeout"
    )));
    assert!(timeout
        .iter()
        .any(|e| matches!(e, ControllerEvent::StateChanged { state: SessionState::Disarmed, .. })));
}

#[test]
fn injector_failure_enters_fault_notifies_and_disarms() {
    let mut h = new_harness("injector-fault");
    h.arm_and_calibrate();
    h.pointer.set_fail_next(true);

    let mut events = Vec::new();
    for _ in 0..15 {
        let sample = h.open_gaze(0.25, 0.25);
        let step_events = h.step(sample);
        let disarmed = step_events.iter().any(|e| {
            matches!(e, ControllerEvent::StateChanged { state: SessionState::Disarmed, .. })
        });
        events.extend(step_events);
        if disarmed {
            break;
        }
    }
    assert_eq!(h.controller.state(), SessionState::Disarmed);
    assert!(events
        .iter()
        .any(|e| matches!(e, ControllerEvent::StateChanged { state: SessionState::Fault, .. })));
    assert!(events.iter().any(|e| matches!(
        e,
        ControllerEvent::Error { message, .. } if message.contains("pointer move failed")
    )));
    assert_eq!(h.pointer.action_count(), 0);
}

#[test]
fn apply_config_disarms_only_when_hotkey_changes() {
    let mut h = new_harness("config");
    h.arm_and_calibrate();

    // Non-hotkey change keeps the session armed.
    let mut cfg = h.controller.config().clone();
    cfg.intent.dwell_ms = 800;
    let no_events = h.controller.apply_config(cfg.clone(), h.ts);
    assert!(no_events.is_empty());
    assert_eq!(h.controller.state(), SessionState::Tracking);
    assert_eq!(h.controller.config().intent.dwell_ms, 800);

    // Changing the activation chord while armed disarms first.
    cfg.hotkey.chord = Some(heimdall_core::chord::Chord::parse("Ctrl+Alt+Space").unwrap());
    let events = h.controller.apply_config(cfg, h.ts + 10);
    assert_eq!(h.controller.state(), SessionState::Disarmed);
    assert!(events.iter().any(|e| matches!(
        e,
        ControllerEvent::StateChanged { state: SessionState::Disarming, reason: Some(r), .. }
            if r == "ConfigChanged"
    )));
}

#[test]
fn mouse_preemption_suspends_pointer_until_cooldown() {
    let mut h = new_harness("mouse");
    h.arm_and_calibrate();

    for _ in 0..12 {
        let sample = h.open_gaze(0.25, 0.25);
        h.step(sample);
    }
    let moves_before = h.pointer.action_count();
    let events = h.controller.on_physical_mouse_moved(40.0, h.ts);
    assert!(events
        .iter()
        .any(|e| matches!(e, ControllerEvent::MouseOverride { active: true, .. })));
    assert_eq!(h.controller.state(), SessionState::Tracking);

    // During the override window the tracker emits nothing, so no moves/clicks occur.
    for _ in 0..6 {
        let sample = h.open_gaze(0.25, 0.25);
        let evs = h.step(sample);
        assert!(!evs.iter().any(|e| matches!(e, ControllerEvent::PointerMoved { .. })));
    }
    assert_eq!(h.pointer.action_count(), moves_before);

    // After the 1.5 s cooldown the tracker reacquires; looking at a new spot
    // moves the pointer again (the old spot is deduplicated and held during
    // the override window, so it would not emit a fresh move event).
    let mut resumed = false;
    for _ in 0..60 {
        let sample = h.open_gaze(0.6, 0.6);
        let evs = h.step(sample);
        if evs
            .iter()
            .any(|e| matches!(e, ControllerEvent::PointerMoved { target, .. } if target.x > 500.0))
        {
            resumed = true;
            break;
        }
    }
    assert!(resumed, "tracker should resume after the mouse override cooldown");
}

#[test]
fn reload_profiles_revalidates_layout_fingerprint() {
    let mut h = new_harness("fingerprint");
    h.arm_and_calibrate();
    assert!(h.controller.calibration_valid());

    let mut profile = h.controller.calibration().cloned().expect("profile");
    let good_fp = profile.layout_fingerprint.clone();
    profile.layout_fingerprint = "sha256:wrong".into();
    h.controller.store().save_calibration(&profile).unwrap();
    h.controller.reload_profiles();
    assert!(!h.controller.calibration_valid(), "fingerprint mismatch must invalidate");
    assert!(h.controller.calibration().is_some());

    profile.layout_fingerprint = good_fp;
    h.controller.store().save_calibration(&profile).unwrap();
    h.controller.reload_profiles();
    assert!(h.controller.calibration_valid());

    h.controller.store().delete_calibration().unwrap();
    h.controller.reload_profiles();
    assert!(h.controller.calibration().is_none());
    assert!(!h.controller.calibration_valid());
}

#[test]
fn lifecycle_notifications_disarm_an_armed_session() {
    type Action = fn(&mut Controller, u64) -> Vec<ControllerEvent>;
    let cases: [(&str, Action); 5] = [
        ("session-locked", |c, ts| c.notify_session_locked(ts)),
        ("suspended", |c, ts| c.notify_suspended(ts)),
        ("display-changed", |c, ts| c.notify_display_changed(ts)),
        ("permission-revoked", |c, ts| c.notify_permission_revoked(ts)),
        ("camera-unplugged", |c, ts| c.notify_camera_unplugged(ts)),
    ];
    for (name, action) in cases {
        let mut h = new_harness(name);
        h.arm_and_calibrate();
        let events = action(&mut h.controller, h.ts + 50);
        assert_eq!(h.controller.state(), SessionState::Disarmed, "{name} did not disarm");
        assert!(
            events.iter().any(|e| matches!(
                e,
                ControllerEvent::StateChanged { state: SessionState::Disarmed, .. }
            )),
            "{name}: missing Disarmed event"
        );
        assert_eq!(h.controller.performance_snapshot().level, 0);
    }
}

#[test]
fn blink_setup_through_controller_persists_intent_profile() {
    let mut h = new_harness("blink-setup");
    let started = h
        .controller
        .start_blink_setup(h.ts, heimdall_app::blink_setup::BlinkSetupParams::default());
    assert!(started.iter().any(|e| matches!(
        e,
        ControllerEvent::BlinkSetup(heimdall_app::blink_setup::BlinkSetupEvent::PhaseChanged {
            phase: heimdall_app::blink_setup::BlinkSetupPhase::Baseline,
            ..
        })
    )));

    // Scripted baseline (2 s in this test via fast-forwarding timestamps is not
    // possible on default params), so use a short-param routine instead.
    h.controller.abort_blink_setup();
    assert!(h.controller.blink_setup_phase().is_none());

    let params = heimdall_app::blink_setup::BlinkSetupParams {
        baseline_ms: 1_000,
        long_blink_trials: 1,
        wink_trials: 1,
        enable_wink: true,
        ..Default::default()
    };
    let mut ts = h.ts;
    let _ = h.controller.start_blink_setup(ts, params);
    let mut done = false;
    let mut guard = 0u32;
    while !done && guard < 2_000 {
        let phase = h.controller.blink_setup_phase();
        let elapsed_from_phase_start = (guard * 10) % 2_000;
        let _ = elapsed_from_phase_start;
        // Drive a simple timeline: baseline open 1 s, one 600 ms long blink,
        // one 420 ms left wink; repeat the pattern so phases progress.
        let left;
        let right;
        if phase == Some(heimdall_app::blink_setup::BlinkSetupPhase::Baseline) {
            left = 0.0;
            right = 0.0;
        } else {
            // Alternate closures until the phase advances.
            let cycle = (guard % 100) as u64;
            let in_closure = cycle >= 5 && cycle < 65;
            if in_closure {
                left = 1.0;
                right = if phase == Some(heimdall_app::blink_setup::BlinkSetupPhase::WinkTrials) {
                    0.0
                } else {
                    1.0
                };
            } else {
                left = 0.0;
                right = 0.0;
            }
        }
        let events = h.controller.update_blink_setup(ts, Some(left), Some(right), true);
        if events.iter().any(|e| {
            matches!(
                e,
                ControllerEvent::BlinkSetup(
                    heimdall_app::blink_setup::BlinkSetupEvent::Completed { .. }
                )
            )
        }) {
            done = true;
        }
        ts += 10;
        guard += 1;
    }
    assert!(done, "blink setup did not complete");
    assert!(h.controller.blink_setup_phase().is_none());
    assert!(h.controller.intent_profile().is_some());
    assert!(h.controller.store().load_intent().unwrap().is_some());
}

#[test]
fn cursor_trim_nudges_predicts_and_persists() {
    use heimdall_core::calibration::{
        CameraRef, DisplayCalibration, FeatureStats, GeometryAssumption, GridSpec, MappingProfile,
        ModelRef, ProfileStatus, ValidationMetrics, FEATURE_DIM, FEATURE_VERSION,
        PROFILE_SCHEMA_VERSION,
    };
    use heimdall_core::tracker::DisplayRect;

    let mut h = new_harness("cursor-trim");
    // No calibration yet: trimming is refused.
    assert!(h.controller.nudge_cursor(20.0, 0.0).is_err());

    // Store a constant-centre profile for display "0".
    let profile = heimdall_core::calibration::CalibrationProfile {
        schema_version: PROFILE_SCHEMA_VERSION,
        profile_id: "profile-trim-test".into(),
        created_at: "2026-01-01T00:00:00Z".into(),
        app_version: "0.1.0".into(),
        model: ModelRef { id: "synthetic".into(), version: "0".into() },
        feature_version: FEATURE_VERSION,
        layout_fingerprint: "sha256:test".into(),
        camera: CameraRef { name: "synthetic".into(), id: "synthetic".into() },
        geometry_assumption: GeometryAssumption::default(),
        feature_stats: FeatureStats { mean: vec![0.0; FEATURE_DIM], std: vec![1.0; FEATURE_DIM] },
        mapping: MappingProfile {
            kind: "ridge_v1".into(),
            poly_degree: 2,
            lambda: 0.01,
            displays: vec![DisplayCalibration {
                display_id: "0".into(),
                rect: DisplayRect { id: 0, x: 0.0, y: 0.0, w: 1920.0, h: 1080.0 },
                scale: 1.0,
                grid: GridSpec::default(),
                weights_u: vec![0.5],
                weights_v: vec![0.4],
                bias_recentre_px: [0.0, 0.0],
                validation: ValidationMetrics::unvalidated(),
                refinement: None,
            }],
            selection: "single_display".into(),
        },
        blink_profile_ref: None,
        status: ProfileStatus::Valid,
    };
    h.controller.store().save_calibration(&profile).unwrap();
    h.controller.reload_profiles();
    assert_eq!(h.controller.cursor_bias(), Some([0.0, 0.0]));

    // Nudge right 20 px, up 10 px: applied immediately and clamped sane.
    let bias = h.controller.nudge_cursor(20.0, -10.0).unwrap();
    assert_eq!(bias, [20.0, -10.0]);
    assert_eq!(h.controller.cursor_bias(), Some([20.0, -10.0]));

    // Persisted: a fresh load from the store keeps the trim.
    let stored = h.controller.store().load_calibration().unwrap().expect("profile");
    assert_eq!(stored.mapping.displays[0].bias_recentre_px, [20.0, -10.0]);
    h.controller.reload_profiles();
    assert_eq!(h.controller.cursor_bias(), Some([20.0, -10.0]));

    // Accumulates across nudges.
    h.controller.nudge_cursor(20.0, 0.0).unwrap();
    assert_eq!(h.controller.cursor_bias(), Some([40.0, -10.0]));

    // Reset clears and persists.
    h.controller.reset_cursor_bias().unwrap();
    assert_eq!(h.controller.cursor_bias(), Some([0.0, 0.0]));
    let stored = h.controller.store().load_calibration().unwrap().expect("profile");
    assert_eq!(stored.mapping.displays[0].bias_recentre_px, [0.0, 0.0]);
}
