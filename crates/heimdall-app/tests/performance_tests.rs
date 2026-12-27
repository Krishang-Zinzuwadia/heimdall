//! Adaptive degradation ladder tests (`docs/08-latency-and-performance.md` §5).

use heimdall_app::performance::{DegradationLevel, PerformanceMonitor, PerformanceMonitorConfig};

fn monitor() -> PerformanceMonitor {
    PerformanceMonitor::new(PerformanceMonitorConfig::default())
}

#[test]
fn fast_frames_stay_at_full_level() {
    let mut perf = monitor();
    for i in 0..60u64 {
        assert!(perf.record(i * 33, 8.0).is_none());
    }
    assert_eq!(perf.level(), DegradationLevel::Full);
    let snapshot = perf.snapshot();
    assert_eq!(snapshot.level, 0);
    assert_eq!(snapshot.level_name, "full");
    assert_eq!(snapshot.frames_recorded, 60);
    assert_eq!(snapshot.level_changes, 0);
    let avg = snapshot.avg_frame_ms;
    assert!((avg - 8.0).abs() < 0.01, "avg {avg}");
    assert!((snapshot.effective_fps - 125.0).abs() < 1.0);
}

#[test]
fn slow_window_escalates_immediately() {
    // 25 ms average: above the 24 ms threshold, below 28 ms -> level 1.
    let mut perf = monitor();
    let mut change = None;
    for i in 0..60u64 {
        if let Some(level_change) = perf.record(i * 33, 25.0) {
            change = Some(level_change);
        }
    }
    let change = change.expect("level change expected");
    assert_eq!(change.from, DegradationLevel::Full);
    assert_eq!(change.to, DegradationLevel::FaceDetectSkip);
    assert_eq!(perf.level(), DegradationLevel::FaceDetectSkip);
    let snapshot = perf.snapshot();
    assert_eq!(snapshot.level, 1);
    assert_eq!(snapshot.level_name, "face-detect-skip");
    assert_eq!(snapshot.level_changes, 1);
    assert!(snapshot.last_change_ms >= 1_000);

    // Continuing at 25 ms keeps the level stable (no churn).
    for i in 60..120u64 {
        assert!(perf.record(i * 33, 25.0).is_none());
    }
    assert_eq!(perf.level(), DegradationLevel::FaceDetectSkip);
    assert_eq!(perf.snapshot().level_changes, 1);
}

#[test]
fn thirty_ms_frames_jump_to_lightweight_model_level() {
    let mut perf = monitor();
    let mut change = None;
    for i in 0..40u64 {
        if let Some(level_change) = perf.record(i * 33, 30.0) {
            change = Some(level_change);
        }
    }
    let change = change.expect("expected escalation");
    assert_eq!(change.from, DegradationLevel::Full);
    assert_eq!(change.to, DegradationLevel::LightweightModel);
    assert_eq!(perf.level().as_u8(), 2);
}

#[test]
fn severe_load_requires_sustained_hold_before_pausing() {
    let mut perf = monitor();
    let mut levels_seen = Vec::new();
    let mut ts = 0u64;
    while ts < 5_000 {
        if let Some(change) = perf.record(ts, 90.0) {
            levels_seen.push(change.to);
        }
        ts += 33;
    }
    // Level 4 triggers after the first slow window; level 5 only after the
    // 2 s severe hold has elapsed.
    assert!(levels_seen.contains(&DegradationLevel::LowFps15), "levels: {levels_seen:?}");
    assert!(levels_seen.contains(&DegradationLevel::Paused), "levels: {levels_seen:?}");
    assert_eq!(perf.level(), DegradationLevel::Paused);
    let paused_at = perf.record(ts, 90.0).map(|c| c.ts_ms).unwrap_or(ts);
    assert!(paused_at >= 3_000, "level 5 too early: {paused_at}");
}

#[test]
fn improvement_requires_improve_hold() {
    let mut perf = monitor();
    let mut ts = 0u64;
    // Drive up to LowFps15 quickly.
    while perf.level() != DegradationLevel::LowFps15 && ts < 3_000 {
        perf.record(ts, 90.0);
        ts += 33;
    }
    assert_eq!(perf.level(), DegradationLevel::LowFps15);
    let change_ts = perf.snapshot().last_change_ms;

    // Switch to fast frames: level must not drop before 5 s of improvement.
    let mut improved_at = None;
    while ts < change_ts + 7_000 {
        if let Some(change) = perf.record(ts, 2.0) {
            improved_at = Some((ts, change));
            break;
        }
        ts += 33;
    }
    let (when, change) = improved_at.expect("should improve after the hold period");
    assert!(when >= change_ts + 5_000, "improved too early ({when} vs {change_ts})");
    assert_eq!(change.from, DegradationLevel::LowFps15);
    assert_eq!(change.to, DegradationLevel::Full);
    assert_eq!(perf.level(), DegradationLevel::Full);
}

#[test]
fn invalid_durations_are_ignored() {
    let mut perf = monitor();
    assert!(perf.record(0, f32::NAN).is_none());
    assert!(perf.record(33, -5.0).is_none());
    assert!(perf.record(66, f32::INFINITY).is_none());
    assert_eq!(perf.frames_recorded(), 0);
    assert_eq!(perf.level(), DegradationLevel::Full);
    assert_eq!(perf.effective_fps(), 0.0);
}

#[test]
fn reset_returns_to_full_level() {
    let mut perf = monitor();
    let mut ts = 0u64;
    while perf.level() == DegradationLevel::Full && ts < 2_000 {
        perf.record(ts, 30.0);
        ts += 33;
    }
    assert_ne!(perf.level(), DegradationLevel::Full);
    perf.reset();
    assert_eq!(perf.level(), DegradationLevel::Full);
    assert_eq!(perf.snapshot().avg_frame_ms, 0.0);
    assert_eq!(perf.average_frame_ms(), 0.0);
    assert!(perf.record(10_000, 5.0).is_none());
}
