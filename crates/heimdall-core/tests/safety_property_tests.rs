//! Property-based safety invariant tests (issue #27):
//! - no injection unless Tracking with the current epoch, grace elapsed, modifiers up;
//! - disarm ordering and recoverability;
//! - chord detector never fires when a third key interrupts the chord;
//! - intent engine never clicks with a failing guard, within cooldown, or while paused;
//! - tracker outputs stay in bounds and freeze while eyes are closed.

use heimdall_core::calibration::{
    fit_ridge, CalibrationSample, FeatureVector, FitOptions, FEATURE_DIM,
};
use heimdall_core::chord::{Chord, Modifier, ModifierMask};
use heimdall_core::chord_detector::{
    ChordAction, ChordDetector, ChordDetectorConfig, KeyInput, PhysicalKey,
};
use heimdall_core::intent::{
    ClickButton, GestureKind, IntentConfig, IntentEngine, IntentEvent, IntentGuards, IntentState,
    IntentTick,
};
use heimdall_core::session::{
    ActivationEffect, ActivationEvent, ActivationFsm, ActivationTiming, ArmSource, DisarmReason,
    PermitDenial, SessionEpoch, SessionState,
};
use heimdall_core::tracker::{
    DisplayRect, Point, PointerSource, PointerTarget, Tracker, TrackerConfig, TrackerSample,
};
use proptest::prelude::*;

// --- Activation FSM properties ---------------------------------------------

#[derive(Debug, Clone)]
enum FsmStep {
    Arm { chord_down: bool },
    Disarm,
    ChordKeys(bool),
    FaceLocked(bool),
    CalibDone(bool),
    CalibAbort,
    FaceLost,
    FaceReacquired,
    CameraFailed,
    CameraClosed,
    Fault,
    FaultResolved,
    Locked,
    Suspended,
    DisplayChanged,
    PermissionRevoked,
    CameraUnplugged,
    Tick,
}

fn fsm_step() -> impl Strategy<Value = FsmStep> {
    prop_oneof![
        (any::<bool>()).prop_map(|chord_down| FsmStep::Arm { chord_down }),
        Just(FsmStep::Disarm),
        any::<bool>().prop_map(FsmStep::ChordKeys),
        any::<bool>().prop_map(FsmStep::FaceLocked),
        any::<bool>().prop_map(FsmStep::CalibDone),
        Just(FsmStep::CalibAbort),
        Just(FsmStep::FaceLost),
        Just(FsmStep::FaceReacquired),
        Just(FsmStep::CameraFailed),
        Just(FsmStep::CameraClosed),
        Just(FsmStep::Fault),
        Just(FsmStep::FaultResolved),
        Just(FsmStep::Locked),
        Just(FsmStep::Suspended),
        Just(FsmStep::DisplayChanged),
        Just(FsmStep::PermissionRevoked),
        Just(FsmStep::CameraUnplugged),
        Just(FsmStep::Tick),
    ]
}

fn to_event(step: &FsmStep) -> ActivationEvent {
    match step {
        FsmStep::Arm { chord_down } => {
            ActivationEvent::ArmRequested { source: ArmSource::Chord, chord_keys_down: *chord_down }
        }
        FsmStep::Disarm => {
            ActivationEvent::DisarmRequested { reason: DisarmReason::ExternalCommand }
        }
        FsmStep::ChordKeys(down) => ActivationEvent::ChordKeysChanged { down: *down },
        FsmStep::FaceLocked(valid) => ActivationEvent::FaceLocked { calibration_valid: *valid },
        FsmStep::CalibDone(accepted) => {
            ActivationEvent::CalibrationCompleted { accepted: *accepted }
        }
        FsmStep::CalibAbort => ActivationEvent::CalibrationAborted,
        FsmStep::FaceLost => ActivationEvent::FaceLost,
        FsmStep::FaceReacquired => ActivationEvent::FaceReacquired,
        FsmStep::CameraFailed => ActivationEvent::CameraFailed { message: "camera".into() },
        FsmStep::CameraClosed => ActivationEvent::CameraClosed,
        FsmStep::Fault => ActivationEvent::Fault { message: "fault".into() },
        FsmStep::FaultResolved => ActivationEvent::FaultResolved,
        FsmStep::Locked => ActivationEvent::SessionLocked,
        FsmStep::Suspended => ActivationEvent::Suspended,
        FsmStep::DisplayChanged => ActivationEvent::DisplayChanged,
        FsmStep::PermissionRevoked => ActivationEvent::PermissionRevoked,
        FsmStep::CameraUnplugged => ActivationEvent::CameraUnplugged,
        FsmStep::Tick => ActivationEvent::Tick,
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn fsm_epoch_and_injection_invariants_hold(
        steps in prop::collection::vec((fsm_step(), 1u64..500u64), 1..64)
    ) {
        let timing = ActivationTiming::default();
        let mut fsm = ActivationFsm::new(timing);
        let mut now = 0u64;
        let mut prev_epoch = fsm.epoch();

        for (step, delta) in steps {
            now = now.saturating_add(delta);
            let transition = fsm.handle(to_event(&step), now);

            // Epochs are monotonic.
            prop_assert!(transition.epoch.0 >= prev_epoch.0);
            prev_epoch = transition.epoch;

            // Disarm transition ordering: cancel intents -> injector idle -> stop -> close camera.
            if transition.changed && transition.to == SessionState::Disarming {
                let pos = |target: &ActivationEffect| transition.effects.iter().position(|e| e == target);
                let cancel = pos(&ActivationEffect::CancelIntents);
                let idle = pos(&ActivationEffect::EnsureInjectorIdle);
                let stop = pos(&ActivationEffect::StopInference);
                let close = pos(&ActivationEffect::CloseCamera);
                prop_assert!(cancel.is_some(), "CancelIntents missing on disarm");
                prop_assert!(idle.is_some(), "EnsureInjectorIdle missing on disarm");
                prop_assert!(stop.is_some(), "StopInference missing on disarm");
                prop_assert!(close.is_some(), "CloseCamera missing on disarm");
                prop_assert!(cancel < idle && idle < stop && stop < close);
            }

            // Injection permit invariants under several candidate epochs / modifier states.
            let epoch = fsm.epoch();
            let candidates = [
                (epoch, false),
                (epoch, true),
                (SessionEpoch(epoch.0.saturating_sub(1)), false),
                (epoch.next(), false),
            ];
            for (sample_epoch, modifiers_down) in candidates {
                let permit = fsm.injection_permit(now, sample_epoch, modifiers_down);
                if permit.allowed() {
                    prop_assert_eq!(fsm.state(), SessionState::Tracking);
                    prop_assert_eq!(sample_epoch, fsm.epoch());
                    prop_assert!(!modifiers_down);
                }
                if fsm.state() != SessionState::Tracking {
                    prop_assert!(!permit.allowed(), "allowed permit outside Tracking");
                }
                if matches!(fsm.state(), SessionState::Disarmed | SessionState::Disarming | SessionState::Fault) {
                    prop_assert!(!permit.allowed());
                }
                if fsm.state() == SessionState::Tracking && modifiers_down {
                    prop_assert!(!permit.allowed());
                    prop_assert!(!permit.chord_modifiers_up);
                }
                if sample_epoch != fsm.epoch() {
                    prop_assert!(!permit.allowed());
                }
            }
        }
    }

    #[test]
    fn disarm_sequence_always_reaches_disarmed(
        steps in prop::collection::vec((fsm_step(), 1u64..300u64), 0..40)
    ) {
        let mut fsm = ActivationFsm::new(ActivationTiming::default());
        let mut now = 1_000u64;
        for (step, delta) in steps {
            now = now.saturating_add(delta);
            fsm.advance(now);
            fsm.handle(to_event(&step), now);
        }
        // Recovery sequence: request disarm, close the camera, then resolve any fault.
        now += 1_000;
        fsm.handle(ActivationEvent::DisarmRequested { reason: DisarmReason::ExternalCommand }, now);
        now += 100;
        fsm.handle(ActivationEvent::CameraClosed, now);
        now += 100;
        fsm.handle(ActivationEvent::FaultResolved, now);
        prop_assert_eq!(fsm.state(), SessionState::Disarmed);
    }
}

// --- Chord detector properties ---------------------------------------------

fn chord_input(ts: u64, key: PhysicalKey, down: bool) -> KeyInput {
    KeyInput { ts_ms: ts, key, down, repeat: false }
}

fn toggles(actions: &[ChordAction]) -> usize {
    actions.iter().filter(|a| **a == ChordAction::Toggle).count()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn modifier_chord_never_toggles_when_extra_key_pressed(
        extra_key: bool,
        extra_at_ms in 20u64..90u64,
        release_gap_ms in 0u64..=150u64,
    ) {
        let chord = Chord::parse("Ctrl+Win").unwrap();
        let mut detector = ChordDetector::new(ChordDetectorConfig::new(chord, None, false));
        detector.on_key(chord_input(1_000, PhysicalKey::Modifier(Modifier::Ctrl), true));
        detector.on_key(chord_input(1_010, PhysicalKey::Modifier(Modifier::Win), true));
        if extra_key {
            // Pressing a third key while the chord is held cancels the candidate.
            detector.on_key(chord_input(1_000 + extra_at_ms, PhysicalKey::Other(0x44), true));
        }
        let mut total = 0;
        // Supersede debounce by using fresh timestamps well above the initial press.
        let d = detector.on_key(chord_input(2_000, PhysicalKey::Modifier(Modifier::Win), false));
        total += toggles(&d.actions);
        let d = detector.on_key(chord_input(2_000 + release_gap_ms, PhysicalKey::Modifier(Modifier::Ctrl), false));
        total += toggles(&d.actions);
        if extra_key {
            prop_assert_eq!(total, 0);
        } else {
            prop_assert_eq!(total, 1);
        }
    }

    #[test]
    fn esc_is_consumed_iff_armed_and_escape_down(armed in any::<bool>(), down in any::<bool>(), repeat in any::<bool>()) {
        let chord = Chord::parse("Ctrl+Alt+Space").unwrap();
        let mut detector = ChordDetector::new(ChordDetectorConfig::new(chord, None, false));
        detector.set_armed(armed);
        let decision = detector.on_key(KeyInput {
            ts_ms: 500,
            key: PhysicalKey::Named(heimdall_core::chord::NamedKey::Escape),
            down,
            repeat,
        });
        let has_cancel = decision.actions.contains(&ChordAction::CancelKey);
        prop_assert_eq!(has_cancel, armed && down && !repeat);
        if has_cancel {
            prop_assert!(decision.consume);
        }
    }

    #[test]
    fn chord_parse_display_roundtrip(mods in prop::collection::vec(any::<bool>(), 4), key_idx in 0usize..10) {
        let mut modifiers = Vec::new();
        let candidates = [Modifier::Ctrl, Modifier::Alt, Modifier::Shift, Modifier::Win];
        for (flag, modifier) in mods.iter().zip(candidates.iter()) {
            if *flag { modifiers.push(*modifier); }
        }
        let keys = [
            None,
            Some(heimdall_core::chord::Key::Named(heimdall_core::chord::NamedKey::Space)),
            Some(heimdall_core::chord::Key::Named(heimdall_core::chord::NamedKey::Enter)),
            Some(heimdall_core::chord::Key::Named(heimdall_core::chord::NamedKey::Function(7))),
            Some(heimdall_core::chord::Key::Named(heimdall_core::chord::NamedKey::Function(24))),
            Some(heimdall_core::chord::Key::Char('A')),
            Some(heimdall_core::chord::Key::Char('Z')),
            Some(heimdall_core::chord::Key::Char('9')),
            Some(heimdall_core::chord::Key::Named(heimdall_core::chord::NamedKey::Tab)),
            Some(heimdall_core::chord::Key::Named(heimdall_core::chord::NamedKey::Function(12))),
        ];
        let key = keys[key_idx % keys.len()];
        let expected_valid = match key {
            None => modifiers.len() >= 2,
            Some(_) => !modifiers.is_empty(),
        };
        let parsed = Chord::new(&modifiers, key);
        prop_assert_eq!(parsed.is_ok(), expected_valid);
        if let Ok(chord) = parsed {
            let rendered = chord.to_string();
            let reparsed = Chord::parse(&rendered).unwrap();
            prop_assert_eq!(&reparsed, &chord);
            prop_assert_eq!(reparsed.to_string(), rendered);
            // Modifier mask matches the parsed modifiers.
            let mask: ModifierMask = chord.modifier_mask();
            for modifier in &modifiers {
                prop_assert!(mask.contains(*modifier));
            }
        }
    }
}

// --- Intent engine properties ----------------------------------------------

#[derive(Debug, Clone)]
struct IntentStep {
    epoch_delta: u8,
    tracking: bool,
    chord_up: bool,
    grace: bool,
    fg: bool,
    has_pointer: bool,
    fixation: bool,
    x: f32,
    y: f32,
    left_closed: bool,
    right_closed: bool,
    dt_ms: u64,
}

fn intent_step() -> impl Strategy<Value = IntentStep> {
    (
        0u8..=1,
        any::<bool>(),
        any::<bool>(),
        any::<bool>(),
        any::<bool>(),
        any::<bool>(),
        any::<bool>(),
        0.0f32..1920.0,
        0.0f32..1080.0,
        any::<bool>(),
        any::<bool>(),
        1u64..80u64,
    )
        .prop_map(
            |(
                epoch_delta,
                tracking,
                chord_up,
                grace,
                fg,
                has_pointer,
                fixation,
                x,
                y,
                left_closed,
                right_closed,
                dt_ms,
            )| IntentStep {
                epoch_delta,
                tracking,
                chord_up,
                grace,
                fg,
                has_pointer,
                fixation,
                x,
                y,
                left_closed,
                right_closed,
                dt_ms,
            },
        )
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    #[test]
    fn intent_engine_never_clicks_with_failing_guards_or_during_cooldown(
        steps in prop::collection::vec(intent_step(), 1..70)
    ) {
        let cfg = IntentConfig::default();
        let cooldown = cfg.click_cooldown_ms as u64;
        let mut engine = IntentEngine::new(cfg);
        let mut ts = 0u64;
        let mut epoch = SessionEpoch(1);
        let mut last_click: Option<u64> = None;

        for step in steps {
            ts = ts.saturating_add(step.dt_ms);
            if step.epoch_delta == 1 {
                epoch = epoch.next();
                last_click = None; // engine clears click history on epoch reset
            }
            let pointer = if step.has_pointer {
                Some(PointerTarget {
                    epoch,
                    ts_ms: ts,
                    display_id: 0,
                    x: step.x,
                    y: step.y,
                    confidence: 0.9,
                    fixation: step.fixation,
                    source: PointerSource::Gaze,
                })
            } else {
                None
            };
            let guards = IntentGuards {
                session_tracking: step.tracking,
                chord_modifiers_up: step.chord_up,
                arm_grace_elapsed: step.grace,
                foreground_changed: step.fg,
            };
            let tick = IntentTick {
                epoch,
                ts_ms: ts,
                pointer,
                left_score: Some(if step.left_closed { 1.0 } else { 0.0 }),
                right_score: Some(if step.right_closed { 1.0 } else { 0.0 }),
                blink_observed: true,
                guards,
            };
            let events = engine.update(tick);

            for event in &events {
                if let IntentEvent::ClickIntent { epoch: click_epoch, ts_ms: click_ts, button, gesture, .. } = event {
                    prop_assert_eq!(*click_epoch, epoch);
                    prop_assert_eq!(*click_ts, ts);
                    prop_assert!(step.tracking, "click emitted while session_tracking=false");
                    prop_assert!(step.chord_up, "click emitted while chord modifiers were down");
                    prop_assert!(step.grace, "click emitted inside arm grace");
                    prop_assert!(!step.fg, "click emitted during foreground change");
                    prop_assert!(matches!(button, ClickButton::Left | ClickButton::Right));
                    prop_assert!(matches!(gesture, GestureKind::Dwell | GestureKind::LongBlink | GestureKind::Wink));
                    if let Some(previous) = last_click {
                        prop_assert!(
                            ts >= previous + cooldown,
                            "click at {} ms within {} ms cooldown of {} ms",
                            ts,
                            cooldown,
                            previous
                        );
                    }
                    last_click = Some(ts);
                }
            }

            // After a paused tick, the engine goes back to Searching and stays silent.
            if !step.tracking {
                prop_assert_eq!(engine.state(), IntentState::Searching);
                let any_click = events.iter().any(|e| matches!(e, IntentEvent::ClickIntent { .. }));
                prop_assert!(!any_click);
            }
            // Epoch on the engine always matches the latest tick.
            prop_assert_eq!(engine.epoch(), epoch);
        }
    }
}

// --- Tracker properties ----------------------------------------------------

fn tracker_sample(epoch: SessionEpoch, ts: u64, x: f32, y: f32, eyes_open: bool) -> TrackerSample {
    TrackerSample {
        epoch,
        ts_ms: ts,
        display: DisplayRect { id: 0, x: 0.0, y: 0.0, w: 1920.0, h: 1080.0 },
        position: Some(Point::new(x, y)),
        confidence: 0.9,
        eyes_open,
        quality_ok: true,
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    #[test]
    fn tracker_outputs_stay_in_bounds_and_freeze_when_eyes_closed(
        steps in prop::collection::vec((any::<bool>(), 0u8..=1, -200.0f32..2200.0, -100.0f32..1300.0), 1..50)
    ) {
        let mut tracker = Tracker::new(TrackerConfig::default());
        let mut ts = 0u64;
        let mut last_pos: Option<Point> = None;
        for (eyes_open, epoch_delta, x, y) in steps {
            ts += 33;
            let epoch = if epoch_delta == 0 { SessionEpoch(1) } else { SessionEpoch(2) };
            let out = tracker.update(&tracker_sample(epoch, ts, x, y, eyes_open));
            if let Some(target) = out {
                prop_assert_eq!(target.epoch, epoch);
                prop_assert!(target.x >= 0.0 && target.x < 1920.0, "x out of bounds: {}", target.x);
                prop_assert!(target.y >= 0.0 && target.y < 1080.0, "y out of bounds: {}", target.y);
                if !eyes_open {
                    if let Some(prev) = last_pos {
                        prop_assert!((target.x - prev.x).abs() < 0.01);
                        prop_assert!((target.y - prev.y).abs() < 0.01);
                    }
                }
                last_pos = Some(Point::new(target.x, target.y));
            }
        }
    }
}

// --- Calibration robustness property ---------------------------------------

fn sample_for(seed: u64, idx: usize) -> CalibrationSample {
    let mut values = [0.0f32; FEATURE_DIM];
    let mut state = seed
        .wrapping_add((idx as u64).wrapping_mul(6364136223846793005))
        .wrapping_add(1442695040888963407);
    for value in values.iter_mut().skip(1) {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        *value = ((state >> 40) as f32 / (1u64 << 24) as f32) * 2.0 - 1.0;
    }
    values[0] = 1.0;
    let target_state = seed.wrapping_add((idx as u64).wrapping_mul(31));
    CalibrationSample {
        features: FeatureVector::new(values),
        target_u: ((target_state % 1000) as f32) / 1000.0,
        target_v: (((target_state / 1000) % 1000) as f32) / 1000.0,
        weight: if idx % 7 == 0 { 0.0 } else { 0.5 + ((idx % 5) as f32) * 0.1 },
        point_index: idx % 4,
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(12))]

    #[test]
    fn ridge_fit_never_panics_and_produces_finite_predictions(seed in any::<u64>(), count in 1usize..=40) {
        let samples: Vec<CalibrationSample> = (0..count).map(|i| sample_for(seed, i)).collect();
        let options = FitOptions { lambda_candidates: vec![1e-2], outlier_mad_threshold: 4.0, max_refits: 1 };
        match fit_ridge(&samples, &options) {
            Ok(fit) => {
                prop_assert!(fit.lambda.is_finite() && fit.lambda > 0.0);
                prop_assert_eq!(fit.weights_u.len(), heimdall_core::calibration::POLY_TERMS);
                prop_assert_eq!(fit.weights_v.len(), heimdall_core::calibration::POLY_TERMS);
                prop_assert!(fit.weights_u.iter().all(|v| v.is_finite()));
                let (u, v) = fit.predict_uv(&sample_for(seed ^ 0xFFFF, 99).features);
                prop_assert!(u.is_finite() && v.is_finite());
            }
            Err(err) => {
                // Only valid failure mode for this generator is "no usable samples".
                prop_assert!(matches!(err, heimdall_core::calibration::CalibrationError::NoUsableSamples));
            }
        }
    }
}
