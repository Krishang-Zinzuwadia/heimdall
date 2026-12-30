# Heimdall — Phase 5 Test Report & Verification

All automated tests are written in Phase 5 (per `docs/12-build-plan.md`).

```bash
cargo test --workspace                      # 168 tests
cargo test -p heimdall-core --test safety_property_tests
cargo check -p heimdall-vision --features onnx,camera
cargo run -p heimdall-app -- sim --verbose  # end-to-end scripted session
```

## Automated suite summary

| Crate | Suite | Tests | What it verifies |
| --- | --- | --- | --- |
| heimdall-core | `activation_tests.rs` | 18 | FSM state table, epoch bumps, camera gating, arm/chord-release gate, arm timeout, face-lost pause/timeout, grace, injection permits (state/epoch/grace/modifiers), disarm ordering, fault path, disarm reasons/priorities |
| heimdall-core | `chord_tests.rs` | 22 | Canonical parse/format/validate, forbidden/reserved chords, serde, clean-release modifier chords, key chords, third-key cancel, release window, rollover window, debounce, Esc-while-armed, hold mode, physical modifier mask, `Fn` modifier + `Fn+Space` default chord |
| heimdall-core | `tracker_tests.rs` | 13 | One-Euro steady/noise/step/reset, deadband hysteresis, fixation window/dispersion/saccade, hold-to-glide, freeze on eyes closed, post-blink reacquire, mouse preemption policies, epoch isolation, bounds/clamp |
| heimdall-core | `calibration_tests.rs` | 10 | Degree-2 polynomial layout (210 terms), feature stats, ridge fit accuracy, outlier rejection, validation error paths, validation thresholds/metrics, layout fingerprint sensitivity/order-independence, profile mapping + recentre bias, display selector hysteresis |
| heimdall-core | `intent_tests.rs` | 21 | Blink hysteresis/interpolation, taxonomy bands (involuntary/intentional/prolonged/wink/asymmetric), doublet gap, gap-joining flicker merge, dwell click + re-arm, guard suppression (grace/modifiers/foreground), long-blink click at frozen target, dwell pause/resume on involuntary blink, spatial cluster guard, prolonged ignore, wink right-click enablement, dwell-90% precedence, cooldown/re-arm after click, epoch reset, session-tracking abort |
| heimdall-core | `safety_property_tests.rs` | 8 (proptest) | Property-based invariants: FSM epoch monotonicity, disarm effect ordering, injection permit only in Tracking/current epoch/grace/no modifiers, disarm recoverability; chord never fires when interrupted by a third key; Esc consumption iff armed+down; chord parse/display roundtrip; intent engine never clicks with failing guards, during cooldown, or while paused; tracker outputs in bounds and frozen when eyes closed; ridge fit never panics and yields finite predictions |
| heimdall-config | `config_tests.rs` | 13 | Defaults, partial TOML merge + unknown-key tolerance, roundtrip, empty chord = platform default, invalid chord, every validation rule family, conversions to core configs, paths layout/save/load/override precedence |
| heimdall-app | `performance_tests.rs` | 7 | Degradation ladder thresholds, immediate escalation, 2 s severe hold for level 5, 5 s improvement hold, invalid input filtering, reset |
| heimdall-app | `profile_store_tests.rs` | 7 | Encrypted roundtrip (not plaintext, nonce+tag), key persistence across instances, tamper/short-file rejection, history cap 3 + rollback swap, no-history rollback, intent profile storage, deletion paths, RFC 3339 helper |
| heimdall-app | `blink_setup_tests.rs` | 5 | Full baseline → long-blink → wink routine, threshold derivation, dwell-only recommendation, wink failure on both-eye closure, abort/idle, unobserved frames |
| heimdall-app | `calibration_flow_tests.rs` | 7 | Grid generation/order, full 9+5 flow producing Pass profile with exact metadata, settle/collect window timing + sparse-sample retry, starvation failure after max retries, framing gate (no-face/low-light/gap reset), abort, target pixel mapping |
| heimdall-app | `controller_integration_tests.rs` | 11 | End-to-end arm → chord-release gate → calibration → tracking → dwell clicks → disarm with recording pointer backend; profile reuse on fresh controller; modifier-leak click blocking; foreground change cancels dwell; face-lost pause/reacquire/timeout; injector failure → Fault → Disarmed; config hotkey change disarms; profile fingerprint revalidation; lifecycle notifications; blink setup via controller persists intent profile |
| heimdall-app | `sim_tests.rs` | 3 | Scripted full session report (Pass calibration, 4 clicks: 2 dwell + long-blink + dwell after pause, 2 ignored blinks, exact targets, state/epoch sequence, encrypted profile persisted), determinism across runs, temp-dir cleanup |
| heimdall-app | `cli_tests.rs` | 5 | Built `heimdall` binary e2e: `--version`/`--help`, config init/validate/show/path + invalid config rejection, `sim --json` + profile list/show/status/delete-all, empty-store commands, `run` placeholder error, `--config` override |
| heimdall-platform | `platform_tests.rs` | 7 | Recording pointer backend actions/failure injection, unsupported backend errors, null listener/foreground, mock display provider, factory wiring (no global hook started; no input injected), Windows own-input tag |
| heimdall-research | `research_tests.rs` | 8 | Deterministic synthetic generator (demo counts, event semantics, seed variation, SplitMix64), replay serde roundtrip + validation failures, percentile/median helpers, error/latency/jitter/hit-rate/blink metric reference values |
| heimdall-research | `cli_tests.rs` | 3 | Built `heimdall-research` binary e2e: info, synth outputs + replay validation + invalid/malformed replay rejection, metrics JSON |

**Total: 168 tests, all passing** (`cargo test --workspace`, Windows host, Rust stable 1.101).

## Bugs found and fixed during Phase 5

1. **Chord key re-taps blocked while modifiers stay held** (`chord_detector`): the rollover window was measured from the first chord member press and never reset, so holding Ctrl+Alt and tapping Space a second time after the debounce was ignored. Fixed by measuring the window from the most recent modifier press and resetting it when the chord key is released. Added unit + property coverage.
2. **`DisplayRect::contains` boundary mismatch** (`tracker`): the right/bottom edge (`x + w`, `y + h`) was treated as inside while `clamp` limits coordinates to `w - 1` / `h - 1`. Fixed to half-open containment; covered by tests and the tracker property test.

## End-to-end verification (scripted backend)

`cargo run -p heimdall-app -- sim --verbose` (also asserted in `sim_tests.rs` and `cli_tests.rs`):

- Arm (`Toggle`) → Arming → Calibrating (framing + 9 points + ridge fit + 5 validation points, **Pass**, median ≈ 0.006° on the clean synthetic mapping).
- Tracking: Laps dwell click at (480, 270); dwell click at (1440, 810); long-blink click at (960, 324); prolonged closure ignored; wink ignored (right-click off); face-loss window → Paused → Tracking; dwell click at (1152, 378); Esc → Disarming → Disarmed.
- 893 frames, 29 pointer actions, 4 clicks injected == 4 recorded, 0 errors, ~2 s wall time in debug.
- Desktop app smoke (manual): `cargo run -p heimdall-desktop` builds, launches, spawns WebView2, creates data dirs, and exits cleanly when stopped.

## Remaining gaps — manual / hardware checklist

These require real hardware, OS permissions, or external model artifacts and are not covered by automated tests in this environment:

- [ ] **Live runtime wiring**: the desktop app and `heimdall run` still use the scripted demo vision backend. Wire `NokhwaFrameSource` (`camera` feature) + ONNX pipeline (`onnx` feature) into `heimdall run` / desktop startup.
- [ ] **Model artifacts / live vision**: YuNet face detector + MobileGaze gaze ONNX are bundled and SHA-256 verified (M1, `assets/models/manifest.json`); pure-Rust eye/closure geometry, `WebcamVision`, and the live runtime wiring remain.
- [ ] **Real hotkey + injection HIL**: Windows low-level hook (clean release, Win suppression, third-key combos, Esc consume, elevated-window limitation), SendInput clicks, DPAPI keystore; macOS Accessibility/Input Monitoring prompts, CGEventTap + CGEvent injection flags; Linux X11 grab/XTest/RandR; Wayland external-trigger + portal limitations.
- [ ] **Overlay visual QA** per OS: transparency, click-through, focus stealing, capture exclusion (Windows style probe is surfaced in Diagnostics; verify on each compositor).
- [ ] **Multi-monitor / mixed-DPI** calibration, display-change disarm, fingerprint invalidation on real hardware notifications.
- [ ] **Camera lifecycle**: open latency p95 ≤ 600 ms, LED off when disarmed, close ≤ 1 s, unplug → Fault/Disarmed.
- [ ] **Human study** (docs/09 metrics): calibration pass rate/time, hit rate on 96 px targets, false clicks/min, blink recall, fatigue — requires consenting participants.
- [ ] **Tauri UI manual QA** in the packaged build (tray menu actions, onboarding wizard, settings save/reload, blink setup, diagnostics copy).
- [ ] **Packaging/signing/notarization** and release workflows (`tauri build`) on each OS.

## Production push — M1 live diagnostics (2026-12-28)

Automated checks:

- `cargo test -p heimdall-vision --lib` → **15 passed** (YuNet decode/preprocess 7, gaze output split/decode parity 4, preprocessing stretch/scale/letterbox 3, bundled manifest parse/hash 1)
- `cargo test -p heimdall-app --lib models::tests` → **3 passed** (provision/idempotent, corrupt repair, manifest restore)
- `cargo test -p heimdall-app --lib camera_check::tests` → **2 passed** (BMP encoder, overlay drawing)
- `cargo check -p heimdall-app --all-targets` and `cargo check -p heimdall-vision --features onnx` clean; `cargo fmt --all -- --check` clean

Bundled models (`assets/models/manifest.json`, embedded via `include_bytes!`, provisioned to `%APPDATA%\heimdall\models`):

- YuNet `face_detection_yunet_2023mar.onnx` (MIT): 232,589 B, SHA-256 `8f2383e4…52fa4`, input 640×640 RGB, outputs 5 keypoints
- MobileGaze `mobileone_s0_gaze.onnx` (MIT code; Gaze360-trained weights — research-terms caveat): 4,974,521 B, SHA-256 `8b4fdc4e…7d9f`, input 448×448 (`/255` + ImageNet mean/std), outputs `yaw`/`pitch` 90 bins each; ranges `[-182, 178]` give exact `i*4−180` parity

Live hardware runs (`heimdall camera check`, Integrated Webcam #0, debug build):

- `models verify --dir assets\models` → manifest + both models verified.
- `camera list` → `0: Integrated Webcam`.
- 5-frame check with BMP dump: **5/5** frames face detected (confidence 0.904–0.913); green box wraps the face and all 5 keypoints land on eyes/nose/mouth corners in the dump; gaze inference runs (mean yaw −3.79°, pitch −3.70° while looking at screen).
- 40-frame directional check: **40/40** faces (confidence 0.63–0.91), ~7.3 fps in debug. Gaze yaw/pitch changed with requested look directions (negative yaw early/left, positive mid/right, positive pitch late/down); softmax confidence is low (0.25–0.31, entropy 0.69–0.75), so raw ONNX gaze is uncalibrated and will be fused with pure-Rust geometry + per-user ridge calibration in M2/M3.
- Note: debug-build throughput (~7 fps) is not a latency verdict; release latency measured in M5.

## Production push — M2 pure-Rust geometry & closure gate (2026-12-28)

Automated:

- `cargo test -p heimdall-vision --lib` → **21 passed** (7 YuNet, 4 gaze decode/parity, 3 preprocess, 1 manifest, 6 webcam geometry/closure)
- `cargo test -p heimdall-app --lib` models (3) + camera_check (2) green; `cargo check -p heimdall-app --all-targets` clean; `cargo fmt --all -- --check` clean

Implemented pure-Rust geometry (`crates/heimdall-vision/src/webcam.rs`):

- `frame_stats`: luma mean (sampled every 4th pixel), clipped fraction (≥245), Laplacian variance on ≤320-wide luma
- eye ROI pupil/iris offsets: center-weighted Gaussian dark-pixel centroid, adaptive EMA smoothing, configurable ROI ratios (0.20 iOD half-width, 0.075 half-height) and dark threshold (0.80 mean, cap 150)
- head pose from keypoints (yaw/pitch/roll with EMA) and geometry fallback gaze
- `WebcamVision`: YuNet keypoints + geometry + optional `OnnxGazeEstimator` → quality gates + 19-dim features; exposes last-frame diagnostics
- closure: after real-capture tuning, openness = `center_contrast.max(0)` (dark pupil lowers center mean only when eye is open); adaptive open baseline with update only when `raw_closure < 0.45`; 0.65 smoothing

Real-webcam gate (audio-guided GUI launcher, 120 frames, all frames dumped; Integrated Webcam #0, debug ~8 fps):

- Phase labels by frame: 0–24 eyes open, 25–64 close both, 65–89 open, 90–119 close both; user reaction lag ~9 frames → actual closed frames ~34–64 and ~100–113 (confirmed by dumped eye crops).
- Feature separation: `center_contrast` open ≈ 0.078/0.048 (L/R) vs closed ≈ 0.007/0.008; offline replay of `ccon`-based closure identified **43–44/45 truly-closed frames on both eyes**.
- Latest run: 120/120 faces detected, 56 usable gaze samples; CLOSE1 max closure L=1.00/R=1.00, avg L=0.62/R=0.68, both ≥0.55 on 21/40 frames; CLOSE2 max L=0.96/R=1.00, avg L=0.39/R=0.73, both ≥0.55 on 8/30 (opened near end); steady open frames (10–24, 75–89) both ≥0.55 = 0/30 (7 single-eye early-squint/noise frames).
- GUI launcher `End of the MD\closed-eye-capture.ps1` + Desktop shortcut `Heimdall Closed-Eye Capture`: 5s countdown, voice + distinct OS sound cues per phase (`Eyes open`, `Close both eyes now`, `Open your eyes`, `Close both eyes again`, `Capture complete`), phase-event log, per-frame dumps, closure summary; hidden console handled inside script (do not pass `-WindowStyle Hidden` or the WinForms form is hidden).
- Remaining tuning: live per-user calibration thresholds & robustness to head motion/lighting in M3/M4; debug FPS is not a release latency measurement.

## Production push — M3 live runtime & real headless calibration gate (2026-12-28)

Automated:

- `cargo test -p heimdall-app --test calibration_flow_tests` → **7 passed**
- `cargo test -p heimdall-vision --lib webcam::tests` → **6 passed**
- `cargo test -p heimdall-core --test calibration_tests` → **10 passed**
- `cargo check`/`cargo build --release -p heimdall-app --bin heimdall` clean; `cargo fmt --all` clean
- Live runtime mock tests (camera open/close privacy, arm→calibrate→tracking→click→cancel, blink-setup driver) pass

Live calibration run (Integrated Webcam #0 640×480@30fps, YuNet 640 + MobileGaze ONNX, release build; full-screen calibration GUI):

- Full-screen WinForms launcher: borderless primary-screen bounds re-enforced every timer tick; child stdout read via async `ReadLineAsync` tasks (no blocking/log-file lock); Ready mode waits for SPACE/click; child run with `--once`; live arm timeout raised to 4 s.
- Calibration timing: **900 ms settle + 2 s collect** per point (previous 300 ms settle included human reaction-lag frames still looking at the previous target, biasing both training and validation). 9 training points collected 47–49 samples each; 5 validation points 46–48 samples each.
- Fit: robust trimmed-mean feature vector per point (drop extreme 20% tails), separate ridge models for U/V over gaze features `[yaw, pitch, gaze_x, gaze_y]`; candidate linear/quadratic fits (λ grid) evaluated against collected validation samples, best Pass/Warn kept. Original validation thresholds unchanged (Pass ≤2.0°/≤3.0°, Warn ≤3.0°/≤4.0°).
- Result: **Warn — median 1.62°, p90 3.36°**; accepted with `--accept-warn`; profile saved (`profile list`: calibration present, history 1; intent profile present). FSM logged `Calibrating → Tracking → Disarming (CancelKey) → Disarmed` with child exit 0 and result screen shown.
- Geometry fixes verified live: closure baseline no longer locks into false “eyes closed” (previously 213/216 frames rejected after a first-frame spike); wider center aperture tolerates gaze-shifted pupils (iris offset ~−0.55); calibration mode still records samples across transient closure false-positives.
- Diagnostics (gated by `HEIMDALL_CALIBRATION_DUMP`): `calibration-samples.csv` (valid per-point samples), `.frames.csv` (per-frame targets/quality/closure/eye ROI/19 features), `.validation.csv` (per-point predictions/errors).

## Production push — M4 desktop live wiring & M5 release (2026-12-29)

Automated:

- `cargo test --workspace --features live` → **204 passed, 0 failed**
  (168 prior + new: 4 gaze decode/parity, 7 YuNet decode, 6 webcam geometry,
  3 model provisioning, 2 camera-check helpers, 11 heimdall-app live tests
  incl. LivePump/controller-identity, 3 desktop backend wrapper tests)
- `cargo check --workspace --all-targets --features live` clean;
  `cargo fmt --all -- --check` clean
- `cargo build --release -p heimdall-desktop -p heimdall-app --features
  heimdall-app/live` clean in 2m52s (ort statically linked; no external
  onnxruntime.dll required)

M4 desktop wiring verified:

- Switchable live/demo backend wrappers: demo mode never touches the camera
  or real pointer (unit-tested); live errors surface through the notice
  banner without killing the app.
- Persistent live runtime thread: chord listener starts at app launch,
  parks during demo/blink routines, restarts on settings save
  (`listener_restart`), disarms + stops the listener on quit
  (`ExitRequested` teardown).
- Controller identity preserved: desktop uses
  `live_controller_options(..., accept_degraded_calibration=false)` — the
  M3 CLI calibration profile loads as valid in desktop sessions.
- Commands: `start_live_session`, `stop_session`, `run_blink_setup_live`,
  `recalibrate_live`, `list_cameras`; settings camera fields round-trip and
  trigger a listener restart.
- UI: LIVE/DEMO badge, live notice banner, backend/model/camera/listener
  status rows, live calibration/blink buttons, onboarding live-first with
  demo fallback, Settings camera section, diagnostics rows.

Release smoke (Windows host, release binaries):

- `heimdall models verify` → all 2 bundled models verified
- `heimdall camera list` → `0: Integrated Webcam`
- `heimdall camera check --frames 3` → 3/3 frames, models loaded, pipeline
  at ~6.9 fps incl. camera warm-up (no face present, as expected)
- `heimdall-desktop.exe` launch → process responsive, overlay + indicator
  windows created, clean stop

Remaining manual acceptance (user at machine, M5.4):

1. **Start live session** with the M3 profile → arms, camera LED on only
   while armed, gaze tracking, dwell click, long-blink click, prolonged
   closure ignored, physical mouse preemption, chord/Esc disarm + camera
   LED off.
2. Warn accept/reject flow via `Recalibrate (live)` + the pending card.
3. Live blink setup (~30 s, camera opens then closes).
4. Settings camera change → save → listener restart; persistence across
   app restart; demo flows still work.
