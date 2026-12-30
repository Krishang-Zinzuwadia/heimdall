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
  It is open only while a session is armed or during the explicit ~30 s guided
  blink setup, which always closes the camera when it finishes.
- Only an explicit physical action opens a session: your activation chord, the
  tray menu, or a local `heimdall` command — never a voice command, face, gaze,
  or background schedule.
- The camera LED and the tray/overlay indicators show when a session is active.
- Frames are shared only with the local vision pipeline; the settings UI and
  overlay never receive camera images. Frames are processed in memory and are
  never written to disk by default.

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

## Bundled models and third-party components

Two ONNX models are bundled in the repository under `assets/models/` and
provisioned to `%APPDATA%\heimdall\models` on first run (SHA-256 verified,
self-healing):

- **YuNet 2023mar** face detection — MIT license, Copyright (c) 2020 Shiqi Yu
  (OpenCV Zoo).
- **MobileGaze MobileOne S0** gaze estimation — MIT-licensed code, Copyright
  (c) 2024 Yakhyokhuja Valikhujaev; **the weights are trained on Gaze360,
  whose dataset terms are research-only**. Personal/local use is the current
  context; redistributing the weights in a commercial product may require a
  cleanly licensed or retrained model.

All inference runs locally with the statically linked ONNX Runtime; no frame
or feature ever leaves the device. See `THIRD_PARTY_NOTICES.md` for the full
component list.

## Contact

Open an issue in the repository for privacy questions or data-handling
concerns.
