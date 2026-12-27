//! Guided blink setup routine tests (baseline → long-blink trials → wink
//! trials → thresholds/profile), including dwell-only and failure paths.

use heimdall_app::blink_setup::{BlinkSetup, BlinkSetupEvent, BlinkSetupParams, BlinkSetupPhase};

fn feed(
    setup: &mut BlinkSetup,
    ts: &mut u64,
    frames: u64,
    left: f32,
    right: f32,
    events: &mut Vec<BlinkSetupEvent>,
) {
    for _ in 0..frames {
        events.extend(setup.update(*ts, Some(left), Some(right), true));
        *ts += 10;
    }
}

fn run_closure(
    setup: &mut BlinkSetup,
    ts: &mut u64,
    duration_ms: u64,
    left: bool,
    right: bool,
    events: &mut Vec<BlinkSetupEvent>,
) {
    feed(setup, ts, 1, 0.0, 0.0, events);
    feed(
        setup,
        ts,
        (duration_ms / 10).max(1),
        if left { 1.0 } else { 0.0 },
        if right { 1.0 } else { 0.0 },
        events,
    );
    // Reopen and wait long enough for join-gap finalisation + classification.
    feed(setup, ts, 26, 0.0, 0.0, events);
}

fn run_baseline(
    setup: &mut BlinkSetup,
    ts: &mut u64,
    events: &mut Vec<BlinkSetupEvent>,
    natural_blinks: &[(u64, u64)],
) {
    while setup.phase() == BlinkSetupPhase::Baseline && *ts < 30_000 {
        let in_blink = natural_blinks.iter().any(|(start, end)| *ts >= *start && *ts <= *end);
        let score = if in_blink { 1.0 } else { 0.0 };
        events.extend(setup.update(*ts, Some(score), Some(score), true));
        *ts += 10;
    }
}

#[test]
fn full_routine_produces_profile_and_passes_wink() {
    let mut setup = BlinkSetup::new(BlinkSetupParams::default());
    let mut events = setup.start(0);
    assert_eq!(setup.phase(), BlinkSetupPhase::Baseline);
    assert!(matches!(
        events.first(),
        Some(BlinkSetupEvent::PhaseChanged { phase: BlinkSetupPhase::Baseline, .. })
    ));

    let mut ts = 0u64;
    // Baseline natural blinks at 1.2 s, 3.1 s and 4.4 s (both eyes).
    run_baseline(&mut setup, &mut ts, &mut events, &[(1200, 1340), (3100, 3250), (4400, 4520)]);
    assert_eq!(
        setup.phase(),
        BlinkSetupPhase::LongBlinkTrials,
        "baseline should complete after 5 s"
    );
    assert!(events.iter().any(|e| matches!(
        e,
        BlinkSetupEvent::PhaseChanged { phase: BlinkSetupPhase::LongBlinkTrials, .. }
    )));

    // Three intentional long-blink trials (~650 ms).
    for _ in 0..3 {
        run_closure(&mut setup, &mut ts, 650, true, true, &mut events);
    }
    assert_eq!(setup.phase(), BlinkSetupPhase::WinkTrials);

    // Three clean left-eye winks (~420 ms).
    for _ in 0..3 {
        run_closure(&mut setup, &mut ts, 420, true, false, &mut events);
    }
    assert_eq!(setup.phase(), BlinkSetupPhase::Done);
    assert!(setup.is_done());
    assert!(setup.failure().is_none());

    let completed = events
        .iter()
        .find_map(|e| match e {
            BlinkSetupEvent::Completed { dwell_only, wink_passed, intent_blink_min_ms, .. } => {
                Some((*dwell_only, *wink_passed, *intent_blink_min_ms))
            }
            _ => None,
        })
        .expect("Completed event");
    assert!(!completed.0, "dwell_only should be false for comfortable 650 ms trials");
    assert!(completed.1, "clean winks should pass");
    assert!((450..=600).contains(&completed.2), "threshold {}", completed.2);

    let profile = setup.result().expect("profile produced");
    assert_eq!(profile.thresholds.intent_blink_min_ms, completed.2);
    assert!(profile.wink_passed);
    assert!(!profile.dwell_only);
    assert_eq!(profile.trial_durations_ms.len(), 3);
    assert!(profile.natural_blink_median_ms.unwrap() >= 120);
    assert!(profile.natural_blink_p99_ms.unwrap() >= 120);
    let trial_events = events
        .iter()
        .filter(|e| {
            matches!(
                e,
                BlinkSetupEvent::TrialCompleted {
                    phase: BlinkSetupPhase::LongBlinkTrials,
                    accepted: true,
                    ..
                }
            )
        })
        .count();
    assert_eq!(trial_events, 3);
    let wink_events = events
        .iter()
        .filter(|e| {
            matches!(
                e,
                BlinkSetupEvent::TrialCompleted {
                    phase: BlinkSetupPhase::WinkTrials,
                    accepted: true,
                    ..
                }
            )
        })
        .count();
    assert_eq!(wink_events, 3);
}

#[test]
fn short_trials_recommend_dwell_only_and_skip_wink_when_disabled() {
    let params = BlinkSetupParams {
        baseline_ms: 1_000,
        long_blink_trials: 3,
        wink_trials: 3,
        enable_wink: false,
        ..BlinkSetupParams::default()
    };
    let mut setup = BlinkSetup::new(params);
    let mut events = setup.start(0);
    let mut ts = 0u64;
    run_baseline(&mut setup, &mut ts, &mut events, &[]);
    assert_eq!(setup.phase(), BlinkSetupPhase::LongBlinkTrials);

    for _ in 0..3 {
        run_closure(&mut setup, &mut ts, 320, true, true, &mut events);
    }
    assert_eq!(setup.phase(), BlinkSetupPhase::Done);
    assert!(setup.is_done());

    let completed = events
        .iter()
        .find_map(|e| match e {
            BlinkSetupEvent::Completed { dwell_only, wink_passed, intent_blink_min_ms, .. } => {
                Some((*dwell_only, *wink_passed, *intent_blink_min_ms))
            }
            _ => None,
        })
        .expect("Completed event");
    assert!(completed.0, "short 320 ms trials should recommend dwell-only");
    assert!(!completed.1, "wink disabled must not report wink_passed");
    assert_eq!(completed.2, 350, "threshold clamps to the 350 ms floor");

    let profile = setup.result().expect("profile");
    assert!(profile.dwell_only);
    assert!(!profile.wink_passed);
    assert_eq!(profile.thresholds.intent_blink_min_ms, 350);
    assert!(profile.natural_blink_median_ms.is_none());
    assert!(profile.natural_blink_p99_ms.is_none());
}

#[test]
fn both_eye_closure_during_wink_phase_fails_wink() {
    let params = BlinkSetupParams {
        baseline_ms: 1_000,
        long_blink_trials: 1,
        wink_trials: 1,
        enable_wink: true,
        ..BlinkSetupParams::default()
    };
    let mut setup = BlinkSetup::new(params);
    let mut events = setup.start(0);
    let mut ts = 0u64;
    run_baseline(&mut setup, &mut ts, &mut events, &[]);
    run_closure(&mut setup, &mut ts, 600, true, true, &mut events);
    assert_eq!(setup.phase(), BlinkSetupPhase::WinkTrials);

    // User blinks both eyes instead of winking.
    run_closure(&mut setup, &mut ts, 600, true, true, &mut events);
    assert_eq!(setup.phase(), BlinkSetupPhase::Done);

    let failed_trial = events.iter().any(|e| {
        matches!(
            e,
            BlinkSetupEvent::TrialCompleted {
                phase: BlinkSetupPhase::WinkTrials,
                accepted: false,
                ..
            }
        )
    });
    assert!(failed_trial, "both-eye closure must fail the wink trial");
    let profile = setup.result().expect("profile");
    assert!(!profile.wink_passed);
    let completed_wink =
        events.iter().any(|e| matches!(e, BlinkSetupEvent::Completed { wink_passed: false, .. }));
    assert!(completed_wink);
}

#[test]
fn abort_and_idle_behavior() {
    let mut idle = BlinkSetup::new(BlinkSetupParams::default());
    assert_eq!(idle.phase(), BlinkSetupPhase::Idle);
    assert!(idle.update(100, Some(1.0), Some(1.0), true).is_empty());
    assert_eq!(idle.phase(), BlinkSetupPhase::Idle);

    let mut setup = BlinkSetup::new(BlinkSetupParams::default());
    let _ = setup.start(0);
    setup.abort();
    assert_eq!(setup.phase(), BlinkSetupPhase::Done);
    assert!(setup.is_done());
    assert_eq!(setup.failure(), Some("blink setup aborted"));
    assert!(setup.result().is_none());
    assert!(setup.update(100, Some(0.0), Some(0.0), true).is_empty());
}

#[test]
fn unobserved_frames_do_not_advance_detection() {
    let mut setup = BlinkSetup::new(BlinkSetupParams::default());
    let _ = setup.start(0);
    let mut events = Vec::new();
    // Frames with no observation are ignored by the detector but time still passes.
    for i in 0..120u64 {
        events.extend(setup.update(i * 10, None, None, false));
    }
    assert_eq!(setup.phase(), BlinkSetupPhase::Baseline);
    assert!(setup.result().is_none());
}
