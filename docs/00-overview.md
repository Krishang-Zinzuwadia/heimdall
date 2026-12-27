# 00 — Overview

## 1. Purpose of this document set

These docs specify **Heimdall**, a cross-platform desktop application that lets a person point and click with their eyes using a plain RGB webcam, activated only while a keyboard chord is held or toggled on.

The docs are implementation-ready: each subsystem has defined inputs/outputs, state machines, default parameters, failure handling, and acceptance criteria. They are written to be edited — when an experiment contradicts an assumption, update the relevant doc and note the decision.

## 2. Product summary

Heimdall adds a temporary **gaze session** to the desktop:

1. The user presses the activation chord (default `Fn+Space`; fully customizable, with the OS-visible fallback `Ctrl+Alt+Space` for keyboards/OSes where `Fn` is not exposed to the OS).
2. Heimdall opens the camera, waits for a face lock, and begins moving the desktop pointer toward where the user looks.
3. The user clicks by either **dwelling** on a target (default 700 ms) or performing an **intentional long blink** (default ≥ 450 ms).
4. The user presses the chord again (or `Esc`) to disarm. The camera closes, the overlay disappears, and no tracking runs.

While disarmed, Heimdall is inert: no camera handle, no frames, no inference, no pointer movement, no injected input.

## 3. Why software around a model (not a model from scratch)

This is the project's foundational bet (see [ADR-0002](architecture/adr/0002-pretrained-gaze-model-with-personal-calibration.md)):

- **Gaze direction from a face image is a mature research problem.** Pretrained appearance-based models (L2CS-Net-class, ETH-XGaze-class) and face-landmark/iris models provide good raw gaze and eye-geometry signals.
- **Accuracy on a specific user comes from calibration, not from a bigger network.** Mapping the model's gaze/head/eye features to screen coordinates with a per-user regressor trained in ~30 seconds typically cuts error roughly in half compared to the uncalibrated model.
- **Training a model from scratch needs data we don't have.** Public datasets (GazeCapture, MPIIFaceGaze, ETH-XGaze, Gaze360, EVE) exist but generalise imperfectly to arbitrary webcams, lighting, and people; collecting a personal labelled dataset is only worth it *after* the rest of the system works.
- **The hard problems are interaction problems**: activation gating, calibration UX, blink-vs-intent disambiguation, jitter, latency, modifier-key hazards, OS input injection permissions, and failure recovery. Those are software.

Custom ML is therefore limited in v1 to **optional, small, user-specific classifiers** (e.g., refining intentional-blink detection) explored in the research track (M5).

## 4. Target user and scenarios

**Primary user:** a desktop user with a built-in or USB webcam who wants hands-free pointing for short bursts — not continuous all-day operation.

**Representative scenarios:**

| Scenario | What the user does |
| --- | --- |
| "Click that button across the screen" | Arm chord → look at button → dwell or long blink → disarm |
| "Open a far-off toolbar item" | Arm → glance to item, settle → long blink → disarm |
| "Hover to read a tooltip" | Arm → look at icon → hold gaze → read → disarm; no click needed |
| "Do several clicks" | Arm once, make successive clicks with cooldown/reset rules, then disarm |

**Not designed for:** precision drawing, text editing, long typing sessions, gaming, or users who cannot reliably blink/wink/fixate without fatigue (a future accessibility mode would need different, stricter requirements).

## 5. Scope

### In scope for v1

- Activation via a configurable keyboard chord, with toggle (default) and hold modes; camera + inference strictly off while disarmed.
- Plain RGB webcam capture (640×480@30 minimum, 720p preferred) with a pluggable camera layer.
- Face detection, face/eye/iris landmarks, eye-closure signal, and a pretrained gaze model running locally.
- Per-user, per-display calibration (9 points default; 12/16 optional) with validation, drift handling, and local encrypted storage.
- Calibrated pointer mapping to the real OS cursor with smoothing, fixation filtering, and safety guards.
- Dwell-to-click and intentional-blink-to-click; optional right-click gesture (off by default).
- Minimal overlay: reticle, dwell progress ring, state hints (tracking, no face, calibration prompt, armed).
- Cross-platform architecture and adapters: Windows 10/11 and macOS 13+ first-class; Linux X11 supported; Linux Wayland best-effort with documented limits.
- Config file + settings UI; calibration UI; tray/menu-bar presence; local channels for external triggers (`heimdall toggle`).
- Local-only processing, no network requirement, privacy controls and delete-all-data.

### Out of scope for v1 (tracked in [11 — Roadmap](11-roadmap-and-risks.md))

- Drag-and-drop, scrolling, gaze typing, radial menus, target snapping, precision zoom.
- Multiple simultaneous users or user recognition.
- Mobile, VR/AR, or browser-only deployment.
- Training or redistributing a custom gaze model.
- Vendor eye-tracker backends (Tobii/Pupil) and IR cameras — the gaze-estimator interface is designed so a backend can be added later.
- Continuous all-day hands-free operation and dedicated accessibility certification.
- `Fn`-based chords (see [05 — Activation & Hotkeys § 4 Fn key caveat](05-activation-and-hotkeys.md#4-fn-key-caveat)).

## 6. Core design principles

1. **Model is swappable; product is the pipeline.** Every ML stage hides behind a trait (`GazeEstimator`, `BlinkDetector`, `LandmarkDetector`). No business logic depends on a specific network.
2. **Calibration beats model size.** Prefer a better calibration flow and regressor over a larger network.
3. **Activation is consent.** Camera access, inference, and pointer control exist only inside an armed session. Closing the camera on disarm is a hard invariant.
4. **Never click unexpectedly.** Every click path has explicit guards: armed state, current session epoch, chord keys released, gaze valid and stable, cooldown, and pre-blink spatial consistency. Missing a click is acceptable; a false click is not.
5. **Local-only biometrics.** Frames live in memory only and die with the session. Nothing leaves the machine; no telemetry by default.
6. **Fail safe and fail soft.** Any unexpected condition disarms or pauses — never continues injecting input. Disarm always releases injected buttons before closing the camera.
7. **Measure in degrees, normalise in pixels.** Accuracy targets are angular; pixel guidance is given for a reference display (≈38 px per degree at 60 cm on a 24″ 1080p monitor).
8. **Deterministic state machines.** Controller and intent logic are explicit FSMs with conformance tests and property tests (e.g., "no injection while disarmed").
9. **User-tunable intent.** Intentional blink thresholds are calibrated to the user's own blink behaviour, not hard-coded from population statistics.
10. **Simplicity first.** Ridge regression before MLP; a single calibrated display before multi-monitor fusion; dwell + long blink before a zoo of gestures.

## 7. System context

```
┌────────────────────────────── User ──────────────────────────────┐
│  presses keyboard chord · looks at screen · blinks intentionally │
└───────────────┬──────────────────────────────────┬───────────────┘
                │ keyboard events                  │ gaze / blinks
                ▼                                  ▼
        ┌───────────────┐   frames    ┌──────────────────────────┐
        │  Hotkey layer │◄────────────┤  RGB webcam (built-in /  │
        │  (low-level   │             │  USB, 30 fps)            │
        │   hook / tap) │             └────────────┬─────────────┘
        └───────┬───────┘                          │
                │ chord events                     ▼
        ┌───────▼─────────────────────────────────────────────────────┐
        │                      Heimdall app (local)                     │
        │  Controller ─ Camera ─ Vision ─ Calibration ─ Tracker       │
        │      │                     │         │          │           │
        │      ▼                     ▼         ▼          ▼           │
        │  Config / Overlay      Quality    Intent ───► Injector      │
        └──────┼────────────────────────────────────────────────┬─────┘
               │                                              │ OS input APIs
               ▼                                              ▼
        Config + encrypted                          Desktop: pointer movement,
        calibration profile                         clicks, focused app / OS UI
```

## 8. Session lifecycle at a glance

```
DISARMED ──chord──► ARMING ──face ok + calibration ok──► TRACKING ──chord/Esc/limits──► DISARMING ──► DISARMED
   ▲                   │                                     │
   │                   ├─ no calibration ──► CALIBRATING ────┘
   │                   └─ camera/permission error ───────────┘
   └─────────────────────────── any fault / session lock / camera unplugged ─────────────┘
```

Full state tables, timings, and invariants are in [01 — Architecture](01-architecture.md) and [05 — Activation & Hotkeys](05-activation-and-hotkeys.md).

## 9. Success criteria (top level)

Detailed definitions and test procedure are in [09 — Evaluation & Testing](09-evaluation-and-testing.md).

| Criterion | Target |
| --- | --- |
| Calibrated pointer error, typical user | median ≤ 2.0°, p90 ≤ 3.0° (after 9-point calibration) |
| Dwell click hit rate on 96 px targets | ≥ 90% |
| Intentional blink click recall | ≥ 95% of deliberate attempts |
| False clicks | ≤ 0.2 per minute while tracking; zero while disarmed |
| Gaze-to-pointer latency | ≤ 150 ms p95 at 30 fps |
| Arm-to-pointer-ready latency | ≤ 600 ms p95 |
| Camera open while disarmed | never (0 ms) |
| Modifier-leak clicks (e.g., Ctrl+click because chord held) | never (safety invariant) |
| Calibration time | ≤ 30 s for a full 9-point calibration |

## 10. Constraints and assumptions

- **Hardware:** plain RGB webcam. Typical laptop webcam: 720p, 30 fps, rolling shutter, auto-exposure, 50–80 cm viewing distance.
- **OS:** desktop OSes with global input hooks and synthetic input injection. Wayland is constrained by design (see [07](07-platform-integration.md)).
- **No cloud dependency.** The app must work offline after installation. Models are bundled (or downloaded once with signed hashes); inference is local.
- **Languages:** Rust for everything — application core, vision pipeline, OS adapters, research/replay/benchmark tooling, and CLI. The only non-Rust code is the Tauri webview UI (TypeScript/React for settings, calibration wizard, and overlay HUD). No Python in the repo or shipped product.
- **Security posture:** the app requests high-trust OS permissions (Accessibility/Input Monitoring on macOS, low-level keyboard hook on Windows). It must behave conservatively and disclose why.
- **Team/scale assumption:** small project; avoid distributed systems, microservices, and premature abstraction. One desktop process.

## 11. Glossary

| Term | Meaning |
| --- | --- |
| **Gaze session** | The period during which Heimdall is armed and may capture/track/inject. |
| **Armed / DISARMED** | Whether a gaze session is active. Disarmed means camera closed and no tracking. |
| **Chord** | The key combination that toggles/arms a session. |
| **Arming** | Transition state: opening camera, waiting for face lock and chord release. |
| **Calibration** | Per-user (and per-display) fit from model features to screen coordinates. |
| **Fixation** | Gaze held on one location (dispersion ≤ ~1.2° over ~120 ms). |
| **Saccade** | Fast gaze jump between fixations; pointer should not chase it mid-flight. |
| **Dwell** | Holding gaze on a location for a set duration to trigger a click. |
| **Intentional blink** | A deliberately prolonged eye closure used as a click gesture. |
| **Involuntary blink** | Normal reflex blink (~80–400 ms); never triggers a click. |
| **Wink** | Closure of one eye only; optional right-click gesture. |
| **Midas touch** | The problem that "looking at something" would click everything unless intent is gated. |
| **Session epoch** | Monotonic counter incremented on every arm/disarm; stale frames/events carrying an old epoch are discarded. |
| **Reticle** | Overlay marker drawn at the gaze pointer; visual feedback for the user. |
| **EAR** | Eye Aspect Ratio — geometric eye-openness measure from landmarks. |
| **Blendshape score** | Model output (0–1) for facial expressions such as `eyeBlinkLeft/Right`. |
| **Modifier leak** | An injected click inheriting physically held chord modifiers (e.g., Ctrl+click) — a safety bug to prevent. |
| **Replay corpus** | Recorded video + ground-truth events used for deterministic offline evaluation. |
| **Drift** | Gradual increase in calibration error due to posture, camera, or lighting changes. |
