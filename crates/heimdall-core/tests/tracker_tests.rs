//! Tracker math tests: One-Euro filter, deadband, fixation/saccade detection,
//! saccade hold-to-glide, blink reacquire, mouse preemption, epoch isolation.

use heimdall_core::session::SessionEpoch;
use heimdall_core::tracker::{
    Deadband, DisplayRect, FixationConfig, FixationDetector, GazeMotion, MouseOverridePolicy,
    MousePreemption, OneEuro2D, OneEuroFilter, OneEuroParams, Point, PointerSource, SmoothingKind,
    Tracker, TrackerConfig, TrackerSample,
};

const EPOCH: SessionEpoch = SessionEpoch(1);

fn display() -> DisplayRect {
    DisplayRect { id: 0, x: 0.0, y: 0.0, w: 1920.0, h: 1080.0 }
}

fn sample(ts_ms: u64, position: Option<Point>, eyes_open: bool) -> TrackerSample {
    TrackerSample {
        epoch: EPOCH,
        ts_ms,
        display: display(),
        position,
        confidence: 0.9,
        eyes_open,
        quality_ok: true,
    }
}

fn sample_epoch(epoch: SessionEpoch, ts_ms: u64, position: Option<Point>) -> TrackerSample {
    TrackerSample {
        epoch,
        ts_ms,
        display: display(),
        position,
        confidence: 0.9,
        eyes_open: true,
        quality_ok: true,
    }
}

#[test]
fn display_rect_contains_and_clamps() {
    let rect = display();
    assert!(rect.contains(Point::new(0.0, 0.0)));
    assert!(rect.contains(Point::new(1919.0, 1079.0)));
    assert!(!rect.contains(Point::new(1920.0, 100.0)));
    assert!(!rect.contains(Point::new(100.0, -1.0)));
    assert_eq!(rect.clamp(Point::new(-50.0, 2000.0)), Point::new(0.0, 1079.0));
    assert_eq!(rect.clamp(Point::new(500.0, 500.0)), Point::new(500.0, 500.0));
}

#[test]
fn one_euro_filter_steady_and_noise_reduction() {
    let mut filter = OneEuroFilter::new(OneEuroParams::default());
    assert_eq!(filter.filter(10.0, 0), 10.0);
    assert_eq!(filter.filter(10.0, 33), 10.0);
    assert_eq!(filter.filter(10.0, 66), 10.0);

    // Oscillating noise around a mean is attenuated substantially.
    let mut filter = OneEuroFilter::new(OneEuroParams::default());
    let mut outputs = Vec::new();
    for i in 0..24u64 {
        let v = if i % 2 == 0 { 9.0 } else { 11.0 };
        outputs.push(filter.filter(v, i * 33));
    }
    let max_dev = outputs[6..].iter().map(|v| (v - 10.0).abs()).fold(0.0_f32, f32::max);
    assert!(max_dev < 0.9, "expected attenuated noise, got deviation {max_dev}");

    // Step response moves toward the target without jumping instantly.
    let mut step = OneEuroFilter::new(OneEuroParams::default());
    step.filter(0.0, 0);
    let first = step.filter(100.0, 33);
    assert!(first > 0.0 && first < 100.0, "step response should be partial: {first}");
    let later = step.filter(100.0, 66);
    assert!(later > first && later <= 100.0);
}

#[test]
fn one_euro_2d_and_reset() {
    let mut filter = OneEuro2D::new(OneEuroParams::default());
    assert_eq!(filter.filter(Point::new(5.0, 7.0), 0), Point::new(5.0, 7.0));
    let second = filter.filter(Point::new(50.0, 70.0), 33);
    assert!(second.x > 5.0 && second.x < 50.0);
    filter.reset();
    // After reset the next value is returned verbatim (like a fresh filter).
    assert_eq!(filter.filter(Point::new(50.0, 70.0), 66), Point::new(50.0, 70.0));
}

#[test]
fn deadband_hysteresis() {
    let mut deadband = Deadband::new(10.0);
    assert_eq!(deadband.apply(Point::new(100.0, 100.0)), Point::new(100.0, 100.0));
    // Inside the band: pointer stays put.
    assert_eq!(deadband.apply(Point::new(105.0, 100.0)), Point::new(100.0, 100.0));
    assert_eq!(deadband.apply(Point::new(100.0, 109.0)), Point::new(100.0, 100.0));
    // Outside the band: adopts the new position.
    assert_eq!(deadband.apply(Point::new(111.0, 100.0)), Point::new(111.0, 100.0));
    assert_eq!(deadband.current(), Some(Point::new(111.0, 100.0)));

    let mut zero = Deadband::new(0.0);
    assert_eq!(zero.apply(Point::new(1.0, 1.0)), Point::new(1.0, 1.0));
    assert_eq!(zero.apply(Point::new(2.0, 2.0)), Point::new(2.0, 2.0));
}

#[test]
fn fixation_detector_holds_until_window_is_met() {
    let cfg = FixationConfig::default(); // 30 deg/s, 2 deg min, 1.2 deg dispersion, 120 ms window
    let mut detector = FixationDetector::new(cfg, 38.0);
    let point = Point::new(400.0, 300.0);
    let mut motion = GazeMotion::Saccade;
    for i in 0..4u64 {
        motion = detector.update(i * 33, point);
        assert_eq!(motion, GazeMotion::Saccade, "not stable before the 120 ms window");
    }
    motion = detector.update(4 * 33, point);
    match motion {
        GazeMotion::Fixation { anchor } => {
            assert!((anchor.x - 400.0).abs() < 0.01);
            assert!((anchor.y - 300.0).abs() < 0.01);
        }
        GazeMotion::Saccade => panic!("expected fixation after the window elapsed"),
    }
}

#[test]
fn fixation_detector_detects_saccade_and_rejects_dispersion() {
    let mut detector = FixationDetector::new(FixationConfig::default(), 38.0);
    for i in 0..6u64 {
        detector.update(i * 33, Point::new(400.0, 300.0));
    }
    // 500 px jump in one frame: saccade.
    let jump = detector.update(6 * 33, Point::new(900.0, 300.0));
    assert_eq!(jump, GazeMotion::Saccade);
    // Steady at the new location: fixation after the window.
    let mut motion = GazeMotion::Saccade;
    for i in 7..12u64 {
        motion = detector.update(i * 33, Point::new(900.0, 300.0));
    }
    match motion {
        GazeMotion::Fixation { anchor } => assert!((anchor.x - 900.0).abs() < 0.01),
        GazeMotion::Saccade => panic!("expected fixation at new location"),
    }

    // Alternating 80 px (2.1 deg) jitter never qualifies as a fixation.
    let mut jittery = FixationDetector::new(FixationConfig::default(), 38.0);
    for i in 0..30u64 {
        let x = if i % 2 == 0 { 400.0 } else { 480.0 };
        let motion = jittery.update(i * 33, Point::new(x, 300.0));
        assert_eq!(motion, GazeMotion::Saccade);
    }
}

#[test]
fn tracker_acquires_fixation_and_emits_pointer_target() {
    let mut tracker = Tracker::new(TrackerConfig::default());
    let mut last = None;
    for i in 0..40u64 {
        last = tracker.update(&sample(i * 33, Some(Point::new(400.0, 300.0)), true));
    }
    let target = last.expect("pointer target once fixation stabilises");
    assert!((target.x - 400.0).abs() < 0.5);
    assert!((target.y - 300.0).abs() < 0.5);
    assert!(target.fixation);
    assert_eq!(target.epoch, EPOCH);
    assert_eq!(target.source, PointerSource::Gaze);
    assert_eq!(target.display_id, 0);
}

#[test]
fn tracker_holds_during_saccade_and_glides_to_new_fixation() {
    let mut tracker = Tracker::new(TrackerConfig::default());
    let mut ts = 0u64;
    // Establish fixation at A.
    for _ in 0..20 {
        tracker.update(&sample(ts, Some(Point::new(400.0, 300.0)), true));
        ts += 33;
    }
    // Jump to B: pointer holds at A while the saccade is detected.
    let held = tracker
        .update(&sample(ts, Some(Point::new(900.0, 500.0)), true))
        .expect("held target during saccade");
    assert!(!held.fixation);
    assert!((held.x - 400.0).abs() < 1.0);
    assert!((held.y - 300.0).abs() < 1.0);
    ts += 33;

    let mut saw_glide = false;
    let mut final_target = None;
    for _ in 0..25 {
        let out = tracker.update(&sample(ts, Some(Point::new(900.0, 500.0)), true));
        if let Some(target) = out {
            if !target.fixation && target.x > 405.0 && target.x < 895.0 {
                saw_glide = true;
            }
            final_target = Some(target);
        }
        ts += 33;
    }
    let target = final_target.expect("target after new fixation");
    assert!((target.x - 900.0).abs() < 1.0, "target x = {}", target.x);
    assert!((target.y - 500.0).abs() < 1.0, "target y = {}", target.y);
    assert!(target.fixation);
    assert!(saw_glide, "expected at least one intermediate glide sample");
}

#[test]
fn tracker_freezes_on_eyes_closed_and_reacquires_after_blink() {
    let mut tracker = Tracker::new(TrackerConfig::default());
    let mut ts = 0u64;
    for _ in 0..20 {
        tracker.update(&sample(ts, Some(Point::new(900.0, 500.0)), true));
        ts += 33;
    }
    // Eyes closed: frozen at the held position, gaze samples ignored even if present.
    let frozen =
        tracker.update(&sample(ts, Some(Point::new(300.0, 200.0)), false)).expect("frozen target");
    assert!(!frozen.fixation);
    assert!((frozen.x - 900.0).abs() < 0.5);
    assert!((frozen.y - 500.0).abs() < 0.5);
    ts += 33;

    // Reopen: reacquire window (120 ms) holds the old position.
    tracker.on_blink_end(ts);
    let during_reacquire = tracker
        .update(&sample(ts + 33, Some(Point::new(800.0, 400.0)), true))
        .expect("held during reacquire");
    assert!((during_reacquire.x - 900.0).abs() < 0.5);
    assert!(!during_reacquire.fixation);

    // After the window the tracker reacquires at the new gaze position.
    let mut t = ts + 200;
    let mut final_target = None;
    for _ in 0..25 {
        final_target = tracker.update(&sample(t, Some(Point::new(800.0, 400.0)), true));
        t += 33;
    }
    let target = final_target.expect("reacquired target");
    assert!((target.x - 800.0).abs() < 1.0);
    assert!((target.y - 400.0).abs() < 1.0);
    assert!(target.fixation);
}

#[test]
fn tracker_quality_gate_and_missing_position_return_none() {
    let mut tracker = Tracker::new(TrackerConfig::default());
    let mut bad = sample(0, Some(Point::new(400.0, 300.0)), true);
    bad.quality_ok = false;
    assert!(tracker.update(&bad).is_none());
    assert!(tracker.update(&sample(33, None, true)).is_none());
}

#[test]
fn mouse_preemption_policies() {
    let mut suspend = Tracker::new(TrackerConfig::default());
    assert_eq!(suspend.on_physical_mouse_activity(1_000, 5.0), MousePreemption::Ignore);
    assert_eq!(suspend.on_physical_mouse_activity(1_000, 30.0), MousePreemption::Suspend);
    assert!(suspend.mouse_override_active(2_000));
    assert!(suspend.mouse_override_active(2_499));
    assert!(suspend.update(&sample(2_000, Some(Point::new(400.0, 300.0)), true)).is_none());
    assert!(!suspend.mouse_override_active(2_600));

    let mut disarm_cfg = TrackerConfig::default();
    disarm_cfg.mouse_override = MouseOverridePolicy::Disarm;
    let mut disarm = Tracker::new(disarm_cfg);
    assert_eq!(disarm.on_physical_mouse_activity(1_000, 20.0), MousePreemption::Disarm);

    let mut ignore_cfg = TrackerConfig::default();
    ignore_cfg.mouse_override = MouseOverridePolicy::Ignore;
    let mut ignore = Tracker::new(ignore_cfg);
    assert_eq!(ignore.on_physical_mouse_activity(1_000, 50.0), MousePreemption::Ignore);
    assert!(!ignore.mouse_override_active(1_001));
}

#[test]
fn tracker_discards_stale_epoch_and_resets() {
    let mut tracker = Tracker::new(TrackerConfig::default());
    for i in 0..20u64 {
        tracker.update(&sample(i * 33, Some(Point::new(400.0, 300.0)), true));
    }
    assert!(tracker.held_target().is_some());

    // New epoch: previous held target is discarded, so closed eyes yield no target.
    let stale = tracker.update(&sample_epoch(EPOCH.next(), 1_000, None));
    assert!(stale.is_none());
    assert!(tracker.held_target().is_none());

    tracker.reset();
    assert!(tracker.held_target().is_none());
    assert!(!tracker.mouse_override_active(1_000));
}

#[test]
fn tracker_config_and_smoothing_none() {
    let mut cfg = TrackerConfig::default();
    cfg.smoothing = SmoothingKind::None;
    cfg.deadband_deg = 0.0;
    cfg.glide_ms = 1;
    let mut tracker = Tracker::new(cfg);
    let mut last = None;
    for i in 0..10u64 {
        last = tracker.update(&sample(i * 33, Some(Point::new(700.0, 400.0)), true));
    }
    let target = last.expect("target");
    assert!((target.x - 700.0).abs() < 0.01);
    assert!((target.y - 400.0).abs() < 0.01);
    // Reconfiguring resets state and applies new config.
    let mut next_cfg = TrackerConfig::default();
    next_cfg.pixels_per_degree = 50.0;
    tracker.update_config(next_cfg);
    assert_eq!(tracker.config().pixels_per_degree, 50.0);
    assert!(tracker.held_target().is_none());
}
