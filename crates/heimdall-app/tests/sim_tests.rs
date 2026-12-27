//! End-to-end simulation runner tests: deterministic scripted session through
//! the real controller, calibration flow, tracker, intent engine, and store.

use heimdall_app::sim::{run_simulation, SimOptions};
use heimdall_config::Paths;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

fn unique_root(name: &str) -> PathBuf {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    std::env::temp_dir().join(format!("heimdall-simtest-{name}-{}-{nanos}", std::process::id()))
}

#[test]
fn simulation_runs_full_session_with_expected_clicks() {
    let dir = unique_root("full");
    let report = run_simulation(SimOptions {
        data_dir: Some(dir.clone()),
        accept_degraded_calibration: true,
        ..SimOptions::default()
    })
    .expect("simulation runs");

    assert_eq!(report.final_state, "Disarmed");
    assert!(report.errors.is_empty(), "errors: {:?}", report.errors);

    let calibration = report.calibration.as_ref().expect("calibration completed");
    assert_eq!(calibration.status, "Pass");
    assert!(calibration.median_deg < 0.5, "median {}", calibration.median_deg);
    assert!(calibration.p90_deg < 0.5, "p90 {}", calibration.p90_deg);

    assert_eq!(report.clicks.len(), 4, "clicks: {:?}", report.clicks);
    assert_eq!(report.clicks_injected, 4);
    assert_eq!(report.clicks_recorded, 4);
    assert_eq!(report.suppressed_clicks, 0);
    assert_eq!(report.ignored_blinks, 2, "prolonged closure + wink (right-click off)");
    assert!(report.pointer_moves > 0);

    let gestures: Vec<&str> = report.clicks.iter().map(|c| c.gesture.as_str()).collect();
    assert_eq!(gestures, vec!["Dwell", "Dwell", "LongBlink", "Dwell"]);

    // Click targets: A(0.25,0.25)=480,270; B(0.75,0.75)=1440,810;
    // C(0.5,0.3)=960,324; E(0.6,0.35)=1152,378.
    let expected = [(480.0, 270.0), (1440.0, 810.0), (960.0, 324.0), (1152.0, 378.0)];
    for (click, (ex, ey)) in report.clicks.iter().zip(expected) {
        assert!(
            (click.x - ex).abs() < 15.0 && (click.y - ey).abs() < 15.0,
            "click {click:?} not near ({ex}, {ey})"
        );
        assert_eq!(click.button, "Left");
    }
    assert!(report.clicks.windows(2).all(|w| w[0].ts_ms <= w[1].ts_ms));
    // Clicks are well separated (cooldown + re-arm respected).
    for pair in report.clicks.windows(2) {
        assert!(pair[1].ts_ms >= pair[0].ts_ms + 400);
    }

    let states: Vec<&str> = report.states.iter().map(|s| s.state.as_str()).collect();
    for expected_state in ["Arming", "Calibrating", "Tracking", "Paused", "Disarming", "Disarmed"] {
        assert!(states.contains(&expected_state), "missing state {expected_state}: {states:?}");
    }
    assert_eq!(states.last(), Some(&"Disarmed"));

    // Epochs strictly increase across transitions.
    let epochs: Vec<u64> = report.states.iter().map(|s| s.epoch).collect();
    assert!(epochs.windows(2).all(|w| w[1] > w[0]), "epochs: {epochs:?}");

    assert!(report.frames_processed > 500);
    assert!(report.event_count > 100);

    // The encrypted calibration profile was persisted in the data dir.
    let paths = Paths::from_root(&dir);
    assert!(paths.calibration_file().exists());
    let store = heimdall_app::profile_store::ProfileStore::new(paths);
    let profile = store.load_calibration().unwrap().expect("calibration persisted");
    assert!(profile.profile_id.starts_with("profile-"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn simulation_is_deterministic_across_runs() {
    let dir_a = unique_root("det-a");
    let dir_b = unique_root("det-b");
    let mut options = SimOptions { accept_degraded_calibration: true, ..SimOptions::default() };
    options.data_dir = Some(dir_a.clone());
    let report_a = run_simulation(options.clone()).expect("run A");
    options.data_dir = Some(dir_b.clone());
    let report_b = run_simulation(options).expect("run B");

    assert_eq!(report_a.clicks, report_b.clicks);
    assert_eq!(report_a.frames_processed, report_b.frames_processed);
    assert_eq!(report_a.simulated_ms, report_b.simulated_ms);
    assert_eq!(report_a.suppressed_clicks, report_b.suppressed_clicks);
    assert_eq!(report_a.ignored_blinks, report_b.ignored_blinks);
    assert_eq!(
        report_a.calibration.as_ref().map(|c| c.status.as_str()),
        report_b.calibration.as_ref().map(|c| c.status.as_str())
    );

    let _ = std::fs::remove_dir_all(&dir_a);
    let _ = std::fs::remove_dir_all(&dir_b);
}

#[test]
fn simulation_cleans_up_its_temporary_data_dir_by_default() {
    let seed = 9_876_543u64;
    let ephemeral =
        std::env::temp_dir().join(format!("heimdall-sim-{}-{seed}", std::process::id()));
    let _ = std::fs::remove_dir_all(&ephemeral);
    let report = run_simulation(SimOptions {
        seed,
        accept_degraded_calibration: true,
        data_dir: None,
        ..SimOptions::default()
    })
    .expect("simulation runs");
    assert_eq!(report.final_state, "Disarmed");
    assert!(!ephemeral.exists(), "temporary simulation data dir should be cleaned up");
}
