//! Model manifest and SHA-256 verification (docs/02 §3.4, docs/10 §8).

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs;
use std::path::Path;
use thiserror::Error;

/// Current manifest schema version.
pub const MANIFEST_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ManifestError {
    #[error("manifest I/O error: {0}")]
    Io(String),
    #[error("manifest parse error: {0}")]
    Parse(String),
    #[error("unsupported manifest schema version {0}")]
    UnsupportedVersion(u32),
    #[error("duplicate model id {0}")]
    DuplicateId(String),
    #[error("model {0} not found in manifest")]
    NotFound(String),
    #[error("hash mismatch for {path}: expected {expected}, got {actual}")]
    HashMismatch { path: String, expected: String, actual: String },
    #[error("invalid manifest: {0}")]
    Invalid(String),
}

impl From<std::io::Error> for ManifestError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value.to_string())
    }
}

fn default_true() -> bool {
    true
}

fn default_input_scale() -> f32 {
    1.0
}

/// Kind of model artifact.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelKind {
    FaceDetector,
    LandmarkDetector,
    GazeEstimator,
    BlinkSignal,
}

/// Model input tensor description used by preprocessing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelInputSpec {
    pub width: u32,
    pub height: u32,
    pub channels: u32,
    #[serde(default = "default_true")]
    pub rgb: bool,
    #[serde(default = "default_input_scale")]
    pub scale: f32,
    #[serde(default)]
    pub mean: Vec<f32>,
    #[serde(default)]
    pub std: Vec<f32>,
    #[serde(default)]
    pub letterbox: bool,
}

/// Model output tensor description used by decoding.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct ModelOutputSpec {
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub dims: Vec<usize>,
    #[serde(default)]
    pub bins: u32,
    #[serde(default)]
    pub yaw_range_deg: [f32; 2],
    #[serde(default)]
    pub pitch_range_deg: [f32; 2],
}

/// One model artifact entry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelEntry {
    pub id: String,
    pub kind: ModelKind,
    pub version: String,
    /// Path relative to the manifest directory.
    pub path: String,
    /// Lowercase hex SHA-256 of the artifact.
    pub sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<ModelInputSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<ModelOutputSpec>,
    #[serde(default)]
    pub labels: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crop_expand: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
}

/// Top-level `models/manifest.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelManifest {
    pub schema_version: u32,
    pub models: Vec<ModelEntry>,
}

/// SHA-256 of bytes as lowercase hex.
pub fn sha256_bytes(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// SHA-256 of a file as lowercase hex.
pub fn sha256_file(path: &Path) -> Result<String, ManifestError> {
    let bytes = fs::read(path)?;
    Ok(sha256_bytes(&bytes))
}

impl ModelManifest {
    pub fn load(path: &Path) -> Result<Self, ManifestError> {
        let raw = fs::read_to_string(path).map_err(|e| ManifestError::Io(e.to_string()))?;
        Self::parse(&raw)
    }

    pub fn parse(raw: &str) -> Result<Self, ManifestError> {
        let manifest: Self =
            serde_json::from_str(raw).map_err(|e| ManifestError::Parse(e.to_string()))?;
        manifest.validate()?;
        Ok(manifest)
    }

    pub fn validate(&self) -> Result<(), ManifestError> {
        if self.schema_version != MANIFEST_SCHEMA_VERSION {
            return Err(ManifestError::UnsupportedVersion(self.schema_version));
        }
        let mut seen = HashSet::new();
        for entry in &self.models {
            if entry.id.trim().is_empty() {
                return Err(ManifestError::Invalid("model id must not be empty".into()));
            }
            if !seen.insert(entry.id.clone()) {
                return Err(ManifestError::DuplicateId(entry.id.clone()));
            }
            if entry.path.trim().is_empty() {
                return Err(ManifestError::Invalid(format!("model {} has empty path", entry.id)));
            }
            if entry.sha256.len() != 64 || !entry.sha256.chars().all(|c| c.is_ascii_hexdigit()) {
                return Err(ManifestError::Invalid(format!(
                    "model {} has invalid sha256",
                    entry.id
                )));
            }
            if let Some(input) = &entry.input {
                if input.width == 0 || input.height == 0 || input.channels == 0 {
                    return Err(ManifestError::Invalid(format!(
                        "model {} has invalid input spec",
                        entry.id
                    )));
                }
            }
        }
        Ok(())
    }

    pub fn entry(&self, id: &str) -> Option<&ModelEntry> {
        self.models.iter().find(|m| m.id == id)
    }

    pub fn entry_of_kind(&self, kind: ModelKind) -> Option<&ModelEntry> {
        self.models.iter().find(|m| m.kind == kind)
    }

    /// Verifies one artifact's SHA-256 against the manifest.
    pub fn verify_entry(&self, base_dir: &Path, entry: &ModelEntry) -> Result<(), ManifestError> {
        let path = base_dir.join(&entry.path);
        let actual = sha256_file(&path)?;
        if !actual.eq_ignore_ascii_case(&entry.sha256) {
            return Err(ManifestError::HashMismatch {
                path: entry.path.clone(),
                expected: entry.sha256.clone(),
                actual,
            });
        }
        Ok(())
    }

    /// Verifies every artifact in the manifest.
    pub fn verify_all(&self, base_dir: &Path) -> Result<(), ManifestError> {
        for entry in &self.models {
            self.verify_entry(base_dir, entry)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_manifest_parses_and_verifies_assets() {
        let manifest = ModelManifest::parse(include_str!("../../../assets/models/manifest.json"))
            .expect("bundled manifest parses");
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/models");
        manifest.verify_all(&base).expect("bundled model hashes match manifest");
        assert!(manifest.entry_of_kind(ModelKind::FaceDetector).is_some());
        assert!(manifest.entry_of_kind(ModelKind::GazeEstimator).is_some());
    }
}
