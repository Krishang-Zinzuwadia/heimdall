# Heimdall — User Guide

Heimdall arms a short-lived **gaze session** on a keyboard chord and controls
the desktop pointer with a plain RGB webcam. Clicks use a deliberate long
blink or a short dwell. Press the chord again (or `Esc`) to disarm — the
camera and all tracking stop immediately.

> **Build status (Phase 4):** the desktop shell and `heimdall sim` run every
> interaction flow end-to-end with a deterministic scripted vision backend.
> The platform adapters (Windows hook/SendInput/DPAPI, Linux X11, macOS
> CGEvent), ONNX Runtime integration (`onnx` feature), and hardware camera
> capture (`camera` feature) are implemented and compile-checked; live
> hardware execution requires model artifacts and a host smoke test, tracked
> in Phase 5.

## Requirements

- Windows 10/11, macOS 13+, or Linux X11 (Wayland: external trigger only)
- Rust 1.92+ (the repo pins `stable` via `rust-toolchain.toml`)
- An ordinary RGB webcam (built-in or USB), 640×480@30 or better

## Quick start

```bash
# 1. Run the deterministic headless simulation (no camera needed)
cargo run -p heimdall-app -- sim --verbose

# 2. Launch the desktop app
cargo run -p heimdall-desktop
```

In the desktop app, press **Start demo session**. Watch:

1. **Arming → Calibrating** (first run only): the overlay shows the framing
   check and 9 training points (centre first, then corners/edges), followed by
   5 validation points.
2. **Tracking**: the overlay reticle follows the scripted gaze; dwell fills
   the green arc; a long blink clicks at the frozen gaze point; a prolonged
   closure and a wink are ignored; a face-loss window pauses and resumes.
3. **Esc / Stop** disarms immediately.

The tray icon offers Arm demo session, Stop session, Recalibrate, Settings,
and Quit.

## On-screen status indicator

- A small always-on-top **status pill** sits in the bottom-right corner of the
  primary display and is always visible, so you can tell at a glance whether
  Heimdall is armed:
  - `HEIMDALL · OFF` — grey dot; disarmed, camera closed, nothing tracked.
  - `HEIMDALL · ARMING` / `CALIBRATING` — amber, pulsing.
  - `HEIMDALL · ACTIVE` — green, pulsing (eyes are being tracked).
  - `HEIMDALL · PAUSED` — blue (face lost; resumes automatically).
  - `HEIMDALL · FAULT` — red (session stopped; check Diagnostics).
  - State changes and clicks flash briefly with a label (`eyes active`,
    `long blink click`, `face lost`, `blink ignored`, …).
  - The pill is click-through, never steals focus, and is excluded from screen
    capture where supported (`WDA_EXCLUDEFROMCAPTURE` on Windows).
- While a session is armed, the overlay adds a thin **colored frame** around the
  screen (green while tracking, blue when paused, amber while calibrating)
  together with the reticle, dwell ring, click pulse, and calibration dots.
- The tray icon tooltip (`Heimdall — Off / Active / Paused / …`) and the main
  window header pill mirror the same state.

## Activation

| Platform | Default chord | Fallback | Notes |
| --- | --- | --- | --- |
| Windows | `Fn+Space` | `Ctrl+Alt+Space` | `Fn` is firmware-handled on most keyboards and may never reach Windows — if `Fn+Space` does nothing, set the fallback chord in Settings |
| macOS | `Fn+Space` | `Ctrl+Option` | `Fn` is delivered to macOS as the secondary-Fn flag; needs Accessibility + Input Monitoring permissions |
| Linux X11 | `Fn+Space` (config default) | `Ctrl+Alt+Space` | X11 rejects chords containing `Fn` (Fn is not visible to X11); use the `Ctrl+Alt+Space` fallback or a remapped chord |
| Linux Wayland | compositor shortcut → `heimdall toggle` | — | Apps cannot grab global keys or inject input directly |

- **Toggle** (default): press the chord to arm, press again to disarm.
- **Hold** (optional): armed while the chord is held; releasing disarms.
- **`Fn` caveat:** `Fn` is accepted as a chord modifier, but most Windows/Linux
  keyboards handle `Fn` inside firmware so the OS never sees it (macOS exposes
  `Fn`). If `Fn+Space` does nothing on your machine, set
  `hotkey.chord = "Ctrl+Alt+Space"` in Settings (the built-in fallback) or
  remap a key to an OS-visible chord (Karabiner-Elements on macOS,
  xremap/keyd on Linux; vendor software/keyboard firmware on Windows).
- The chord fires on **clean release** for modifier-only chords, so it never
  collides with OS/app shortcuts. Clicks are never allowed while activation
  chord modifiers are physically down (prevents Ctrl+click leaks).

## Calibration

Open **Calibration** to see the stored profile, run a recalibration demo, roll
back to the previous profile, or delete it.

- Keep your head roughly still and sit as you normally will.
- 9 points (3×3) are the default; 12/16-point grids are available in config
  for large displays.
- Points ignore the first 300 ms and collect for 900 ms (minimum 12 valid
  samples; up to 2 automatic retries per point).
- 5 validation points produce median/p90 error:
  - **Pass:** ≤ 2.0° median and ≤ 3.0° p90
  - **Warn:** ≤ 3.0° / ≤ 4.0° (requires explicit acceptance; profile marked degraded)
  - **Fail:** anything worse — recalibration blocked until fixed
- Profiles are encrypted locally (ChaCha20-Poly1305; master key wrapped with
  Windows DPAPI on Windows). The last 3 profiles are kept for rollback.
- Any display layout, scale, camera, or model change invalidates the
  fingerprint and prompts recalibration.

## Blink setup

The **Blink setup** tab measures:

1. **Baseline (5 s):** your natural blink durations → median and P99.
2. **Long-blink trials (3×):** close both eyes firmly ~0.5 s. Your intentional
   threshold is derived from these trials (clamped 350–700 ms) and always
   stays at least 60 ms above your natural P99.
3. **Wink trials (3×, optional):** clean single-eye closure test for the
   optional right-click gesture.

If your natural closures overlap comfortable intentional blinks, the routine
recommends **dwell-only** mode.

## Interaction

- **Dwell:** hold gaze steady for 700 ms (400–1200 configurable). A ring fills
  around the reticle; moving away cancels after a 150 ms grace; involuntary
  blinks pause the timer.
- **Long blink:** close both eyes for ≥ 450 ms (personalised); the click fires
  at the gaze position frozen at closure onset. Blinks during a saccade or
  unstable gaze are ignored.
- **Right click (optional):** enable `right_click = "wink"` after passing the
  wink test.
- **Safety guards:** arm grace (400 ms), pre-blink spatial stability, 400 ms
  post-click cooldown, re-arm requires movement ≥ 2° or a new fixation,
  foreground-window changes cancel pending gestures, physical mouse movement
  preempts gaze control for 1.5 s.
- **Face lost:** pauses immediately; auto-disarms after 10 s.

## Settings

The **Settings** tab edits and validates the TOML config:

- Activation: chord, mode, arm grace, valid-gaze requirement, face-lost timeout
- Intent: dwell, cooldown, re-arm movement, blink min/max, wink min,
  right-click gesture
- Cursor: deadband, smoothing (One-Euro / Kalman / none), mouse preemption
- Vision & overlay: target FPS, model id, overlay on/off, debug recording
- Changing the activation hotkey while armed disarms the session first.

## CLI reference (`heimdall`)

```bash
heimdall sim [--fps 30] [--json] [--verbose] [--strict-calibration] [--keep-data]
heimdall profile list | show | delete-calibration | rollback | delete-intent | delete-all
heimdall config show | validate | init | path
heimdall status
heimdall run            # live runtime wiring (Phase 4/5)
```

Global flags: `--config <path>` overrides the config file; `--data-dir <dir>`
or `HEIMDALL_DATA_DIR` overrides the data directory.

## Research tooling (`heimdall-research`)

```bash
heimdall-research info
heimdall-research synth --duration-ms 12000 --out session.json
heimdall-research metrics --errors-px 10,20,30,120 --latencies-ms 50,80,95,200
heimdall-research replay session.json
```

## Feature flags (`heimdall-vision`)

```bash
cargo check -p heimdall-vision --features onnx,camera
```

- `onnx` — ONNX Runtime (`ort`) sessions from a SHA-256-verified manifest,
  `OnnxFaceDetector` (`box5` output), `OnnxLandmarkDetector` (`geometry_v1`),
  `OnnxGazeEstimator` (L2CS-style bins + optional regression).
- `camera` — `NokhwaFrameSource` hardware webcam capture (camera thread).

## Troubleshooting

| Symptom | Fix |
| --- | --- |
| "Camera unavailable" | Close other apps using the camera; check OS camera privacy settings |
| Calibration fails | Improve lighting, remove glare, keep head still, retry |
| Tracking feels off | Recentre/recalibrate; keep lighting consistent; avoid slouching |
| Hotkey does nothing | Check conflicts in Settings; another app may own the chord; tray + CLI always work |
| Clicks don't fire | Release activation modifiers; wait for the 400 ms grace; check pending calibration acceptance |
| Overlay blocks clicks | Diagnostics → overlay click-through must be OK; disable overlay in Settings if not |
| Wayland | Use a compositor shortcut running `heimdall toggle` |

See [known-limitations.md](known-limitations.md) and [privacy.md](privacy.md).
