//! Encrypted profile persistence (calibration history + blink intent profile).
//!
//! Profiles are serialised to JSON, encrypted with ChaCha20-Poly1305 using a
//! per-user master key, and written with `nonce || ciphertext` layout. On
//! Windows the master key is wrapped with DPAPI; on other platforms a
//! user-only key file is used until platform keystores land in Phase 4.

use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use heimdall_config::Paths;
use heimdall_core::blink::BlinkThresholds;
use heimdall_core::calibration::CalibrationProfile;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};
use thiserror::Error;

const NONCE_LEN: usize = 12;
const KEY_LEN: usize = 32;

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("profile I/O error: {0}")]
    Io(String),
    #[error("failed to encrypt profile: {0}")]
    Encrypt(String),
    #[error("failed to decrypt profile: {0}")]
    Decrypt(String),
    #[error("keystore error: {0}")]
    KeyStore(String),
    #[error("corrupt profile payload: {0}")]
    Parse(String),
}

impl From<std::io::Error> for StoreError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value.to_string())
    }
}

fn wrap_master_key(raw: &[u8; KEY_LEN]) -> Result<Vec<u8>, StoreError> {
    #[cfg(target_os = "windows")]
    {
        heimdall_platform::windows::keystore::protect(raw)
            .map_err(|e| StoreError::KeyStore(e.to_string()))
    }
    #[cfg(not(target_os = "windows"))]
    {
        Ok(raw.to_vec())
    }
}

fn unwrap_master_key(blob: &[u8]) -> Result<Vec<u8>, StoreError> {
    #[cfg(target_os = "windows")]
    {
        heimdall_platform::windows::keystore::unprotect(blob)
            .map_err(|e| StoreError::KeyStore(e.to_string()))
    }
    #[cfg(not(target_os = "windows"))]
    {
        Ok(blob.to_vec())
    }
}

/// Converts Unix seconds to an RFC 3339 UTC timestamp (civil date from days).
pub fn unix_to_rfc3339(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let (hour, minute, second) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// Current UTC time as RFC 3339 (falls back to the Unix epoch if the clock is broken).
pub fn now_rfc3339() -> String {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| unix_to_rfc3339(d.as_secs()))
        .unwrap_or_else(|_| "1970-01-01T00:00:00Z".to_string())
}

/// Stored calibration container with rollback history.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CalibrationStore {
    pub schema_version: u32,
    pub current: Option<CalibrationProfile>,
    #[serde(default)]
    pub history: Vec<CalibrationProfile>,
}

impl Default for CalibrationStore {
    fn default() -> Self {
        Self { schema_version: 1, current: None, history: Vec::new() }
    }
}

/// Per-user blink/intent profile produced by the blink setup routine.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IntentProfile {
    pub schema_version: u32,
    pub created_at: String,
    pub thresholds: BlinkThresholds,
    pub ear_open_baseline: Option<f32>,
    pub natural_blink_median_ms: Option<u32>,
    pub natural_blink_p99_ms: Option<u32>,
    #[serde(default)]
    pub trial_durations_ms: Vec<u32>,
    pub wink_passed: bool,
    pub dwell_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

impl Default for IntentProfile {
    fn default() -> Self {
        Self {
            schema_version: 1,
            created_at: String::new(),
            thresholds: BlinkThresholds::default(),
            ear_open_baseline: None,
            natural_blink_median_ms: None,
            natural_blink_p99_ms: None,
            trial_durations_ms: Vec::new(),
            wink_passed: false,
            dwell_only: false,
            notes: None,
        }
    }
}

/// Encrypted profile store rooted at the platform data directory.
#[derive(Debug, Clone)]
pub struct ProfileStore {
    paths: Paths,
}

impl ProfileStore {
    pub fn new(paths: Paths) -> Self {
        Self { paths }
    }

    pub fn paths(&self) -> &Paths {
        &self.paths
    }

    fn master_key(&self) -> Result<[u8; KEY_LEN], StoreError> {
        self.paths.ensure_dirs()?;
        let key_path = self.paths.root().join("master.key");
        if key_path.exists() {
            let blob = fs::read(&key_path)?;
            let raw = unwrap_master_key(&blob)?;
            if raw.len() != KEY_LEN {
                return Err(StoreError::KeyStore(format!(
                    "master key has invalid length {}",
                    raw.len()
                )));
            }
            let mut key = [0u8; KEY_LEN];
            key.copy_from_slice(&raw);
            return Ok(key);
        }
        let mut key = [0u8; KEY_LEN];
        rand::rngs::OsRng.fill_bytes(&mut key);
        let wrapped = wrap_master_key(&key)?;
        fs::write(&key_path, wrapped)?;
        Ok(key)
    }

    fn encrypt(&self, plaintext: &[u8]) -> Result<Vec<u8>, StoreError> {
        let key = self.master_key()?;
        let cipher = ChaCha20Poly1305::new(Key::from_slice(&key));
        let mut nonce = [0u8; NONCE_LEN];
        rand::rngs::OsRng.fill_bytes(&mut nonce);
        let ciphertext = cipher
            .encrypt(Nonce::from_slice(&nonce), plaintext)
            .map_err(|e| StoreError::Encrypt(e.to_string()))?;
        let mut out = Vec::with_capacity(NONCE_LEN + ciphertext.len());
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&ciphertext);
        Ok(out)
    }

    fn decrypt(&self, blob: &[u8]) -> Result<Vec<u8>, StoreError> {
        if blob.len() <= NONCE_LEN {
            return Err(StoreError::Decrypt("ciphertext is too short".into()));
        }
        let key = self.master_key()?;
        let cipher = ChaCha20Poly1305::new(Key::from_slice(&key));
        let nonce = Nonce::from_slice(&blob[..NONCE_LEN]);
        cipher.decrypt(nonce, &blob[NONCE_LEN..]).map_err(|e| StoreError::Decrypt(e.to_string()))
    }

    fn write_encrypted(&self, path: &Path, payload: &impl Serialize) -> Result<(), StoreError> {
        let plain =
            serde_json::to_vec_pretty(payload).map_err(|e| StoreError::Parse(e.to_string()))?;
        let encrypted = self.encrypt(&plain)?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, encrypted)?;
        Ok(())
    }

    fn read_encrypted<T: for<'de> Deserialize<'de>>(
        &self,
        path: &Path,
    ) -> Result<Option<T>, StoreError> {
        if !path.exists() {
            return Ok(None);
        }
        let blob = fs::read(path)?;
        let plain = self.decrypt(&blob)?;
        let parsed =
            serde_json::from_slice(&plain).map_err(|e| StoreError::Parse(e.to_string()))?;
        Ok(Some(parsed))
    }

    fn load_calibration_store(&self) -> Result<CalibrationStore, StoreError> {
        Ok(self
            .read_encrypted::<CalibrationStore>(&self.paths.calibration_file())?
            .unwrap_or_default())
    }

    /// Saves a calibration profile, rotating the previous current into history (max 3).
    pub fn save_calibration(&self, profile: &CalibrationProfile) -> Result<(), StoreError> {
        let mut store = self.load_calibration_store()?;
        store.schema_version = 1;
        if let Some(previous) = store.current.take() {
            store.history.insert(0, previous);
            store.history.truncate(3);
        }
        store.current = Some(profile.clone());
        self.write_encrypted(&self.paths.calibration_file(), &store)
    }

    /// Loads the current calibration profile, or `None` when absent.
    pub fn load_calibration(&self) -> Result<Option<CalibrationProfile>, StoreError> {
        Ok(self.load_calibration_store()?.current)
    }

    /// Loads calibration history (most recent first).
    pub fn load_history(&self) -> Result<Vec<CalibrationProfile>, StoreError> {
        Ok(self.load_calibration_store()?.history)
    }

    /// Replaces the current profile with the most recent history entry.
    pub fn rollback_last(&self) -> Result<Option<CalibrationProfile>, StoreError> {
        let mut store = self.load_calibration_store()?;
        if store.history.is_empty() {
            return Ok(None);
        }
        let previous = store.history.remove(0);
        if let Some(current) = store.current.replace(previous.clone()) {
            store.history.insert(0, current);
            store.history.truncate(3);
        }
        self.write_encrypted(&self.paths.calibration_file(), &store)?;
        Ok(Some(previous))
    }

    /// Deletes the calibration file (history included).
    pub fn delete_calibration(&self) -> Result<(), StoreError> {
        let path = self.paths.calibration_file();
        if path.exists() {
            fs::remove_file(path)?;
        }
        Ok(())
    }

    pub fn has_calibration(&self) -> bool {
        self.load_calibration().ok().flatten().is_some()
    }

    /// Saves the blink/intent profile.
    pub fn save_intent(&self, profile: &IntentProfile) -> Result<(), StoreError> {
        self.write_encrypted(&self.paths.intent_file(), profile)
    }

    pub fn load_intent(&self) -> Result<Option<IntentProfile>, StoreError> {
        self.read_encrypted::<IntentProfile>(&self.paths.intent_file())
    }

    pub fn delete_intent(&self) -> Result<(), StoreError> {
        let path = self.paths.intent_file();
        if path.exists() {
            fs::remove_file(path)?;
        }
        Ok(())
    }

    /// Removes the entire data directory (profiles, config, logs, models, keys).
    pub fn delete_all_data(&self) -> Result<(), StoreError> {
        let root = self.paths.root();
        if root.exists() {
            fs::remove_dir_all(root)?;
        }
        Ok(())
    }
}
