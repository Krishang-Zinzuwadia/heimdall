//! End-to-end CLI tests against the built `heimdall` binary.

use std::path::PathBuf;
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

fn unique_root(name: &str) -> PathBuf {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    std::env::temp_dir().join(format!("heimdall-cli-{name}-{}-{nanos}", std::process::id()))
}

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_heimdall"))
        .args(args)
        .output()
        .expect("failed to execute heimdall binary")
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).to_string()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).to_string()
}

#[test]
fn version_and_help_work() {
    let out = run(&["--version"]);
    assert!(out.status.success());
    assert!(stdout(&out).to_lowercase().contains("heimdall"));

    let out = run(&["--help"]);
    assert!(out.status.success());
    let help = stdout(&out);
    for sub in ["sim", "run", "profile", "config", "status"] {
        assert!(help.contains(sub), "help missing subcommand {sub}");
    }
}

#[test]
fn config_commands_init_validate_show_and_reject_invalid() {
    let dir = unique_root("config");
    let d = dir.to_str().unwrap();

    let out = run(&["--data-dir", d, "config", "init"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(stdout(&out).contains("wrote default config"));
    assert!(dir.join("config.toml").exists());

    // Second init keeps the existing file.
    let out = run(&["--data-dir", d, "config", "init"]);
    assert!(out.status.success());
    assert!(stdout(&out).contains("already exists"));

    let out = run(&["--data-dir", d, "config", "validate"]);
    assert!(out.status.success());
    assert!(stdout(&out).contains("config OK"));

    let out = run(&["--data-dir", d, "config", "show"]);
    assert!(out.status.success());
    let shown = stdout(&out);
    assert!(shown.contains("[activation]"));
    assert!(shown.contains("dwell_ms = 700"));
    assert!(shown.contains("arm_grace_ms = 400"));

    let out = run(&["--data-dir", d, "config", "path"]);
    assert!(out.status.success());
    assert!(stdout(&out).contains("config.toml"));

    // Invalid config is rejected with the offending field and no stdout success.
    std::fs::write(dir.join("config.toml"), "[intent]\ndwell_ms = 50\n").unwrap();
    let out = run(&["--data-dir", d, "config", "validate"]);
    assert!(!out.status.success());
    let err = stderr(&out);
    assert!(err.contains("dwell_ms"), "stderr: {err}");
}

#[test]
fn sim_profile_and_status_end_to_end() {
    let dir = unique_root("e2e");
    let d = dir.to_str().unwrap();

    // Simulation with JSON output.
    let out = run(&["--data-dir", d, "sim", "--json"]);
    assert!(out.status.success(), "sim failed: {}", stderr(&out));
    let report: serde_json::Value = serde_json::from_str(&stdout(&out)).expect("valid JSON report");
    assert_eq!(report["final_state"], "Disarmed");
    assert_eq!(report["calibration"]["status"], "Pass");
    assert_eq!(report["clicks"].as_array().unwrap().len(), 4);
    assert_eq!(report["errors"].as_array().unwrap().len(), 0);
    assert_eq!(report["clicks_injected"], 4);
    assert_eq!(report["ignored_blinks"], 2);
    let gestures: Vec<&str> = report["clicks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["gesture"].as_str().unwrap())
        .collect();
    assert_eq!(gestures, vec!["Dwell", "Dwell", "LongBlink", "Dwell"]);

    // Encrypted profile written.
    let cal_file = dir.join("profiles").join("default").join("calibration.json.enc");
    assert!(cal_file.exists());
    let raw = std::fs::read(&cal_file).unwrap();
    assert!(!raw.windows(11).any(|w| w == b"schema_v")); // not plaintext JSON

    // Profile listing and details.
    let out = run(&["--data-dir", d, "profile", "list"]);
    assert!(out.status.success());
    let listed = stdout(&out);
    assert!(listed.contains("calibration: present"), "{listed}");
    assert!(listed.contains("intent profile: none"));

    let out = run(&["--data-dir", d, "profile", "show"]);
    assert!(out.status.success());
    let profile: serde_json::Value = serde_json::from_str(&stdout(&out)).expect("profile JSON");
    assert!(profile["profile_id"].as_str().unwrap().starts_with("profile-"));
    assert_eq!(profile["mapping"]["kind"], "ridge_v1");
    assert_eq!(profile["mapping"]["displays"].as_array().unwrap().len(), 1);

    // Status.
    let out = run(&["--data-dir", d, "status"]);
    assert!(out.status.success());
    let status = stdout(&out);
    assert!(status.contains("config:     valid"));
    assert!(status.contains("calibration: present"));
    assert!(status.contains("blink profile: none"));

    // Deleting all data removes the directory and the profile.
    let out = run(&["--data-dir", d, "profile", "delete-all"]);
    assert!(out.status.success());
    assert!(stdout(&out).contains("all Heimdall data deleted"));
    assert!(!dir.exists());

    // Empty-store commands are graceful.
    let out = run(&["--data-dir", d, "profile", "rollback"]);
    assert!(out.status.success());
    assert!(stdout(&out).contains("no calibration history"));

    let out = run(&["--data-dir", d, "profile", "delete-calibration"]);
    assert!(out.status.success());
    let out = run(&["--data-dir", d, "profile", "delete-intent"]);
    assert!(out.status.success());

    let out = run(&["--data-dir", d, "status"]);
    assert!(out.status.success());
    assert!(stdout(&out).contains("calibration: none"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn run_command_requires_an_arming_source_without_hotkey() {
    let out = run(&["run", "--no-hotkey"]);
    assert!(!out.status.success());
    let err = stderr(&out);
    assert!(err.contains("no arming source"), "stderr: {err}");
}

#[test]
fn config_override_path_is_respected() {
    let dir = unique_root("override");
    std::fs::create_dir_all(&dir).unwrap();
    let custom = dir.join("custom.toml");
    std::fs::write(&custom, "[intent]\ndwell_ms = 555\n").unwrap();
    let out = run(&["--config", custom.to_str().unwrap(), "config", "show"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(stdout(&out).contains("dwell_ms = 555"));
    let _ = std::fs::remove_dir_all(&dir);
}
