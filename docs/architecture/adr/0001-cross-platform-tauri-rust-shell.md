# ADR-0001: Cross-platform Tauri 2 shell with an all-Rust core and tooling

## Status
Proposed

## Context
Heimdall must be a cross-platform desktop app with a real-time per-frame pipeline that touches camera capture, OS-level keyboard hooks, pointer movement, click injection, and a transparent click-through overlay. The project decision is to implement the whole thing in **Rust only** — application, vision pipeline, OS adapters, research/replay/benchmark tools, and CLI — with no Python or other runtime in the repo or shipped product.

Requirements/forces:
- Low-latency, allocation-controlled pipeline with thread isolation from UI (see docs/08-latency-and-performance.md).
- Global hotkeys including modifier-only chords, low-level keyboard suppression, and synthetic input require native platform APIs (see docs/07-platform-integration.md).
- Must test core logic and the vision pipeline deterministically without hardware (replay, property tests), using the same code as production.
- Small team; avoid maintaining multiple UI toolkits or a second implementation of the pipeline for research.
- ML models are consumed as pinned ONNX artifacts through ONNX Runtime (`ort`); where upstream ships only research checkpoints, conversion to ONNX is a one-off external artifact step, not code in this repository.

## Decision
Build the app as a **Tauri 2 application** with an **all-Rust workspace** and a **minimal TypeScript/React webview UI**:
- `heimdall-core` — pure domain logic (FSMs, tracker, calibration math, intent), no I/O.
- `heimdall-config` — config schema, validation, encrypted calibration/intent profiles.
- `heimdall-vision` — camera capture (`nokhwa`) and ONNX Runtime inference (`ort`) for face detection, landmarks/iris, gaze, blink; model manifest and preprocessing.
- `heimdall-platform` — per-OS adapters for hotkeys, pointer/click injection, overlay window glue, displays, permissions.
- `heimdall-app` — Controller wiring, tray, local IPC/CLI, logging.
- `heimdall-research` — Rust binaries/crates for recording, replay, model bake-offs, benchmarks, and metrics reports, sharing `heimdall-core`/`heimdall-vision` with the app (not shipped in the installer).
- The web frontend is used only for settings, calibration wizard, first-run permissions, and the overlay HUD (reticle/dwell/status), fed by throttled (~30 Hz) state updates; it never participates in the hot path. It is the only non-Rust code in the project and exists because Tauri renders with a system webview.
- No Python anywhere: no Python runtime, scripts, notebooks, or research harness.

Rejected alternatives:
- **Electron:** larger binaries/memory, Node for native access, heavier runtime for a small always-installed utility; no advantage for the hot path.
- **Python app or Python research harness:** the project decision is Rust-only. A Python research stack would create a second implementation that can drift from the shipped pipeline — the opposite of the single-pipeline goal. A Python app adds heavy packaging, GIL/latency risks, and a larger permissions attack surface.
- **Pure-Rust UI toolkit (egui / Slint / iced) instead of Tauri:** would make even the UI layer Rust, but Tauri provides a mature, consistent settings/calibration form UI and transparent click-through overlay support across platforms with far less UI work; the UI is not on the hot path. Revisit if a strictly Rust-only UI becomes a hard requirement.
- **Native UI per platform:** more work for calibration UI consistency; overlay and settings do not need native widgets.

## Consequences
**Positive**
- Native access to all platform APIs without a runtime hop; hot path stays in Rust with deterministic tests.
- One implementation of the vision/tracker pipeline for research, replay, and production — benchmark metrics transfer directly to the app.
- Small install size and memory footprint (system webview instead of bundled Chromium); a shared core across OSes.
- Clear seam between UI and safety-critical logic (UI crash cannot break input guards).

**Negative**
- Three system webviews (WebView2, WKWebView, WebKitGTK) differ; transparent click-through overlay behavior (especially Linux/WebKitGTK) needs platform spikes and may require a native reticle fallback.
- Rust + ONNX Runtime (`ort`) integration effort for the vision stack; research/benchmark tooling takes more effort in Rust than in a scripting language, and model experiment iteration is slower.
- ONNX artifact acquisition: some candidate models/datasets are only published as research checkpoints, so a one-off external export step may be needed to produce the pinned ONNX artifacts.
- Platform adapter code (keyboard hooks/taps, injection) is nontrivial and security-sensitive; macOS TCC permissions and non-sandboxed distribution requirements need care.
- The webview is still a security surface: strict CSP, minimal Tauri command allowlist, no remote content.

**Revisit if**
- Overlay transparency/click-through is not achievable in the webview on a Tier-1 platform (switch overlay rendering to a small native window, keep Tauri for settings/calibration).
- `ort`-based vision integration cannot meet latency targets (fallback: lighter ONNX models, reduced input size/resolution, or a native helper process — still inside the same architecture seams).
- A strictly Rust-only UI is required (evaluate egui/Slint for settings and overlay).
