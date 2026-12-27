//! CLI tests for the `heimdall-research` binary.

use std::path::PathBuf;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

fn unique_root(name: &str) -> PathBuf {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    std::env::temp_dir()
        .join(format!("heimdall-research-cli-{name}-{}-{nanos}", std::process::id()))
}

fn run(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_heimdall-research"))
        .args(args)
        .output()
        .expect("failed to execute heimdall-research")
}

#[test]
fn info_prints_schema_and_feature_dimensions() {
    let out = run(&["info"]);
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("heimdall-research"));
    assert!(text.contains("replay schema version: 1"));
    assert!(text.contains("feature dim: 19"));
    assert!(text.contains("poly terms: 210"));
}

#[test]
fn synth_writes_replay_and_frames_and_replay_validates() {
    let dir = unique_root("synth");
    let session = dir.join("session.json");
    let frames = dir.join("frames.json");

    let out = run(&[
        "synth",
        "--duration-ms",
        "12000",
        "--out",
        session.to_str().unwrap(),
        "--frames-out",
        frames.to_str().unwrap(),
    ]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("frames: 361"));
    assert!(stdout.contains("targets: 3"));
    assert!(stdout.contains("gestures: 4"));
    assert!(stdout.contains("both-eyes-closed frames: 63"));
    assert!(stdout.contains("face-lost frames: 12"));

    assert!(session.exists() && frames.exists());
    let replay: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&session).unwrap()).unwrap();
    assert_eq!(replay["schema_version"], 1);
    assert_eq!(replay["frame_source"]["frame_count"], 361);
    let frames_json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&frames).unwrap()).unwrap();
    assert_eq!(frames_json.as_array().unwrap().len(), 361);

    // Replay validation succeeds and reports the summary.
    let out = run(&["replay", session.to_str().unwrap()]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("session: synthetic-1"));
    assert!(text.contains("schema: 1 (valid)"));
    assert!(text.contains("targets: 3"));

    // A structurally valid replay with an unsupported schema is rejected by validation.
    let mut bad_replay: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&session).unwrap()).unwrap();
    bad_replay["schema_version"] = serde_json::json!(99);
    let bad = dir.join("bad.json");
    std::fs::write(&bad, serde_json::to_string(&bad_replay).unwrap()).unwrap();
    let out = run(&["replay", bad.to_str().unwrap()]);
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("unsupported replay schema_version 99"),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    // Malformed JSON also fails cleanly.
    let malformed = dir.join("malformed.json");
    std::fs::write(&malformed, "{not json").unwrap();
    let out = run(&["replay", malformed.to_str().unwrap()]);
    assert!(!out.status.success());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn metrics_command_outputs_json_report() {
    let out = run(&[
        "metrics",
        "--errors-px",
        "10,20,30,40,50",
        "--latencies-ms",
        "5,10,20,40,80,160,320",
        "--pixels-per-degree",
        "38",
    ]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let report: serde_json::Value =
        serde_json::from_str(&String::from_utf8_lossy(&out.stdout)).unwrap();
    assert_eq!(report["error"]["median_px"], 30.0);
    assert_eq!(report["error"]["p90_px"], 50.0);
    assert_eq!(report["error"]["sample_count"], 5);
    assert_eq!(report["latency"]["p50_ms"], 40.0);
    assert_eq!(report["latency"]["max_ms"], 320.0);
}
