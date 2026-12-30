//! Bundled ONNX model provisioning: artifacts are embedded in the binary and
//! copied to the per-user model directory with SHA-256 verification.

use heimdall_config::Paths;
use heimdall_vision::{sha256_bytes, sha256_file, ModelManifest};
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use thiserror::Error;

/// Manifest JSON embedded from `assets/models/manifest.json`.
pub const BUNDLED_MANIFEST_JSON: &str = include_str!("../../../assets/models/manifest.json");

/// A model artifact compiled into the binary.
#[derive(Debug, Clone, Copy)]
pub struct BundledModel {
    pub id: &'static str,
    pub file: &'static str,
    pub bytes: &'static [u8],
    pub sha256: &'static str,
}

/// Every model artifact embedded in the binary, in manifest order.
pub const BUNDLED_MODELS: &[BundledModel] = &[
    BundledModel {
        id: "yunet-2023mar",
        file: "face_detection_yunet_2023mar.onnx",
        bytes: include_bytes!("../../../assets/models/face_detection_yunet_2023mar.onnx"),
        sha256: "8f2383e4dd3cfbb4553ea8718107fc0423210dc964f9f4280604804ed2552fa4",
    },
    BundledModel {
        id: "mobileone-s0-gaze",
        file: "mobileone_s0_gaze.onnx",
        bytes: include_bytes!("../../../assets/models/mobileone_s0_gaze.onnx"),
        sha256: "8b4fdc4e3da44733c9a82e7776b411e4a39f94e8e285aee0fc85a548a55f7d9f",
    },
];

/// Outcome of [`ensure_bundled_models`], with model ids grouped by action taken.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ModelProvisionReport {
    pub installed: Vec<String>,
    pub repaired: Vec<String>,
    pub verified: Vec<String>,
    pub manifest_path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ModelProvisionError {
    #[error("model I/O error: {0}")]
    Io(String),
    #[error("hash mismatch for {path}: expected {expected}, got {actual}")]
    HashMismatch { path: String, expected: String, actual: String },
    #[error("model manifest error: {0}")]
    Manifest(String),
}

impl From<std::io::Error> for ModelProvisionError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value.to_string())
    }
}

/// Per-model provisioning status for diagnostics and the desktop UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ModelStatusEntry {
    pub id: String,
    pub file: String,
    pub path: PathBuf,
    pub present: bool,
    pub verified: bool,
    pub expected_sha256: String,
    pub actual_sha256: Option<String>,
    pub error: Option<String>,
}

/// Aggregate status of the bundled models in the per-user model directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ModelStatus {
    pub manifest_path: PathBuf,
    pub manifest_present: bool,
    pub manifest_verified: bool,
    pub models: Vec<ModelStatusEntry>,
    pub all_verified: bool,
}

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn tmp_path(path: &Path) -> PathBuf {
    let n = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".tmp-{}-{n}", std::process::id()));
    path.with_file_name(name)
}

fn hash_file(path: &Path) -> Result<String, ModelProvisionError> {
    sha256_file(path).map_err(|e| ModelProvisionError::Io(format!("{}: {e}", path.display())))
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), ModelProvisionError> {
    let tmp = tmp_path(path);
    fs::write(&tmp, bytes)
        .map_err(|e| ModelProvisionError::Io(format!("{}: {e}", tmp.display())))?;
    if let Err(err) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(ModelProvisionError::Io(format!("{}: {err}", path.display())));
    }
    Ok(())
}

fn ensure_file(path: &Path, bytes: &[u8]) -> Result<(), ModelProvisionError> {
    if let Ok(existing) = fs::read(path) {
        if existing == bytes {
            return Ok(());
        }
    }
    write_atomic(path, bytes)
}

/// Installs, repairs, or verifies the bundled models under `paths.models_dir()`.
///
/// Idempotent: existing files whose SHA-256 matches the manifest are left
/// untouched; missing or corrupted files are replaced atomically.
pub fn ensure_bundled_models(paths: &Paths) -> Result<ModelProvisionReport, ModelProvisionError> {
    let manifest = ModelManifest::parse(BUNDLED_MANIFEST_JSON)
        .map_err(|e| ModelProvisionError::Manifest(e.to_string()))?;
    let models_dir = paths.models_dir();
    fs::create_dir_all(&models_dir)
        .map_err(|e| ModelProvisionError::Io(format!("{}: {e}", models_dir.display())))?;

    let manifest_path = models_dir.join("manifest.json");
    ensure_file(&manifest_path, BUNDLED_MANIFEST_JSON.as_bytes())?;

    let mut report = ModelProvisionReport {
        installed: Vec::new(),
        repaired: Vec::new(),
        verified: Vec::new(),
        manifest_path,
    };

    for bundled in BUNDLED_MODELS {
        let embedded_hash = sha256_bytes(bundled.bytes);
        if !embedded_hash.eq_ignore_ascii_case(bundled.sha256) {
            return Err(ModelProvisionError::HashMismatch {
                path: bundled.file.to_string(),
                expected: bundled.sha256.to_string(),
                actual: embedded_hash,
            });
        }
        let entry = manifest.entry(bundled.id).ok_or_else(|| {
            ModelProvisionError::Manifest(format!(
                "bundled model {} is missing from the manifest",
                bundled.id
            ))
        })?;
        if entry.path != bundled.file || !entry.sha256.eq_ignore_ascii_case(bundled.sha256) {
            return Err(ModelProvisionError::Manifest(format!(
                "manifest entry for {} does not match the bundled artifact",
                bundled.id
            )));
        }

        let dest = models_dir.join(bundled.file);
        let existing = if dest.is_file() { Some(hash_file(&dest)?) } else { None };
        match existing {
            Some(hash) if hash.eq_ignore_ascii_case(bundled.sha256) => {
                report.verified.push(bundled.id.to_string());
            }
            existing => {
                write_atomic(&dest, bundled.bytes)?;
                let actual = hash_file(&dest)?;
                if !actual.eq_ignore_ascii_case(bundled.sha256) {
                    return Err(ModelProvisionError::HashMismatch {
                        path: bundled.file.to_string(),
                        expected: bundled.sha256.to_string(),
                        actual,
                    });
                }
                if existing.is_some() {
                    report.repaired.push(bundled.id.to_string());
                } else {
                    report.installed.push(bundled.id.to_string());
                }
            }
        }
    }

    Ok(report)
}

/// Computes the current verification status of every bundled model on disk.
pub fn models_status(paths: &Paths) -> ModelStatus {
    models_status_in(&paths.models_dir())
}

/// Computes the current verification status for a specific models directory.
pub fn models_status_in(models_dir: &Path) -> ModelStatus {
    let manifest_path = models_dir.join("manifest.json");
    let manifest_present = manifest_path.is_file();
    let manifest_verified = manifest_present
        && fs::read_to_string(&manifest_path)
            .map(|contents| contents == BUNDLED_MANIFEST_JSON)
            .unwrap_or(false);

    let mut models = Vec::with_capacity(BUNDLED_MODELS.len());
    for bundled in BUNDLED_MODELS {
        let path = models_dir.join(bundled.file);
        let present = path.is_file();
        let (actual_sha256, verified, error) = if !present {
            (None, false, Some("missing".to_string()))
        } else {
            match sha256_file(&path) {
                Ok(actual) => {
                    let verified = actual.eq_ignore_ascii_case(bundled.sha256);
                    let error = if verified { None } else { Some("hash mismatch".to_string()) };
                    (Some(actual), verified, error)
                }
                Err(e) => (None, false, Some(e.to_string())),
            }
        };
        models.push(ModelStatusEntry {
            id: bundled.id.to_string(),
            file: bundled.file.to_string(),
            path,
            present,
            verified,
            expected_sha256: bundled.sha256.to_string(),
            actual_sha256,
            error,
        });
    }

    let all_verified = manifest_verified && models.iter().all(|m| m.verified);
    ModelStatus { manifest_path, manifest_present, manifest_verified, models, all_verified }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU64;

    static NEXT_TEST_DIR: AtomicU64 = AtomicU64::new(0);

    struct TempPaths {
        root: PathBuf,
    }

    impl TempPaths {
        fn new(tag: &str) -> Self {
            let unique = NEXT_TEST_DIR.fetch_add(1, Ordering::Relaxed);
            let root = std::env::temp_dir()
                .join(format!("heimdall-models-{tag}-{}-{unique}", std::process::id()));
            fs::create_dir_all(&root).expect("create temp root");
            Self { root }
        }

        fn paths(&self) -> Paths {
            Paths::from_root(self.root.clone())
        }
    }

    impl Drop for TempPaths {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn fresh_provision_installs_verifies_and_is_idempotent() {
        let tmp = TempPaths::new("fresh");
        let paths = tmp.paths();

        let report = ensure_bundled_models(&paths).expect("first provision");
        assert_eq!(report.installed.len(), BUNDLED_MODELS.len());
        assert!(report.repaired.is_empty());
        assert!(report.verified.is_empty());
        assert!(report.manifest_path.is_file());

        let status = models_status(&paths);
        assert!(status.manifest_present);
        assert!(status.manifest_verified);
        assert!(status.all_verified);
        assert!(status.models.iter().all(|m| m.present && m.verified && m.error.is_none()));

        let second = ensure_bundled_models(&paths).expect("second provision");
        assert!(second.installed.is_empty());
        assert!(second.repaired.is_empty());
        assert_eq!(second.verified.len(), BUNDLED_MODELS.len());
    }

    #[test]
    fn corrupt_model_is_reported_and_repaired() {
        let tmp = TempPaths::new("repair");
        let paths = tmp.paths();
        ensure_bundled_models(&paths).expect("initial provision");

        let target = paths.models_dir().join(BUNDLED_MODELS[0].file);
        let mut bytes = fs::read(&target).expect("read model");
        bytes[0] ^= 0xff;
        fs::write(&target, &bytes).expect("corrupt model");

        let broken = models_status(&paths);
        assert!(!broken.all_verified);
        let entry = broken.models.iter().find(|m| m.id == BUNDLED_MODELS[0].id).expect("entry");
        assert!(entry.present);
        assert!(!entry.verified);
        assert!(entry.error.is_some());

        let report = ensure_bundled_models(&paths).expect("repair provision");
        assert!(report.installed.is_empty());
        assert_eq!(report.repaired, vec![BUNDLED_MODELS[0].id.to_string()]);
        assert_eq!(report.verified, vec![BUNDLED_MODELS[1].id.to_string()]);
        assert_eq!(
            sha256_bytes(&fs::read(&target).expect("read repaired")),
            BUNDLED_MODELS[0].sha256
        );
        assert!(models_status(&paths).all_verified);
    }

    #[test]
    fn missing_manifest_is_written_back() {
        let tmp = TempPaths::new("manifest");
        let paths = tmp.paths();
        let report = ensure_bundled_models(&paths).expect("initial provision");
        fs::remove_file(&report.manifest_path).expect("remove manifest");

        assert!(!models_status(&paths).all_verified);
        fs::write(&report.manifest_path, "{}").expect("corrupt manifest");
        let corrupt = models_status(&paths);
        assert!(corrupt.manifest_present);
        assert!(!corrupt.manifest_verified);
        assert!(!corrupt.all_verified);

        ensure_bundled_models(&paths).expect("provision restores manifest");
        assert!(report.manifest_path.is_file());
        assert!(models_status(&paths).manifest_verified);
        assert!(models_status(&paths).all_verified);
    }
}
