# Heimdall — Privacy Notice

Heimdall is designed to be **local-only by default**: it works without an
account, without a network connection, and without sending any data anywhere.

## What Heimdall processes

| Data | Where it lives | Lifetime | Persisted? | Leaves the device? |
| --- | --- | --- | --- | --- |
| Camera frames | Memory only (latest-frame slot) | Overwritten every frame; cleared on disarm | No (unless you explicitly enable local debug recording) | No |
| Landmarks, gaze, blink features | Memory pipeline / ring buffers | Session only | No | No |
| Calibration profile (coefficients, feature stats, display geometry, camera id, validation metrics) | Encrypted local file (`profiles/default/calibration.json.enc`) | Until deleted or replaced | Yes | No |
| Blink profile (thresholds, baselines, trial stats) | Encrypted local file (`profiles/default/intent.json.enc`) | Until deleted | Yes | No |
| Settings | Local `config.toml` | Until edited | Yes | No |
| Logs (state changes, error codes, durations/counters — no coordinates, frames, or key contents) | Local rotating log | Rotated (5 × 2 MB) | Yes | No |
| Diagnostics export (counters/timings/model ids) | User-chosen file, generated on request | One-off | Only if you save it | Only if you share it |

## Camera and permission guarantees

- The camera is **closed while disarmed** (hard state gate + tested invariant).
- Only an explicit physical action opens a session: your activation chord, the
  tray menu, or a local `heimdall` command — never a voice command, face, gaze,
  or background schedule.
- The camera LED and the tray/overlay indicators show when a session is active.
- Frames are shared only with the local vision pipeline; the settings UI and
  overlay never receive camera images.

## What is stored locally

- Calibration and blink profiles are encrypted at rest with
  ChaCha20-Poly1305. The master key is wrapped with Windows DPAPI on Windows
  and stored in a user-only key file on Linux/macOS (platform keystores land
  with the signed desktop release).
- Profile data is derived (coefficients and statistics), not video or raw face
  images — but it is still treated as sensitive.
- **Delete nothing, or everything:** the Profiles tab and
  `heimdall profile delete-calibration | delete-intent | delete-all` remove
  profiles or the entire data directory.

## Network

- The core makes **no network requests**. No telemetry, analytics, crash
  upload, or cloud sync exists.
- The desktop updater (when enabled in a signed release) checks version
  metadata over TLS. No biometric data is included.

## Your rights and responsibilities

- You can inspect stored profiles (`heimdall profile show`), export
  diagnostics, and delete all data at any time.
- Because processing is local, the data never leaves your device; you remain in
  control of backups of the data directory.
- Gaze data and face landmarks can qualify as **biometric data** under the
  GDPR (Art. 9), Illinois BIPA, Texas CUBI, and similar laws. Local-only
  processing without cloud transmission reduces scope, but if you deploy
  Heimdall in a workplace, school, or product, obtain appropriate consent and
  provide notice, especially when recording research sessions.
- Debug recording is **off by default**. If you enable it, recordings stay on
  your machine, a persistent indicator is shown, and it must be re-enabled
  after a restart.
- Do not use Heimdall to monitor people without their knowledge and consent.

## Third-party components

Model files are not bundled with this repository. Any models you add are your
responsibility to license and audit (many research gaze/landmark models carry
non-commercial terms). See `THIRD_PARTY_NOTICES.md`.

## Contact

Open an issue in the repository for privacy questions or data-handling
concerns.
