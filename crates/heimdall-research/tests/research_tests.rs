//! Research tooling tests: deterministic synthetic streams, replay format
//! validation, and metrics (error, latency, jitter, hit rate, blink).

use heimdall_core::calibration::pixels_to_degrees;
use heimdall_core::tracker::{DisplayRect, Point};
use heimdall_research::metrics::{
    blink_metrics, error_metrics, hit_rate, jitter_rms_px, latency_stats, median_sorted,
    percentile_sorted,
};
use heimdall_research::replay::{
    CameraMeta, DisplayMeta, FrameSourceDesc, ModelMeta, ReplaySession, REPLAY_SCHEMA_VERSION,
};
use heimdall_research::synthetic::{generate, SplitMix64, SyntheticConfig, SyntheticEvent};

#[test]
fn synthetic_generation_is_deterministic_and_matches_demo_script() {
    let config = SyntheticConfig::demo();
    let a = generate(&config);
    let b = generate(&config);
    assert_eq!(a.frames, b.frames);
    assert_eq!(a.targets, b.targets);
    assert_eq!(a.gestures, b.gestures);

    assert_eq!(a.frames.len(), 361);
    assert_eq!(a.targets.len(), 3);
    assert_eq!(a.gestures.len(), 4);
    let both_closed =
        a.frames.iter().filter(|f| f.left_score >= 0.55 && f.right_score >= 0.55).count();
    assert_eq!(both_closed, 63, "sum of both-eye closures in the demo script");
    let face_lost = a.frames.iter().filter(|f| !f.face_present).count();
    assert_eq!(face_lost, 12);

    // Different seed changes the gaze noise only.
    let mut other = config.clone();
    other.seed = 99;
    let c = generate(&other);
    assert_ne!(a.frames[0].gaze_x, c.frames[0].gaze_x);
    assert_eq!(a.frames.len(), c.frames.len());

    // Targets/gestures are sorted by time.
    assert!(a.targets.windows(2).all(|w| w[0].t_ms <= w[1].t_ms));
    assert!(a.gestures.windows(2).all(|w| w[0].start_ms <= w[1].start_ms));
}

#[test]
fn synthetic_event_semantics() {
    let config = SyntheticConfig {
        seed: 5,
        duration_ms: 4_000,
        fps: 30,
        display: DisplayRect { id: 0, x: 0.0, y: 0.0, w: 1920.0, h: 1080.0 },
        pixels_per_degree: 38.0,
        gaze_noise_deg: 0.0,
        bias_px: [0.0, 0.0],
        events: vec![
            SyntheticEvent::Fixate { at_ms: 0, x: 100.0, y: 100.0 },
            SyntheticEvent::Blink { at_ms: 1_000, duration_ms: 200 },
            SyntheticEvent::Wink {
                at_ms: 2_000,
                duration_ms: 300,
                eye: heimdall_core::blink::Eye::Right,
            },
            SyntheticEvent::FaceLost { at_ms: 3_000, duration_ms: 200 },
        ],
    };
    let session = generate(&config);
    // During the blink both scores are 1.0.
    let blink_frames: Vec<_> =
        session.frames.iter().filter(|f| f.ts_ms > 1_000 && f.ts_ms < 1_200).collect();
    assert!(!blink_frames.is_empty());
    assert!(blink_frames.iter().all(|f| f.left_score == 1.0 && f.right_score == 1.0));
    // Right wink only closes the right eye.
    let wink_frame =
        session.frames.iter().find(|f| f.ts_ms > 2_050 && f.ts_ms < 2_250).expect("wink frame");
    assert_eq!(wink_frame.left_score, 0.0);
    assert_eq!(wink_frame.right_score, 1.0);
    // Face-lost window clears face_present + quality_ok.
    let lost: Vec<_> =
        session.frames.iter().filter(|f| f.ts_ms > 3_000 && f.ts_ms < 3_200).collect();
    assert!(!lost.is_empty());
    assert!(lost.iter().all(|f| !f.face_present && !f.quality_ok));
    // A frame before any blink is open and present.
    assert!(session.frames[0].face_present);
    assert_eq!(session.frames[0].left_score, 0.0);
    // With zero noise the first frame sits exactly at the fixation target.
    assert!((session.frames[0].gaze_x - 100.0).abs() < 1e-3);
    assert!((session.frames[0].gaze_y - 100.0).abs() < 1e-3);
}

#[test]
fn splitmix_is_deterministic_and_in_range() {
    let mut a = SplitMix64::new(42);
    let mut b = SplitMix64::new(42);
    for _ in 0..20 {
        assert_eq!(a.next_u64(), b.next_u64());
    }
    let mut rng = SplitMix64::new(7);
    for _ in 0..1000 {
        let v = rng.next_f32();
        assert!((0.0..1.0).contains(&v));
    }
    let mut normals = Vec::new();
    for _ in 0..2000 {
        normals.push(rng.next_normal());
    }
    let mean = normals.iter().sum::<f32>() / normals.len() as f32;
    assert!(mean.abs() < 0.15, "normal mean {mean}");
}

#[test]
fn replay_session_roundtrip_and_validation() {
    let session = generate(&SyntheticConfig::demo());
    let replay = session.to_replay("synthetic-test");
    assert_eq!(replay.schema_version, REPLAY_SCHEMA_VERSION);
    replay.validate().expect("valid replay");

    let json = serde_json::to_string(&replay).unwrap();
    let parsed: ReplaySession = serde_json::from_str(&json).unwrap();
    assert_eq!(parsed, replay);

    let mut bad_schema = replay.clone();
    bad_schema.schema_version = 99;
    assert!(bad_schema.validate().is_err());

    let mut bad_fps = replay.clone();
    bad_fps.frame_source.fps = 0;
    assert!(bad_fps.validate().is_err());

    let mut bad_id = replay.clone();
    bad_id.session_id = "  ".into();
    assert!(bad_id.validate().is_err());

    let mut bad_ppd = replay.clone();
    bad_ppd.display.pixels_per_degree = 0.0;
    assert!(bad_ppd.validate().is_err());

    let bad_rect = ReplaySession {
        schema_version: REPLAY_SCHEMA_VERSION,
        session_id: "x".into(),
        recorded_at: "2026-01-01T00:00:00Z".into(),
        app_version: "0.1.0".into(),
        display: DisplayMeta {
            id: 0,
            name: "d".into(),
            rect: DisplayRect { id: 0, x: 0.0, y: 0.0, w: 0.0, h: 1080.0 },
            scale: 1.0,
            viewing_distance_cm: 60.0,
            pixels_per_degree: 38.0,
        },
        camera: CameraMeta { name: "c".into(), id: "c".into() },
        model: ModelMeta { id: "m".into(), version: "1".into() },
        conditions: "test".into(),
        participant_id: None,
        consent: true,
        targets: vec![],
        gestures: vec![],
        frame_source: FrameSourceDesc {
            kind: "synthetic".into(),
            path: String::new(),
            fps: 30,
            frame_count: 0,
            width: 1920,
            height: 1080,
        },
    };
    assert!(bad_rect.validate().is_err());
}

#[test]
fn percentile_and_median_helpers() {
    let sorted = [10.0_f32, 20.0, 30.0, 40.0, 50.0];
    assert_eq!(median_sorted(&sorted), 30.0);
    assert_eq!(median_sorted(&[]), 0.0);
    assert_eq!(median_sorted(&[1.0, 3.0]), 2.0);
    assert_eq!(percentile_sorted(&sorted, 0.0), 10.0);
    assert_eq!(percentile_sorted(&sorted, 0.5), 30.0);
    assert_eq!(percentile_sorted(&sorted, 0.9), 50.0);
    assert_eq!(percentile_sorted(&sorted, 1.0), 50.0);
    assert_eq!(percentile_sorted(&[], 0.5), 0.0);
}

#[test]
fn error_metrics_match_reference_values() {
    let metrics = error_metrics(&[10.0, 20.0, 30.0, 40.0, 50.0], 38.0);
    assert_eq!(metrics.sample_count, 5);
    assert_eq!(metrics.median_px, 30.0);
    assert_eq!(metrics.p90_px, 50.0);
    assert_eq!(metrics.max_px, 50.0);
    assert!((metrics.median_deg - pixels_to_degrees(30.0, 38.0)).abs() < 1e-5);
    assert!((metrics.p90_deg - pixels_to_degrees(50.0, 38.0)).abs() < 1e-5);

    let empty = error_metrics(&[], 38.0);
    assert_eq!(empty.sample_count, 0);
    assert_eq!(empty.median_px, 0.0);
    assert_eq!(empty.max_deg, 0.0);

    // Negative inputs are treated as magnitudes and non-finite values dropped.
    let cleaned = error_metrics(&[-20.0, 10.0, f32::NAN], 38.0);
    assert_eq!(cleaned.sample_count, 2);
    assert_eq!(cleaned.max_px, 20.0);
}

#[test]
fn latency_stats_match_reference_values() {
    let stats = latency_stats(&[5.0, 10.0, 20.0, 40.0, 80.0, 160.0, 320.0]);
    assert_eq!(stats.sample_count, 7);
    assert_eq!(stats.p50_ms, 40.0);
    assert_eq!(stats.p90_ms, 320.0);
    assert_eq!(stats.p95_ms, 320.0);
    assert_eq!(stats.p99_ms, 320.0);
    assert_eq!(stats.max_ms, 320.0);

    let empty = latency_stats(&[]);
    assert_eq!(empty.sample_count, 0);
    assert_eq!(empty.p90_ms, 0.0);
}

#[test]
fn jitter_hit_rate_and_blink_metrics() {
    assert_eq!(jitter_rms_px(&[]), 0.0);
    let steady = [Point::new(100.0, 100.0); 10];
    assert_eq!(jitter_rms_px(&steady), 0.0);
    let symmetric = [Point::new(-1.0, 0.0), Point::new(1.0, 0.0)];
    assert!((jitter_rms_px(&symmetric) - 1.0).abs() < 1e-6);

    let target = Point::new(0.0, 0.0);
    let attempts = [
        (target, Point::new(5.0, 5.0)),   // hit
        (target, Point::new(48.0, 0.0)),  // boundary hit (half size 48)
        (target, Point::new(-48.0, 0.0)), // boundary hit
        (target, Point::new(0.0, 49.0)),  // miss
    ];
    assert!((hit_rate(&attempts, 48.0) - 0.75).abs() < 1e-6);
    assert_eq!(hit_rate(&[], 48.0), 0.0);

    let metrics = blink_metrics(100, 95, 50, 2, 60_000);
    assert_eq!(metrics.attempts, 100);
    assert_eq!(metrics.detected, 95);
    assert!((metrics.recall - 0.95).abs() < 1e-6);
    assert!((metrics.precision - 0.96).abs() < 1e-6);
    assert!((metrics.false_clicks_per_min - 2.0).abs() < 1e-6);

    let zero = blink_metrics(0, 0, 0, 0, 0);
    assert_eq!(zero.recall, 0.0);
    assert_eq!(zero.precision, 0.0);
    assert_eq!(zero.false_clicks_per_min, 0.0);

    let all_false = blink_metrics(10, 10, 5, 10, 30_000);
    assert_eq!(all_false.precision, 0.0);
    assert!((all_false.false_clicks_per_min - 20.0).abs() < 1e-6);
}
