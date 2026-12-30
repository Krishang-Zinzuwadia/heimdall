//! Calibration flow tests: framing, training grid, retries, fit, validation,
//! outcome profile and failure/abort paths.

use heimdall_app::calibration_flow::{
    training_grid, validation_grid, CalibrationEvent, CalibrationFlow, CalibrationParams,
    CalibrationPhase,
};
use heimdall_app::sim::encode_features;
use heimdall_core::calibration::{
    CameraRef, GridSpec, ModelRef, ProfileStatus, ValidationStatus, FEATURE_VERSION,
};
use heimdall_core::session::SessionEpoch;
use heimdall_core::tracker::DisplayRect;
use heimdall_vision::{EyeClosureSignal, FrameQuality, GazeSample, SampleDropReason, VisionOutput};

const EPOCH: SessionEpoch = SessionEpoch(1);

fn params() -> CalibrationParams {
    CalibrationParams::new(
        "0",
        DisplayRect { id: 0, x: 0.0, y: 0.0, w: 1920.0, h: 1080.0 },
        1.0,
        38.0,
        ModelRef { id: "synthetic".into(), version: "0".into() },
        CameraRef { name: "synthetic".into(), id: "synthetic".into() },
        "sha256:test",
    )
}

fn gaze_output(ts: u64, u: f32, v: f32) -> VisionOutput {
    let sample = GazeSample {
        epoch: EPOCH,
        frame_index: ts / 33,
        ts_ms: ts,
        features: encode_features(u, v),
        confidence: 0.95,
    };
    VisionOutput {
        epoch: EPOCH,
        frame_index: ts / 33,
        ts_ms: ts,
        face_present: true,
        sample: Some(sample),
        blink: EyeClosureSignal::both(0.0),
        quality: FrameQuality::ok(),
        drop_reason: None,
        confidence: 0.95,
    }
}

fn face_only(ts: u64) -> VisionOutput {
    VisionOutput {
        epoch: EPOCH,
        frame_index: ts / 33,
        ts_ms: ts,
        face_present: true,
        sample: None,
        blink: EyeClosureSignal::both(0.0),
        quality: FrameQuality::ok(),
        drop_reason: Some(SampleDropReason::LowConfidence),
        confidence: 0.5,
    }
}

fn low_light_face(ts: u64) -> VisionOutput {
    let mut quality = FrameQuality::ok();
    quality.low_light = true;
    VisionOutput {
        epoch: EPOCH,
        frame_index: ts / 33,
        ts_ms: ts,
        face_present: true,
        sample: None,
        blink: EyeClosureSignal::both(0.0),
        quality,
        drop_reason: Some(SampleDropReason::LowLight),
        confidence: 0.2,
    }
}

fn no_face(ts: u64) -> VisionOutput {
    VisionOutput {
        epoch: EPOCH,
        frame_index: ts / 33,
        ts_ms: ts,
        face_present: false,
        sample: None,
        blink: EyeClosureSignal::default(),
        quality: FrameQuality::ok(),
        drop_reason: Some(SampleDropReason::NoFace),
        confidence: 0.0,
    }
}

fn drive_to_training(flow: &mut CalibrationFlow, ts: &mut u64, events: &mut Vec<CalibrationEvent>) {
    while flow.phase() == CalibrationPhase::Framing && *ts < 20_000 {
        events.extend(flow.update(&face_only(*ts)));
        *ts += 33;
    }
    assert_eq!(flow.phase(), CalibrationPhase::Training);
}

#[test]
fn training_and_validation_grids() {
    let grid = training_grid(GridSpec::default());
    assert_eq!(grid.len(), 9);
    assert_eq!(grid[0], (0.5, 0.5), "centre point first");
    for corner in [(0.1, 0.1), (0.9, 0.1), (0.1, 0.9), (0.9, 0.9)] {
        assert!(grid
            .iter()
            .any(|p| (p.0 - corner.0).abs() < 1e-4 && (p.1 - corner.1).abs() < 1e-4));
    }
    // No duplicate points in the grid.
    let mut sorted = grid.clone();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
    sorted.dedup();
    assert_eq!(sorted.len(), 9);

    let sixteen = training_grid(GridSpec { cols: 4, rows: 4, margin: 0.1 });
    assert_eq!(sixteen.len(), 16);
    let mut unique = sixteen.clone();
    unique.sort_by(|a, b| a.partial_cmp(b).unwrap());
    unique.dedup();
    assert_eq!(unique.len(), 16);
    // First point is the one nearest the centre.
    let first = sixteen[0];
    let centre_dist = ((first.0 - 0.5).powi(2) + (first.1 - 0.5).powi(2)).sqrt();
    assert!(centre_dist < 0.2, "first point {first:?} not near centre");

    let validation = validation_grid();
    assert_eq!(validation.len(), 9);
    for (u, v) in &validation {
        assert!(*u > 0.0 && *u < 1.0 && *v > 0.0 && *v < 1.0);
    }
}

#[test]
fn five_by_five_grid_covers_screen_with_unique_points() {
    let grid = training_grid(GridSpec { cols: 5, rows: 5, margin: 0.08 });
    assert_eq!(grid.len(), 25);
    assert_eq!(grid[0], (0.5, 0.5), "centre point first");
    for corner in [(0.08, 0.08), (0.92, 0.08), (0.08, 0.92), (0.92, 0.92)] {
        assert!(
            grid.iter().any(|p| (p.0 - corner.0).abs() < 1e-4 && (p.1 - corner.1).abs() < 1e-4),
            "missing corner {corner:?}"
        );
    }
    let mut unique = grid.clone();
    unique.sort_by(|a, b| a.partial_cmp(b).unwrap());
    unique.dedup();
    assert_eq!(unique.len(), 25);
    for (u, v) in &grid {
        assert!(*u >= 0.08 - 1e-4 && *u <= 0.92 + 1e-4);
        assert!(*v >= 0.08 - 1e-4 && *v <= 0.92 + 1e-4);
    }
}

#[test]
fn capture_hint_marks_collect_windows() {
    let mut flow = CalibrationFlow::new(params());
    let mut ts = 0u64;
    let mut events = Vec::new();
    drive_to_training(&mut flow, &mut ts, &mut events);
    // Before the first point starts there is no collect window.
    assert!(flow.capture_hint(ts).is_none());

    // Feed frames until the first point starts, then cross the settle window.
    let mut point_start = None;
    while point_start.is_none() && ts < 40_000 {
        for event in flow.update(&gaze_output(ts, 0.5, 0.5)) {
            if let CalibrationEvent::PointStarted { ts_ms, .. } = event {
                if point_start.is_none() {
                    point_start = Some(ts_ms);
                }
            }
        }
        ts += 33;
    }
    let start = point_start.expect("training point never started");
    // settle_ms default is 300 in CalibrationParams::new; params() keeps it.
    assert!(flow.capture_hint(start + 100).is_none(), "before settle window");
    let hint = flow.capture_hint(start + 400).expect("inside collect window");
    assert_eq!(hint, (CalibrationPhase::Training, 0));
    // After the window ends the hint clears.
    assert!(flow.capture_hint(start + 2_000).is_none(), "after collect window");
}

#[test]
fn full_calibration_flow_produces_valid_profile() {
    let mut flow = CalibrationFlow::new(params());
    assert_eq!(flow.phase(), CalibrationPhase::Framing);
    let mut events = Vec::new();
    let mut ts = 0u64;
    let mut guard = 0u32;
    let mut targets_seen = Vec::new();
    while !flow.is_finished() && guard < 8_000 {
        let output = match flow.current_target() {
            Some((u, v)) => {
                targets_seen.push((u, v));
                gaze_output(ts, u, v)
            }
            None => face_only(ts),
        };
        events.extend(flow.update(&output));
        ts += 33;
        guard += 1;
    }
    assert!(flow.is_finished(), "flow did not complete within guard");
    assert!(flow.failure().is_none(), "unexpected failure: {:?}", flow.failure());

    let outcome = flow.outcome_cloned().expect("successful calibration outcome");
    assert_eq!(outcome.validation.status, ValidationStatus::Pass);
    assert!(outcome.validation.median_deg < 0.5, "median {}", outcome.validation.median_deg);
    assert!(outcome.validation.p90_deg < 0.5, "p90 {}", outcome.validation.p90_deg);
    // Frame-wise validation: the metric counts per-frame errors, so a
    // validation dot contributes all of its settled frames.
    assert!(
        outcome.validation.sample_count >= 9,
        "sample_count {}",
        outcome.validation.sample_count
    );

    let profile = &outcome.profile;
    assert_eq!(profile.layout_fingerprint, "sha256:test");
    assert_eq!(profile.feature_version, FEATURE_VERSION);
    assert_eq!(profile.status, ProfileStatus::Valid);
    assert_eq!(profile.mapping.displays.len(), 1);
    assert_eq!(profile.mapping.displays[0].display_id, "0");
    assert_eq!(profile.mapping.displays[0].weights_u.len(), 210);
    assert_eq!(profile.mapping.displays[0].weights_v.len(), 210);
    assert_eq!(profile.mapping.displays[0].validation.status, ValidationStatus::Pass);
    assert_eq!(profile.feature_stats.mean.len(), 19);
    assert!(profile.created_at.ends_with('Z'));

    // Phase sequence.
    let phases: Vec<CalibrationPhase> = events
        .iter()
        .filter_map(|e| match e {
            CalibrationEvent::PhaseChanged { phase, .. } => Some(*phase),
            _ => None,
        })
        .collect();
    assert_eq!(
        phases,
        vec![CalibrationPhase::Training, CalibrationPhase::Fitting, CalibrationPhase::Validating]
    );
    assert!(events
        .iter()
        .any(|e| matches!(e, CalibrationEvent::FitCompleted { lambda, .. } if *lambda > 0.0)));
    assert!(events
        .iter()
        .any(|e| matches!(e, CalibrationEvent::Completed { status: ValidationStatus::Pass, .. })));
    assert!(events.iter().any(|e| matches!(e, CalibrationEvent::FramingProgress { .. })));

    // Point events: 9 training + 5 validation, centre first then validation grid.
    let started: Vec<(CalibrationPhase, usize, usize, f32, f32)> = events
        .iter()
        .filter_map(|e| match e {
            CalibrationEvent::PointStarted { phase, index, total, u, v, .. } => {
                Some((*phase, *index, *total, *u, *v))
            }
            _ => None,
        })
        .collect();
    let training: Vec<_> =
        started.iter().filter(|(phase, ..)| *phase == CalibrationPhase::Training).collect();
    let validating: Vec<_> =
        started.iter().filter(|(phase, ..)| *phase == CalibrationPhase::Validating).collect();
    assert_eq!(training.len(), 9);
    assert_eq!(validating.len(), 9);
    assert_eq!((training[0].1, training[0].2), (0, 9));
    assert_eq!((training[0].3, training[0].4), (0.5, 0.5));
    assert_eq!((validating[0].1, validating[0].2), (0, 9));
    assert_eq!((validating[0].3, validating[0].4), validation_grid()[0]);

    let completed_training = events
        .iter()
        .filter(|e| {
            matches!(e, CalibrationEvent::PointCompleted { phase: CalibrationPhase::Training, .. })
        })
        .count();
    assert_eq!(completed_training, 9);
    assert!(targets_seen.len() >= 14);
}

#[test]
fn point_timing_ignores_settle_period_and_retries_on_sparse_samples() {
    let mut flow = CalibrationFlow::new(params());
    let mut events = Vec::new();
    let mut ts = 0u64;
    drive_to_training(&mut flow, &mut ts, &mut events);

    // First Training frame starts point 0.
    events.extend(flow.update(&face_only(ts)));
    ts += 33;
    let (u, v) = flow.current_target().expect("training target");
    assert!(events.iter().any(|e| matches!(
        e,
        CalibrationEvent::PointStarted {
            phase: CalibrationPhase::Training,
            index: 0,
            total: 9,
            ..
        }
    )));

    let start_ts = ts - 33;
    let deadline = start_ts + 1_250;
    let mut sent = 0;
    while ts < deadline {
        if sent < 2 {
            events.extend(flow.update(&gaze_output(ts, u, v)));
            sent += 1;
        } else {
            events.extend(flow.update(&no_face(ts)));
        }
        ts += 33;
    }
    let retry = events.iter().find_map(|e| match e {
        CalibrationEvent::PointRetry {
            phase: CalibrationPhase::Training,
            index,
            attempt,
            collected,
            ..
        } => Some((*index, *attempt, *collected)),
        _ => None,
    });
    assert_eq!(retry, Some((0, 1, 0)), "sparse samples must trigger a retry: {events:?}");
    assert_eq!(flow.phase(), CalibrationPhase::Training);
    assert_eq!(flow.current_target(), Some((u, v)));
}

#[test]
fn persistent_sample_starvation_skips_points_then_fails_at_budget() {
    let mut flow = CalibrationFlow::new(params());
    let mut events = Vec::new();
    let mut ts = 0u64;
    drive_to_training(&mut flow, &mut ts, &mut events);

    let mut guard = 0u32;
    while !flow.is_finished() && guard < 12_000 {
        events.extend(flow.update(&no_face(ts)));
        ts += 33;
        guard += 1;
    }
    assert!(flow.is_finished());
    assert!(flow.outcome_cloned().is_none());
    assert_eq!(flow.phase(), CalibrationPhase::Failed);
    let failure = flow.failure().unwrap_or("");
    assert!(failure.contains("not enough valid samples"), "failure: {failure}");
    // 3x3 grid => skip budget max(9/5, 2) = 2: two points are skipped
    // before the third starved point aborts the session.
    let skipped =
        events.iter().filter(|e| matches!(e, CalibrationEvent::PointSkipped { .. })).count();
    assert_eq!(skipped, 2, "expected 2 skipped points before abort: {events:?}");
    let retries =
        events.iter().filter(|e| matches!(e, CalibrationEvent::PointRetry { .. })).count();
    assert_eq!(retries, 6, "3 starved points x 2 retries each");
    assert!(events.iter().any(|e| matches!(e, CalibrationEvent::Failed { .. })));
}

#[test]
fn starved_point_is_skipped_and_calibration_completes() {
    let mut flow = CalibrationFlow::new(params());
    let mut events = Vec::new();
    let mut ts = 0u64;
    drive_to_training(&mut flow, &mut ts, &mut events);

    // Starve frames (no face) until the first training point is skipped,
    // then look at every subsequent target so the session completes.
    let mut starved = false;
    let mut guard = 0u32;
    while !flow.is_finished() && guard < 60_000 {
        if !starved {
            events.extend(flow.update(&no_face(ts)));
            if events.iter().any(|e| matches!(e, CalibrationEvent::PointSkipped { index: 0, .. })) {
                starved = true;
            }
        } else {
            let (u, v) = flow.current_target().unwrap_or((0.5, 0.5));
            events.extend(flow.update(&gaze_output(ts, u, v)));
        }
        ts += 33;
        guard += 1;
    }
    assert!(flow.is_finished(), "flow should finish");
    assert!(flow.outcome_cloned().is_some(), "calibration must complete despite one starved point");
    assert!(
        events.iter().any(|e| matches!(e, CalibrationEvent::PointSkipped { index: 0, .. })),
        "first point should be skipped: {events:?}"
    );
}

#[test]
fn framing_requires_a_stable_usable_face() {
    let mut flow = CalibrationFlow::new(params());
    let mut events = Vec::new();
    let mut ts = 0u64;
    // Three seconds without a face: stays in Framing.
    for _ in 0..90 {
        events.extend(flow.update(&no_face(ts)));
        ts += 33;
    }
    assert_eq!(flow.phase(), CalibrationPhase::Framing);
    // Low-light face frames do not count.
    for _ in 0..60 {
        events.extend(flow.update(&low_light_face(ts)));
        ts += 33;
    }
    assert_eq!(flow.phase(), CalibrationPhase::Framing);
    assert!(events.iter().any(|e| matches!(
        e,
        CalibrationEvent::FramingProgress { stable_ms: 0, hint: Some(_), .. }
    )));

    // A one-second gap resets, then a full stable second transitions to Training.
    events.extend(flow.update(&face_only(ts)));
    ts += 33;
    let mut ts_gap = ts + 600; // >500 ms gap resets the stable timer
    events.extend(flow.update(&face_only(ts_gap)));
    let mut stable_start = ts_gap;
    ts_gap += 33;
    while flow.phase() == CalibrationPhase::Framing && ts_gap < stable_start + 2_000 {
        events.extend(flow.update(&face_only(ts_gap)));
        ts_gap += 33;
    }
    stable_start += 0;
    assert_eq!(flow.phase(), CalibrationPhase::Training);
    assert!(ts_gap - stable_start >= 990);
}

#[test]
fn abort_marks_flow_failed_and_blocks_further_updates() {
    let mut flow = CalibrationFlow::new(params());
    flow.abort();
    assert!(flow.is_finished());
    assert_eq!(flow.phase(), CalibrationPhase::Failed);
    assert_eq!(flow.failure(), Some("calibration aborted"));
    assert!(flow.outcome().is_none());
    assert!(flow.current_target().is_none());
    let events = flow.update(&face_only(0));
    assert!(events.is_empty());
}

#[test]
fn current_target_px_maps_normalised_grid_to_display() {
    let mut flow = CalibrationFlow::new(params());
    let mut ts = 0u64;
    let mut events = Vec::new();
    // Start training; first point is the centre.
    drive_to_training(&mut flow, &mut ts, &mut events);
    flow.update(&face_only(ts));
    assert_eq!(flow.current_target(), Some((0.5, 0.5)));
    assert_eq!(flow.current_target_px(), Some((960.0, 540.0)));
    assert_eq!(flow.point_progress(), Some((0, 9)));
}
