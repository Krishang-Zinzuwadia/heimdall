//! Encrypted profile store tests: AEAD roundtrip, tamper detection, history,
//! rollback, intent profile storage, deletion, and the RFC 3339 helper.

use heimdall_app::profile_store::{
    now_rfc3339, unix_to_rfc3339, IntentProfile, ProfileStore, StoreError,
};
use heimdall_config::Paths;
use heimdall_core::blink::BlinkThresholds;
use heimdall_core::calibration::{
    CalibrationProfile, CameraRef, GeometryAssumption, MappingProfile, ModelRef, ProfileStatus,
};
use heimdall_core::calibration::{
    FeatureStats, FEATURE_DIM, FEATURE_VERSION, PROFILE_SCHEMA_VERSION,
};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

fn unique_root(name: &str) -> PathBuf {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    std::env::temp_dir().join(format!("heimdall-store-{name}-{}-{nanos}", std::process::id()))
}

fn profile(id: &str) -> CalibrationProfile {
    CalibrationProfile {
        schema_version: PROFILE_SCHEMA_VERSION,
        profile_id: id.to_string(),
        created_at: "2026-01-01T00:00:00Z".to_string(),
        app_version: "0.1.0".to_string(),
        model: ModelRef { id: "synthetic".into(), version: "0".into() },
        feature_version: FEATURE_VERSION,
        layout_fingerprint: "sha256:test".to_string(),
        camera: CameraRef { name: "synthetic".into(), id: "synthetic".into() },
        geometry_assumption: GeometryAssumption::default(),
        feature_stats: FeatureStats { mean: vec![0.0; FEATURE_DIM], std: vec![1.0; FEATURE_DIM] },
        mapping: MappingProfile {
            kind: "ridge_v1".into(),
            poly_degree: 2,
            lambda: 0.01,
            displays: vec![],
            selection: "single_display".into(),
        },
        blink_profile_ref: None,
        status: ProfileStatus::Valid,
    }
}

fn intent_profile() -> IntentProfile {
    IntentProfile {
        schema_version: 1,
        created_at: "2026-01-01T00:00:00Z".into(),
        thresholds: BlinkThresholds { intent_blink_min_ms: 520, ..BlinkThresholds::default() },
        ear_open_baseline: Some(0.28),
        natural_blink_median_ms: Some(140),
        natural_blink_p99_ms: Some(210),
        trial_durations_ms: vec![600, 620, 610],
        wink_passed: true,
        dwell_only: false,
        notes: Some("test".into()),
    }
}

#[test]
fn calibration_profile_roundtrip_is_encrypted_at_rest() {
    let root = unique_root("roundtrip");
    let paths = Paths::from_root(&root);
    let store = ProfileStore::new(paths.clone());
    let secret_id = "profile-super-secret-id";
    let saved = profile(secret_id);

    assert!(!store.has_calibration());
    store.save_calibration(&saved).unwrap();
    assert!(store.has_calibration());
    assert!(paths.calibration_file().exists());

    let loaded = store.load_calibration().unwrap().expect("profile present");
    assert_eq!(loaded, saved);

    // The file must not be plaintext JSON.
    let raw = std::fs::read(paths.calibration_file()).unwrap();
    assert!(!raw.windows(secret_id.len()).any(|w| w == secret_id.as_bytes()));
    assert!(!raw.windows(6).any(|w| w == b"schema"));
    assert!(raw.len() > 12 + 16, "nonce + tag must be present");

    // A second store instance (same data dir) can decrypt with the persisted key.
    let store2 = ProfileStore::new(paths.clone());
    let loaded2 = store2.load_calibration().unwrap().expect("profile present");
    assert_eq!(loaded2, saved);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn tampered_profile_fails_to_decrypt() {
    let root = unique_root("tamper");
    let paths = Paths::from_root(&root);
    let store = ProfileStore::new(paths.clone());
    store.save_calibration(&profile("p1")).unwrap();

    let mut raw = std::fs::read(paths.calibration_file()).unwrap();
    let last = raw.len() - 1;
    raw[last] ^= 0xFF;
    std::fs::write(paths.calibration_file(), raw).unwrap();

    let err = store.load_calibration().unwrap_err();
    assert!(matches!(err, StoreError::Decrypt(_)), "unexpected error: {err:?}");

    // Corrupt/short file is also rejected.
    std::fs::write(paths.calibration_file(), b"too-short").unwrap();
    assert!(store.load_calibration().is_err());

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn history_keeps_three_and_rollback_swaps() {
    let root = unique_root("history");
    let paths = Paths::from_root(&root);
    let store = ProfileStore::new(paths.clone());

    for id in ["p1", "p2", "p3", "p4", "p5"] {
        store.save_calibration(&profile(id)).unwrap();
    }
    assert_eq!(store.load_calibration().unwrap().unwrap().profile_id, "p5");
    let history: Vec<String> =
        store.load_history().unwrap().into_iter().map(|p| p.profile_id).collect();
    assert_eq!(history, vec!["p4", "p3", "p2"]);

    let rolled = store.rollback_last().unwrap().expect("previous profile");
    assert_eq!(rolled.profile_id, "p4");
    assert_eq!(store.load_calibration().unwrap().unwrap().profile_id, "p4");
    let history: Vec<String> =
        store.load_history().unwrap().into_iter().map(|p| p.profile_id).collect();
    assert_eq!(history, vec!["p5", "p3", "p2"]);

    // Rolling back again swaps current with the most recent history entry.
    let rolled_again = store.rollback_last().unwrap().expect("previous profile");
    assert_eq!(rolled_again.profile_id, "p5");
    assert_eq!(store.load_calibration().unwrap().unwrap().profile_id, "p5");

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn rollback_without_history_returns_none() {
    let root = unique_root("no-history");
    let paths = Paths::from_root(&root);
    let store = ProfileStore::new(paths.clone());
    assert!(store.rollback_last().unwrap().is_none());
    store.save_calibration(&profile("only")).unwrap();
    assert!(store.rollback_last().unwrap().is_none());
    assert_eq!(store.load_calibration().unwrap().unwrap().profile_id, "only");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn intent_profile_roundtrip_and_deletion() {
    let root = unique_root("intent");
    let paths = Paths::from_root(&root);
    let store = ProfileStore::new(paths.clone());

    assert!(store.load_intent().unwrap().is_none());
    let saved = intent_profile();
    store.save_intent(&saved).unwrap();
    assert_eq!(store.load_intent().unwrap().unwrap(), saved);

    // Encrypted at rest as well.
    let raw = std::fs::read(paths.intent_file()).unwrap();
    assert!(!raw.windows(8).any(|w| w == b"schema_v"));

    store.delete_intent().unwrap();
    assert!(store.load_intent().unwrap().is_none());

    // Saving calibration and calling delete_all_data removes everything.
    store.save_calibration(&profile("p")).unwrap();
    store.save_intent(&saved).unwrap();
    store.delete_all_data().unwrap();
    assert!(!paths.root().exists());
    assert!(store.load_calibration().unwrap().is_none());
    assert!(store.load_intent().unwrap().is_none());

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn delete_calibration_only_removes_calibration() {
    let root = unique_root("delete-cal");
    let paths = Paths::from_root(&root);
    let store = ProfileStore::new(paths.clone());
    store.save_calibration(&profile("p")).unwrap();
    store.save_intent(&intent_profile()).unwrap();

    store.delete_calibration().unwrap();
    assert!(!store.has_calibration());
    assert!(store.load_intent().unwrap().is_some());
    // Deleting a missing calibration is a no-op.
    store.delete_calibration().unwrap();

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn rfc3339_formatting() {
    assert_eq!(unix_to_rfc3339(0), "1970-01-01T00:00:00Z");
    assert_eq!(unix_to_rfc3339(1_700_000_000), "2023-11-14T22:13:20Z");
    assert_eq!(unix_to_rfc3339(1_000_000_000), "2001-09-09T01:46:40Z");
    let now = now_rfc3339();
    assert!(now.ends_with('Z'));
    assert!(now.contains('T'));
    assert_eq!(now.len(), 20);
}
