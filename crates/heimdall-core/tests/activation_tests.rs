//! Activation FSM conformance tests (`docs/01-architecture.md` §6, `docs/05` §5–8).

use heimdall_core::session::{
    ActivationEffect, ActivationEvent, ActivationFsm, ActivationTiming, ArmSource, DisarmReason,
    PermitDenial, SessionEpoch, SessionState, Transition,
};

fn fsm() -> ActivationFsm {
    ActivationFsm::new(ActivationTiming::default())
}

fn effects_contain(effects: &[ActivationEffect], target: &ActivationEffect) -> bool {
    effects.iter().any(|e| e == target)
}

fn effect_index(effects: &[ActivationEffect], target: &ActivationEffect) -> Option<usize> {
    effects.iter().position(|e| e == target)
}

fn arm_and_lock(device: &mut ActivationFsm, now: u64) -> Transition {
    let arm = device.handle(
        ActivationEvent::ArmRequested { source: ArmSource::Chord, chord_keys_down: false },
        now,
    );
    assert_eq!(arm.to, SessionState::Arming);
    device.handle(ActivationEvent::FaceLocked { calibration_valid: true }, now + 100)
}

#[test]
fn initial_state_is_disarmed_epoch_zero() {
    let device = fsm();
    assert_eq!(device.state(), SessionState::Disarmed);
    assert_eq!(device.epoch(), SessionEpoch(0));
    assert!(device.arm_started_ms().is_none());
    assert!(device.tracking_started_ms().is_none());
}

#[test]
fn disarmed_ignores_non_arm_events() {
    let mut device = fsm();
    for event in [
        ActivationEvent::Tick,
        ActivationEvent::FaceLost,
        ActivationEvent::FaceReacquired,
        ActivationEvent::CameraClosed,
        ActivationEvent::CalibrationCompleted { accepted: true },
        ActivationEvent::SessionLocked,
        ActivationEvent::CameraFailed { message: "x".into() },
    ] {
        let t = device.handle(event, 500);
        assert!(!t.changed);
        assert!(t.effects.is_empty());
        assert_eq!(device.state(), SessionState::Disarmed);
        assert_eq!(device.epoch(), SessionEpoch(0));
    }
}

#[test]
fn arm_request_opens_camera_bumps_epoch_and_emits_state() {
    let mut device = fsm();
    let t = device.handle(
        ActivationEvent::ArmRequested { source: ArmSource::Chord, chord_keys_down: false },
        1_000,
    );
    assert!(t.changed);
    assert_eq!(t.from, SessionState::Disarmed);
    assert_eq!(t.to, SessionState::Arming);
    assert_eq!(t.epoch, SessionEpoch(1));
    assert!(effects_contain(&t.effects, &ActivationEffect::OpenCamera));
    assert!(effects_contain(&t.effects, &ActivationEffect::StartInference));
    assert_eq!(
        t.effects.last(),
        Some(&ActivationEffect::EmitState { state: SessionState::Arming, epoch: t.epoch })
    );
    assert_eq!(device.arm_started_ms(), Some(1_000));
    assert!(t.disarm_reason.is_none());
}

#[test]
fn arming_waits_for_chord_release_before_tracking() {
    let mut device = fsm();
    let arm = device.handle(
        ActivationEvent::ArmRequested { source: ArmSource::Chord, chord_keys_down: true },
        1_000,
    );
    assert_eq!(arm.to, SessionState::Arming);
    assert!(device.chord_keys_down());

    let locked = device.handle(ActivationEvent::FaceLocked { calibration_valid: true }, 1_100);
    assert!(!locked.changed);
    assert_eq!(device.state(), SessionState::Arming);
    assert!(device.face_locked());

    let released = device.handle(ActivationEvent::ChordKeysChanged { down: false }, 1_200);
    assert!(released.changed);
    assert_eq!(released.to, SessionState::Tracking);
    assert_eq!(released.epoch, SessionEpoch(2));
    assert!(effects_contain(&released.effects, &ActivationEffect::EnterTracking));
    assert!(effects_contain(&released.effects, &ActivationEffect::ResumePointer));
    assert_eq!(device.tracking_started_ms(), Some(1_200));
}

#[test]
fn arming_with_invalid_calibration_enters_calibrating() {
    let mut device = fsm();
    let arm = device.handle(
        ActivationEvent::ArmRequested { source: ArmSource::Chord, chord_keys_down: false },
        1_000,
    );
    assert_eq!(arm.to, SessionState::Arming);
    let locked = device.handle(ActivationEvent::FaceLocked { calibration_valid: false }, 1_100);
    assert_eq!(locked.to, SessionState::Calibrating);
    assert!(effects_contain(&locked.effects, &ActivationEffect::ShowCalibration));

    // Rejected calibration keeps the session in Calibrating for a retry.
    let rejected = device.handle(ActivationEvent::CalibrationCompleted { accepted: false }, 1_200);
    assert!(!rejected.changed);
    assert_eq!(device.state(), SessionState::Calibrating);

    let accepted = device.handle(ActivationEvent::CalibrationCompleted { accepted: true }, 1_300);
    assert_eq!(accepted.to, SessionState::Tracking);
    assert!(effects_contain(&accepted.effects, &ActivationEffect::HideCalibration));
    assert!(effects_contain(&accepted.effects, &ActivationEffect::EnterTracking));
    assert_eq!(device.tracking_started_ms(), Some(1_300));
}

#[test]
fn calibrating_abort_disarms() {
    let mut device = fsm();
    device.handle(
        ActivationEvent::ArmRequested { source: ArmSource::Chord, chord_keys_down: false },
        1_000,
    );
    device.handle(ActivationEvent::FaceLocked { calibration_valid: false }, 1_100);
    let aborted = device.handle(ActivationEvent::CalibrationAborted, 1_200);
    assert_eq!(aborted.to, SessionState::Disarming);
    assert_eq!(aborted.disarm_reason, Some(DisarmReason::CalibrationAborted));
}

#[test]
fn arm_timeout_disarms_with_ordered_effects() {
    let mut device = fsm();
    device.handle(
        ActivationEvent::ArmRequested { source: ArmSource::Chord, chord_keys_down: false },
        1_000,
    );
    let early = device.advance(2_499);
    assert!(!early.changed);
    let timeout = device.advance(2_500);
    assert!(timeout.changed);
    assert_eq!(timeout.to, SessionState::Disarming);
    assert_eq!(timeout.disarm_reason, Some(DisarmReason::ArmTimeout));
    assert_eq!(
        timeout.effects.last(),
        Some(&ActivationEffect::EmitState { state: SessionState::Disarming, epoch: timeout.epoch })
    );
    // Disarm ordering: cancel intents -> injector idle -> hide overlay -> stop capture -> close camera.
    let cancel = effect_index(&timeout.effects, &ActivationEffect::CancelIntents).unwrap();
    let idle = effect_index(&timeout.effects, &ActivationEffect::EnsureInjectorIdle).unwrap();
    let hide = effect_index(&timeout.effects, &ActivationEffect::HideOverlay).unwrap();
    let stop = effect_index(&timeout.effects, &ActivationEffect::StopInference).unwrap();
    let close = effect_index(&timeout.effects, &ActivationEffect::CloseCamera).unwrap();
    assert!(cancel < idle && idle < hide && hide < stop && stop < close);

    let done = device.handle(ActivationEvent::CameraClosed, 2_600);
    assert_eq!(done.to, SessionState::Disarmed);
    assert!(device.arm_started_ms().is_none());
    assert_eq!(device.state(), SessionState::Disarmed);
}

#[test]
fn injection_permit_enforces_state_epoch_grace_and_modifiers() {
    let mut device = fsm();
    // Not tracking.
    let permit = device.injection_permit(1_000, device.epoch(), false);
    assert!(!permit.allowed());
    assert_eq!(permit.denial(), Some(PermitDenial::NotTracking));

    let tracking = arm_and_lock(&mut device, 1_000);
    assert_eq!(tracking.to, SessionState::Tracking);
    let epoch = device.epoch();
    let started = 1_100;

    // Grace period: 400 ms default.
    let early = device.injection_permit(started + 399, epoch, false);
    assert!(!early.allowed());
    assert_eq!(early.denial(), Some(PermitDenial::GracePeriod));
    let ok = device.injection_permit(started + 400, epoch, false);
    assert!(ok.allowed());
    assert_eq!(ok.denial(), None);

    // Stale epoch is rejected even when all other predicates hold.
    let stale = SessionEpoch(epoch.0.saturating_sub(1));
    let denied = device.injection_permit(started + 500, stale, false);
    assert!(!denied.allowed());
    assert_eq!(denied.denial(), Some(PermitDenial::EpochMismatch));

    // Physically held chord modifiers block injection.
    let mods = device.injection_permit(started + 500, epoch, true);
    assert!(!mods.allowed());
    assert_eq!(mods.denial(), Some(PermitDenial::ChordModifiersDown));

    // FSM-recorded chord keys down also block injection.
    device.handle(ActivationEvent::ChordKeysChanged { down: true }, started + 600);
    assert!(!device.injection_permit(started + 650, epoch, false).allowed());
    device.handle(ActivationEvent::ChordKeysChanged { down: false }, started + 700);
    assert!(device.injection_permit(started + 750, epoch, false).allowed());
}

#[test]
fn face_lost_pauses_and_reacquires_with_fresh_grace() {
    let mut device = fsm();
    arm_and_lock(&mut device, 1_000);
    let paused = device.handle(ActivationEvent::FaceLost, 2_000);
    assert_eq!(paused.to, SessionState::Paused);
    assert!(effects_contain(&paused.effects, &ActivationEffect::PausePointer));
    assert!(effects_contain(&paused.effects, &ActivationEffect::CancelIntents));
    assert_eq!(device.paused_at_ms(), Some(2_000));
    assert!(!device.injection_permit(2_100, device.epoch(), false).allowed());

    let resumed = device.handle(ActivationEvent::FaceReacquired, 3_000);
    assert_eq!(resumed.to, SessionState::Tracking);
    assert!(effects_contain(&resumed.effects, &ActivationEffect::ResumePointer));
    assert_eq!(device.paused_at_ms(), None);
    // Grace restarts after resuming.
    let epoch = device.epoch();
    assert_eq!(
        device.injection_permit(3_100, epoch, false).denial(),
        Some(PermitDenial::GracePeriod)
    );
    assert!(device.injection_permit(3_400, epoch, false).allowed());
}

#[test]
fn face_lost_timeout_disarms() {
    let mut device = fsm();
    arm_and_lock(&mut device, 1_000);
    device.handle(ActivationEvent::FaceLost, 2_000);
    assert!(!device.advance(11_999).changed);
    let timeout = device.advance(12_000);
    assert_eq!(timeout.to, SessionState::Disarming);
    assert_eq!(timeout.disarm_reason, Some(DisarmReason::FaceLostTimeout));
}

#[test]
fn arm_request_while_armed_cancels_or_toggles_off() {
    // Cancel during Arming.
    let mut arming = fsm();
    arming.handle(
        ActivationEvent::ArmRequested { source: ArmSource::Chord, chord_keys_down: false },
        1_000,
    );
    let cancel = arming.handle(
        ActivationEvent::ArmRequested { source: ArmSource::Chord, chord_keys_down: false },
        1_100,
    );
    assert_eq!(cancel.to, SessionState::Disarming);
    assert_eq!(cancel.disarm_reason, Some(DisarmReason::ToggleChord));

    // Toggle off during Tracking.
    let mut tracking = fsm();
    arm_and_lock(&mut tracking, 1_000);
    let toggle = tracking.handle(
        ActivationEvent::ArmRequested { source: ArmSource::Chord, chord_keys_down: false },
        1_500,
    );
    assert_eq!(toggle.to, SessionState::Disarming);
    assert_eq!(toggle.disarm_reason, Some(DisarmReason::ToggleChord));

    // Toggle off during Calibrating.
    let mut calibrating = fsm();
    calibrating.handle(
        ActivationEvent::ArmRequested { source: ArmSource::Chord, chord_keys_down: false },
        1_000,
    );
    calibrating.handle(ActivationEvent::FaceLocked { calibration_valid: false }, 1_050);
    let toggle = calibrating.handle(
        ActivationEvent::ArmRequested { source: ArmSource::Chord, chord_keys_down: false },
        1_100,
    );
    assert_eq!(toggle.to, SessionState::Disarming);
    assert_eq!(toggle.disarm_reason, Some(DisarmReason::ToggleChord));
}

#[test]
fn disarm_triggers_map_to_reasons_from_tracking() {
    let cases = [
        (ActivationEvent::SessionLocked, DisarmReason::SessionLocked),
        (ActivationEvent::Suspended, DisarmReason::Suspend),
        (ActivationEvent::DisplayChanged, DisarmReason::DisplayChanged),
        (ActivationEvent::PermissionRevoked, DisarmReason::PermissionRevoked),
        (ActivationEvent::CameraUnplugged, DisarmReason::CameraUnplugged),
        (
            ActivationEvent::DisarmRequested { reason: DisarmReason::CancelKey },
            DisarmReason::CancelKey,
        ),
        (
            ActivationEvent::DisarmRequested { reason: DisarmReason::TrayStop },
            DisarmReason::TrayStop,
        ),
        (
            ActivationEvent::DisarmRequested { reason: DisarmReason::MouseOverride },
            DisarmReason::MouseOverride,
        ),
    ];
    for (event, expected) in cases {
        let mut device = fsm();
        arm_and_lock(&mut device, 1_000);
        let t = device.handle(event, 2_000);
        assert_eq!(t.to, SessionState::Disarming, "expected disarm for {expected:?}");
        assert_eq!(t.disarm_reason, Some(expected));
        assert!(effects_contain(&t.effects, &ActivationEffect::CloseCamera));
        assert!(effects_contain(&t.effects, &ActivationEffect::CancelIntents));
    }
}

#[test]
fn disarming_only_completes_on_camera_closed() {
    let mut device = fsm();
    arm_and_lock(&mut device, 1_000);
    let disarm =
        device.handle(ActivationEvent::DisarmRequested { reason: DisarmReason::CancelKey }, 2_000);
    assert_eq!(disarm.to, SessionState::Disarming);
    let epoch = device.epoch();
    for event in [
        ActivationEvent::Tick,
        ActivationEvent::DisarmRequested { reason: DisarmReason::TrayStop },
        ActivationEvent::FaceLost,
    ] {
        let ignored = device.handle(event, 2_100);
        assert!(!ignored.changed);
        assert_eq!(device.epoch(), epoch);
    }
    let done = device.handle(ActivationEvent::CameraClosed, 2_200);
    assert_eq!(done.to, SessionState::Disarmed);
    assert!(done.epoch.0 > epoch.0);
}

#[test]
fn fault_path_notifies_and_resolves() {
    let mut device = fsm();
    device.handle(
        ActivationEvent::ArmRequested { source: ArmSource::Chord, chord_keys_down: false },
        1_000,
    );
    let fault =
        device.handle(ActivationEvent::CameraFailed { message: "camera busy".into() }, 1_100);
    assert_eq!(fault.to, SessionState::Fault);
    assert!(effects_contain(&fault.effects, &ActivationEffect::NotifyError("camera busy".into())));
    assert!(effects_contain(&fault.effects, &ActivationEffect::CloseCamera));
    assert_eq!(device.fault_message(), Some("camera busy"));

    // Armed requests are ignored in Fault.
    let ignored = device.handle(
        ActivationEvent::ArmRequested { source: ArmSource::Chord, chord_keys_down: false },
        1_200,
    );
    assert!(!ignored.changed);
    assert_eq!(device.state(), SessionState::Fault);

    let resolved = device.handle(ActivationEvent::FaultResolved, 1_300);
    assert_eq!(resolved.to, SessionState::Disarmed);
    assert!(device.fault_message().is_none());
}

#[test]
fn injector_failure_enters_fault() {
    let mut device = fsm();
    arm_and_lock(&mut device, 1_000);
    let fault = device
        .handle(ActivationEvent::InjectorFailed { message: "SendInput failed".into() }, 2_000);
    assert_eq!(fault.to, SessionState::Fault);
    assert!(effects_contain(
        &fault.effects,
        &ActivationEffect::NotifyError("SendInput failed".into())
    ));
}

#[test]
fn disarm_reason_priorities_are_ordered() {
    assert!(DisarmReason::InternalFault.priority() < DisarmReason::SessionLocked.priority());
    assert!(DisarmReason::InjectorFailure.priority() < DisarmReason::Suspend.priority());
    assert!(DisarmReason::SessionLocked.priority() < DisarmReason::CameraUnplugged.priority());
    assert!(DisarmReason::CameraUnplugged.priority() < DisarmReason::CancelKey.priority());
    assert!(DisarmReason::CancelKey.priority() < DisarmReason::ToggleChord.priority());
    assert!(DisarmReason::HoldReleased.priority() < DisarmReason::TrayStop.priority());
    assert!(DisarmReason::MouseOverride.priority() < DisarmReason::FaceLostTimeout.priority());
    assert_eq!(DisarmReason::ArmTimeout.priority(), DisarmReason::FaceLostTimeout.priority());
}

#[test]
fn epoch_helpers() {
    let epoch = SessionEpoch::initial();
    assert!(epoch.is_current(SessionEpoch(0)));
    assert!(!epoch.is_current(SessionEpoch(1)));
    assert_eq!(epoch.next(), SessionEpoch(1));
}

#[test]
fn arm_grace_elapsed_helper() {
    let mut device = fsm();
    arm_and_lock(&mut device, 1_000);
    assert!(!device.arm_grace_elapsed(1_499));
    assert!(device.arm_grace_elapsed(1_500));
}
