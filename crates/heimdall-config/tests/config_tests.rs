//! Configuration schema, defaults, validation, chord handling and path tests.

use heimdall_config::{
    Config, ConfigError, HotkeyMode, Paths, CONFIG_SCHEMA_VERSION, REFERENCE_PIXELS_PER_DEGREE,
};
use heimdall_core::chord::Chord;
use heimdall_core::intent::RightClickMode;
use heimdall_core::tracker::{MouseOverridePolicy, SmoothingKind};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

fn unique_root(name: &str) -> PathBuf {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    std::env::temp_dir().join(format!("heimdall-cfg-{name}-{}-{nanos}", std::process::id()))
}

fn has_issue(cfg: &Config, field: &str) -> bool {
    match cfg.validate() {
        Ok(()) => false,
        Err(issues) => issues.iter().any(|issue| issue.field == field),
    }
}

#[test]
fn defaults_match_documented_values_and_validate() {
    let cfg = Config::default();
    assert_eq!(cfg.schema_version, CONFIG_SCHEMA_VERSION);
    cfg.validate().expect("default config must validate");

    assert_eq!(cfg.hotkey.mode, HotkeyMode::Toggle);
    assert!(cfg.hotkey.chord.is_none());
    assert_eq!(cfg.hotkey.toggle_debounce_ms, 250);
    assert_eq!(cfg.hotkey.chord_window_ms, 80);
    assert_eq!(cfg.hotkey.release_window_ms, 150);
    assert_eq!(cfg.activation.arm_grace_ms, 400);
    assert_eq!(cfg.activation.gaze_valid_required_ms, 250);
    assert_eq!(cfg.activation.arm_timeout_ms, 1_500);
    assert_eq!(cfg.activation.face_lost_disarm_ms, 10_000);
    assert_eq!(cfg.activation.auto_disarm_idle_ms, 0);
    assert_eq!(cfg.cursor.smoothing, SmoothingKind::OneEuro);
    assert_eq!(cfg.cursor.one_euro_min_cutoff_hz, 1.0);
    assert_eq!(cfg.cursor.one_euro_beta, 0.01);
    assert_eq!(cfg.cursor.one_euro_d_cutoff_hz, 1.0);
    assert_eq!(cfg.cursor.deadband_deg, 0.4);
    assert_eq!(cfg.cursor.mouse_preempt_px, 15.0);
    assert_eq!(cfg.cursor.mouse_preempt_cooldown_ms, 1_500);
    assert_eq!(cfg.cursor.mouse_override, MouseOverridePolicy::Suspend);
    assert_eq!(cfg.intent.dwell_ms, 700);
    assert_eq!(cfg.intent.dwell_radius_deg, 1.5);
    assert_eq!(cfg.intent.dwell_cancel_grace_ms, 150);
    assert_eq!(cfg.intent.dwell_max_pauses, 2);
    assert_eq!(cfg.intent.intent_blink_min_ms, 450);
    assert_eq!(cfg.intent.intent_blink_max_ms, 1_200);
    assert_eq!(cfg.intent.wink_min_ms, 350);
    assert_eq!(cfg.intent.click_cooldown_ms, 400);
    assert_eq!(cfg.intent.rearm_move_deg, 2.0);
    assert_eq!(cfg.intent.right_click, RightClickMode::Off);
    assert_eq!(cfg.intent.join_gap_ms, 120);
    assert_eq!(cfg.intent.close_threshold, 0.55);
    assert_eq!(cfg.intent.open_threshold, 0.30);
    assert_eq!(cfg.intent.ear_close_ratio, 0.72);
    assert_eq!(cfg.intent.ear_open_ratio, 0.85);
    assert_eq!(cfg.intent.pre_blink_cluster_n, 3);
    assert_eq!(cfg.intent.pre_blink_cluster_radius_deg, 1.5);
    assert_eq!(cfg.intent.post_blink_reacquire_ms, 120);
    assert_eq!(cfg.vision.model, "auto");
    assert_eq!(cfg.vision.fps, 30);
    assert_eq!(cfg.vision.face_detect_interval, 1);
    assert_eq!(cfg.vision.min_face_ratio, 0.12);
    assert!(cfg.overlay.enabled);
    assert!(cfg.overlay.show_dwell_ring);
    assert!(cfg.overlay.show_quality_hint);
    assert!(!cfg.privacy.debug_recording);
    assert!(!cfg.privacy.store_gaze_samples);
    assert!(!cfg.privacy.telemetry);
}

#[test]
fn partial_toml_merges_with_defaults_and_unknown_keys_are_ignored() {
    let raw = r#"
        [intent]
        dwell_ms = 900
        unknown_future_key = "ignored"

        [hotkey]
        mode = "hold"
    "#;
    let cfg = Config::load_from_str(raw).unwrap();
    assert_eq!(cfg.intent.dwell_ms, 900);
    assert_eq!(cfg.hotkey.mode, HotkeyMode::Hold);
    // Untouched fields keep their defaults.
    assert_eq!(cfg.intent.click_cooldown_ms, 400);
    assert_eq!(cfg.activation.arm_grace_ms, 400);
}

#[test]
fn toml_roundtrip_preserves_effective_values() {
    let mut cfg = Config::default();
    cfg.hotkey.chord = Some(Chord::parse("Ctrl+Alt+Space").unwrap());
    cfg.hotkey.mode = HotkeyMode::Hold;
    cfg.intent.dwell_ms = 800;
    cfg.cursor.smoothing = SmoothingKind::None;
    cfg.intent.right_click = RightClickMode::Wink;
    cfg.privacy.debug_recording = true;

    let text = toml::to_string_pretty(&cfg).unwrap();
    let parsed = Config::load_from_str(&text).unwrap();
    assert_eq!(parsed, cfg);
    assert_eq!(parsed.effective_chord().to_string(), "Ctrl+Alt+Space");
}

#[test]
fn empty_chord_means_platform_default() {
    let cfg = Config::load_from_str("[hotkey]\nchord = \"\"\n").unwrap();
    assert!(cfg.hotkey.chord.is_none());
    assert_eq!(cfg.effective_chord(), Chord::platform_default());

    let cfg = Config::load_from_str("[hotkey]\nchord = \"Ctrl+Alt+Space\"\n").unwrap();
    assert_eq!(cfg.hotkey.chord.as_ref().unwrap().to_string(), "Ctrl+Alt+Space");
    assert_eq!(cfg.effective_chord().to_string(), "Ctrl+Alt+Space");
}

#[test]
fn invalid_chord_is_rejected_when_loading() {
    let err = Config::load_from_str("[hotkey]\nchord = \"A\"\n").unwrap_err();
    assert!(matches!(err, ConfigError::TomlParse(_)));
    assert!(err.to_string().contains("chord"));
}

#[test]
fn hotkey_validation_rules() {
    let mut cfg = Config::default();
    cfg.hotkey.toggle_debounce_ms = 10;
    assert!(has_issue(&cfg, "hotkey.toggle_debounce_ms"));

    let mut cfg = Config::default();
    cfg.hotkey.chord_window_ms = 500;
    assert!(has_issue(&cfg, "hotkey.chord_window_ms"));

    let mut cfg = Config::default();
    cfg.hotkey.release_window_ms = 5;
    assert!(has_issue(&cfg, "hotkey.release_window_ms"));

    let mut cfg = Config::default();
    cfg.hotkey.chord = Some(Chord::parse("Ctrl+Win").unwrap());
    cfg.hotkey.secondary_chord = Some(Chord::parse("Win+Ctrl").unwrap());
    assert!(has_issue(&cfg, "hotkey.secondary_chord"));
}

#[test]
fn activation_validation_rules() {
    let mut cfg = Config::default();
    cfg.activation.arm_grace_ms = 50;
    assert!(has_issue(&cfg, "activation.arm_grace_ms"));

    let mut cfg = Config::default();
    cfg.activation.gaze_valid_required_ms = 5_000;
    assert!(has_issue(&cfg, "activation.gaze_valid_required_ms"));

    let mut cfg = Config::default();
    cfg.activation.arm_timeout_ms = 100;
    assert!(has_issue(&cfg, "activation.arm_timeout_ms"));

    let mut cfg = Config::default();
    cfg.activation.face_lost_disarm_ms = 500;
    assert!(has_issue(&cfg, "activation.face_lost_disarm_ms"));

    let mut cfg = Config::default();
    cfg.activation.auto_disarm_idle_ms = 500;
    assert!(has_issue(&cfg, "activation.auto_disarm_idle_ms"));
    cfg.activation.auto_disarm_idle_ms = 10_000;
    assert!(!has_issue(&cfg, "activation.auto_disarm_idle_ms"));
}

#[test]
fn cursor_validation_rules() {
    let mut cfg = Config::default();
    cfg.cursor.one_euro_min_cutoff_hz = 0.0;
    assert!(has_issue(&cfg, "cursor.one_euro_min_cutoff_hz"));

    let mut cfg = Config::default();
    cfg.cursor.one_euro_beta = 2.0;
    assert!(has_issue(&cfg, "cursor.one_euro_beta"));

    let mut cfg = Config::default();
    cfg.cursor.one_euro_d_cutoff_hz = 50.0;
    assert!(has_issue(&cfg, "cursor.one_euro_d_cutoff_hz"));

    let mut cfg = Config::default();
    cfg.cursor.deadband_deg = -0.1;
    assert!(has_issue(&cfg, "cursor.deadband_deg"));

    let mut cfg = Config::default();
    cfg.cursor.mouse_preempt_px = 500.0;
    assert!(has_issue(&cfg, "cursor.mouse_preempt_px"));

    let mut cfg = Config::default();
    cfg.cursor.mouse_preempt_cooldown_ms = 20_000;
    assert!(has_issue(&cfg, "cursor.mouse_preempt_cooldown_ms"));
}

#[test]
fn intent_validation_rules() {
    let mut cfg = Config::default();
    cfg.intent.close_threshold = 0.2;
    assert!(has_issue(&cfg, "intent.close_threshold"));

    let mut cfg = Config::default();
    cfg.intent.open_threshold = 0.6; // not below close_threshold 0.55
    assert!(has_issue(&cfg, "intent.open_threshold"));

    let mut cfg = Config::default();
    cfg.intent.ear_close_ratio = 0.2;
    assert!(has_issue(&cfg, "intent.ear_close_ratio"));

    let mut cfg = Config::default();
    cfg.intent.ear_open_ratio = 0.5; // not greater than ear_close_ratio 0.72
    assert!(has_issue(&cfg, "intent.ear_open_ratio"));

    let mut cfg = Config::default();
    cfg.intent.join_gap_ms = 600;
    assert!(has_issue(&cfg, "intent.join_gap_ms"));

    let mut cfg = Config::default();
    cfg.intent.involuntary_blink_max_ms = 500; // exceeds intent_blink_min_ms 450
    assert!(has_issue(&cfg, "intent.involuntary_blink_max_ms"));

    let mut cfg = Config::default();
    cfg.intent.doublet_gap_ms = 600;
    assert!(has_issue(&cfg, "intent.doublet_gap_ms"));

    let mut cfg = Config::default();
    cfg.intent.overlap_ratio = 0.0;
    assert!(has_issue(&cfg, "intent.overlap_ratio"));

    let mut cfg = Config::default();
    cfg.intent.dwell_ms = 200;
    assert!(has_issue(&cfg, "intent.dwell_ms"));
    cfg.intent.dwell_ms = 1_500;
    assert!(has_issue(&cfg, "intent.dwell_ms"));

    let mut cfg = Config::default();
    cfg.intent.dwell_radius_deg = 0.1;
    assert!(has_issue(&cfg, "intent.dwell_radius_deg"));

    let mut cfg = Config::default();
    cfg.intent.dwell_cancel_grace_ms = 5_000;
    assert!(has_issue(&cfg, "intent.dwell_cancel_grace_ms"));

    let mut cfg = Config::default();
    cfg.intent.dwell_max_pauses = 50;
    assert!(has_issue(&cfg, "intent.dwell_max_pauses"));

    let mut cfg = Config::default();
    cfg.intent.intent_blink_min_ms = 300;
    assert!(has_issue(&cfg, "intent.intent_blink_min_ms"));
    cfg.intent.intent_blink_min_ms = 450;
    cfg.intent.intent_blink_max_ms = 300;
    assert!(has_issue(&cfg, "intent.intent_blink_max_ms"));
    cfg.intent.intent_blink_max_ms = 1_200;
    assert!(!has_issue(&cfg, "intent.intent_blink_max_ms"));

    let mut cfg = Config::default();
    cfg.intent.intent_blink_min_ms = 500;
    cfg.intent.intent_blink_max_ms = 450;
    assert!(has_issue(&cfg, "intent.intent_blink_max_ms"));

    let mut cfg = Config::default();
    cfg.intent.wink_min_ms = 50;
    assert!(has_issue(&cfg, "intent.wink_min_ms"));

    let mut cfg = Config::default();
    cfg.intent.click_cooldown_ms = 50;
    assert!(has_issue(&cfg, "intent.click_cooldown_ms"));

    let mut cfg = Config::default();
    cfg.intent.rearm_move_deg = 0.1;
    assert!(has_issue(&cfg, "intent.rearm_move_deg"));

    let mut cfg = Config::default();
    cfg.intent.post_blink_reacquire_ms = 5_000;
    assert!(has_issue(&cfg, "intent.post_blink_reacquire_ms"));

    let mut cfg = Config::default();
    cfg.intent.pre_blink_cluster_n = 0;
    assert!(has_issue(&cfg, "intent.pre_blink_cluster_n"));

    let mut cfg = Config::default();
    cfg.intent.pre_blink_cluster_radius_deg = 10.0;
    assert!(has_issue(&cfg, "intent.pre_blink_cluster_radius_deg"));
}

#[test]
fn vision_and_schema_validation_rules() {
    let mut cfg = Config::default();
    cfg.vision.fps = 5;
    assert!(has_issue(&cfg, "vision.fps"));

    let mut cfg = Config::default();
    cfg.vision.face_detect_interval = 0;
    assert!(has_issue(&cfg, "vision.face_detect_interval"));

    let mut cfg = Config::default();
    cfg.vision.min_face_ratio = 0.95;
    assert!(has_issue(&cfg, "vision.min_face_ratio"));

    let mut cfg = Config::default();
    cfg.vision.model = "   ".into();
    assert!(has_issue(&cfg, "vision.model"));

    let mut cfg = Config::default();
    cfg.schema_version = 99;
    assert!(has_issue(&cfg, "schema_version"));
}

#[test]
fn conversions_build_core_configs() {
    let mut cfg = Config::default();
    cfg.activation.arm_grace_ms = 500;
    cfg.activation.gaze_valid_required_ms = 300;
    cfg.activation.arm_timeout_ms = 2_000;
    cfg.activation.face_lost_disarm_ms = 8_000;
    cfg.cursor.smoothing = SmoothingKind::OneEuro;
    cfg.cursor.one_euro_min_cutoff_hz = 1.5;
    cfg.cursor.one_euro_beta = 0.02;
    cfg.cursor.one_euro_d_cutoff_hz = 1.2;
    cfg.cursor.deadband_deg = 0.5;
    cfg.cursor.mouse_preempt_px = 20.0;
    cfg.cursor.mouse_preempt_cooldown_ms = 900;
    cfg.cursor.mouse_override = MouseOverridePolicy::Disarm;
    cfg.intent.dwell_ms = 650;
    cfg.intent.right_click = RightClickMode::Wink;
    cfg.intent.intent_blink_min_ms = 520;
    cfg.intent.post_blink_reacquire_ms = 150;

    let timing = cfg.activation_timing();
    assert_eq!(timing.arm_grace_ms, 500);
    assert_eq!(timing.gaze_valid_required_ms, 300);
    assert_eq!(timing.arm_timeout_ms, 2_000);
    assert_eq!(timing.face_lost_disarm_ms, 8_000);

    let tracker = cfg.tracker_config(42.0);
    assert_eq!(tracker.pixels_per_degree, 42.0);
    assert_eq!(tracker.smoothing, SmoothingKind::OneEuro);
    assert_eq!(tracker.one_euro.min_cutoff_hz, 1.5);
    assert_eq!(tracker.one_euro.beta, 0.02);
    assert_eq!(tracker.one_euro.d_cutoff_hz, 1.2);
    assert_eq!(tracker.deadband_deg, 0.5);
    assert_eq!(tracker.mouse_preempt_px, 20.0);
    assert_eq!(tracker.mouse_preempt_cooldown_ms, 900);
    assert_eq!(tracker.mouse_override, MouseOverridePolicy::Disarm);
    assert_eq!(tracker.post_blink_reacquire_ms, 150);

    let intent = cfg.intent_config(42.0, true);
    assert_eq!(intent.dwell_ms, 650);
    assert_eq!(intent.right_click, RightClickMode::Wink);
    assert!(intent.wink_enabled);
    assert_eq!(intent.thresholds.intent_blink_min_ms, 520);
    assert_eq!(intent.pixels_per_degree, 42.0);
    assert_eq!(intent.gaze_valid_required_ms, 300);
    assert_eq!(intent.post_blink_reacquire_ms, 150);
    assert_eq!(intent.dwell_radius_deg, cfg.intent.dwell_radius_deg);

    let thresholds = cfg.intent.blink_thresholds();
    assert_eq!(thresholds.close_threshold, 0.55);
    assert_eq!(thresholds.wink_min_ms, 350);
    assert_eq!(REFERENCE_PIXELS_PER_DEGREE, 38.0);
}

#[test]
fn paths_layout_and_config_save_load() {
    let root = unique_root("paths");
    let paths = Paths::from_root(&root);
    assert_eq!(paths.root(), root.as_path());
    assert_eq!(paths.config_file(), root.join("config.toml"));
    assert_eq!(paths.default_profile_dir(), root.join("profiles").join("default"));
    assert_eq!(
        paths.calibration_file(),
        root.join("profiles").join("default").join("calibration.json.enc")
    );
    assert_eq!(paths.intent_file(), root.join("profiles").join("default").join("intent.json.enc"));
    assert_eq!(paths.logs_dir(), root.join("logs"));
    assert_eq!(paths.models_dir(), root.join("models"));

    paths.ensure_dirs().unwrap();
    assert!(paths.default_profile_dir().is_dir());
    assert!(paths.logs_dir().is_dir());
    assert!(paths.models_dir().is_dir());

    // Missing config returns defaults.
    let missing = Config::load_from_path(&paths.config_file()).unwrap();
    assert_eq!(missing, Config::default());

    let mut cfg = Config::default();
    cfg.intent.dwell_ms = 650;
    cfg.hotkey.chord = Some(Chord::parse("Ctrl+Alt+Space").unwrap());
    cfg.save(&paths).unwrap();
    let loaded = Config::load_from_path(&paths.config_file()).unwrap();
    assert_eq!(loaded, cfg);

    // CLI override path wins over the default location.
    let override_path = root.join("custom.toml");
    let mut custom = Config::default();
    custom.intent.dwell_ms = 500;
    custom.save_to_path(&override_path).unwrap();
    let resolved = Config::load_resolving(Some(&override_path), &paths).unwrap();
    assert_eq!(resolved.intent.dwell_ms, 500);
    let resolved_default = Config::load_resolving(None, &paths).unwrap();
    assert_eq!(resolved_default.intent.dwell_ms, 650);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn saving_invalid_config_is_rejected() {
    let root = unique_root("invalid-save");
    let paths = Paths::from_root(&root);
    let mut cfg = Config::default();
    cfg.intent.dwell_ms = 10; // out of range
    let err = cfg.save(&paths).unwrap_err();
    assert!(matches!(err, ConfigError::Validation(_)));
    assert!(!paths.config_file().exists());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn camera_config_defaults_parse_and_validate() {
    let defaults = Config::default();
    assert_eq!(defaults.camera.index, 0);
    assert_eq!(defaults.camera.width, 640);
    assert_eq!(defaults.camera.height, 480);
    assert_eq!(defaults.camera.fps, 30);

    let parsed = Config::load_from_str(
        "schema_version = 1\n[camera]\nindex = 1\nwidth = 800\nheight = 600\nfps = 25\n",
    )
    .unwrap();
    assert_eq!(parsed.camera.index, 1);
    assert_eq!(parsed.camera.width, 800);
    assert_eq!(parsed.camera.height, 600);
    assert_eq!(parsed.camera.fps, 25);

    let mut bad_width = Config::default();
    bad_width.camera.width = 100;
    let issues = bad_width.validate().unwrap_err();
    assert!(issues.iter().any(|i| i.field == "camera.width"));

    let mut bad_height = Config::default();
    bad_height.camera.height = 2000;
    assert!(bad_height.validate().unwrap_err().iter().any(|i| i.field == "camera.height"));

    let mut bad_fps = Config::default();
    bad_fps.camera.fps = 120;
    assert!(bad_fps.validate().unwrap_err().iter().any(|i| i.field == "camera.fps"));
}
