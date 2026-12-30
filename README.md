# Heimdall

> Webcam gaze control with blink-to-click for the desktop.

**Status: v0.2.0 — live webcam pipeline shipped** — 204 automated tests (unit, integration, property-based safety invariants, CLI end-to-end) plus real-hardware verification: bundled ONNX models (YuNet face detection + MobileGaze gaze estimation, hash-verified at startup), real webcam capture, per-user calibration validated at **median 1.62° / p90 3.36°** (Warn), live blink setup, and a switchable live/demo desktop backend. Default activation chord: `Fn+Space` (see the `Fn` caveat in the user guide). See [docs/test-report.md](docs/test-report.md) for details and the remaining manual acceptance checklist.

## What it is

Heimdall arms a short-lived **gaze session** when you press a keyboard chord (default `Fn+Space`; on keyboards/OSes where `Fn` is not exposed to the OS, use the OS-visible fallback `Ctrl+Alt+Space` in Settings). While armed, it tracks your eyes with an ordinary RGB webcam and moves the desktop pointer to where you are looking. You click with a deliberate long blink or a short dwell. Press the chord again to disarm — the camera and all tracking stop immediately.

The design target is a **general productivity shortcut**: arm, glance at a target, click, disarm.

## Why this shape

- **The model is a component, not the product.** Off-the-shelf gaze models + a short per-user calibration already reach usable accuracy. A custom-trained model is a later, optional research track.
- **Plain RGB webcam only.** No IR hardware, no vendor SDK. Accuracy comes from calibration and careful interaction design.
- **Gating is consent.** The camera is closed and no inference runs unless a session is armed.
- **Cross-platform desktop app** (Tauri 2 + Rust core), with Windows as the reference platform during early milestones.

## Key decisions

| ADR | Decision |
| --- | --- |
| [0001](docs/architecture/adr/0001-cross-platform-tauri-rust-shell.md) | Cross-platform Tauri 2 shell with an all-Rust core, research tooling, and CLI |
| [0002](docs/architecture/adr/0002-pretrained-gaze-model-with-personal-calibration.md) | Pretrained gaze model + per-user calibration; no from-scratch model training in v1 |
| [0003](docs/architecture/adr/0003-activation-gated-gaze-sessions.md) | All tracking gated behind an explicit, customizable keyboard chord |
| [0004](docs/architecture/adr/0004-plain-rgb-webcam-only.md) | Design for a plain RGB webcam; hardware eye-tracker is a future backend only |
| [0005](docs/architecture/adr/0005-real-cursor-with-overlay-reticle.md) | Move the real OS cursor; overlay only draws the reticle and feedback |

## Documentation index

Read in order for a full picture, or jump to what you need.

| Doc | Contents |
| --- | --- |
| [00 — Overview](docs/00-overview.md) | Product concept, scope, non-goals, principles, glossary, success criteria |
| [01 — Architecture](docs/01-architecture.md) | Components, threading, state machines, interfaces, error handling, repo layout |
| [02 — Gaze Estimation](docs/02-gaze-estimation.md) | Camera → face → landmarks → gaze model → feature vector; model survey; custom-model appendix |
| [03 — Calibration](docs/03-calibration.md) | Per-user mapping from model outputs to screen coordinates; protocol, validation, drift, storage |
| [04 — Blink & Intent](docs/04-blink-and-intent.md) | Blink detection, voluntary vs involuntary blinks, dwell, click arbitration, false-click budget |
| [05 — Activation & Hotkeys](docs/05-activation-and-hotkeys.md) | The activation gate, chord model, per-OS mechanics, lifecycle, camera privacy invariants |
| [06 — Interaction & Cursor](docs/06-interaction-and-cursor.md) | Cursor mapping, smoothing, fixation, overlay spec, click injection, safety guards |
| [07 — Platform Integration](docs/07-platform-integration.md) | Windows / macOS / Linux X11 / Wayland API details, permissions, coordinates, packaging |
| [08 — Latency & Performance](docs/08-latency-and-performance.md) | Stage budgets, adaptive degradation, resource and battery targets, profiling |
| [09 — Evaluation & Testing](docs/09-evaluation-and-testing.md) | Metrics, replay harness, test matrix, human study protocol, per-milestone acceptance gates |
| [10 — Privacy & Security](docs/10-privacy-and-security.md) | Data map, legal notes, threat model, storage, supply chain |
| [11 — Roadmap & Risks](docs/11-roadmap-and-risks.md) | Milestones M0–M5, exit criteria, risk register, open questions |
| [12 — Build Execution Plan](docs/12-build-plan.md) | Execution phases 1–5, issue breakdown, PR batching, testing-in-phase-5 rule |
| [User Guide](docs/user-guide.md) | Install, quick start, hotkeys, calibration, blink setup, interaction, settings, CLI reference |
| [Privacy Notice](docs/privacy.md) | Data map, camera guarantees, encryption, deletion, legal notes |
| [Known Limitations](docs/known-limitations.md) | Accuracy envelope, platform limits, build status, non-goals |
| [Test Report](docs/test-report.md) | Phase 5 automated suite summary, bugs found & fixed, end-to-end results, hardware checklist |

Architecture decision records live in [`docs/architecture/adr/`](docs/architecture/adr/).

## System at a glance

```
hotkey chord ──► Controller (activation FSM) ──► Camera ──► Vision pipeline ──► Tracker ──► Intent engine ──► Injector
                     │                             │            (face, landmarks,       (calibrated    (dwell / blink)   (cursor move,
                     │                             │             gaze, blink)           pointer)                       click)
                     ▼                             ▼                  │                     │                             │
                  Config &                    closed while           └─────────► Overlay (reticle, dwell ring, HUD hints) ◄─┘
                Calibration                    DISARMED
```

## Non-goals for v1

- Gaze typing, drag-and-drop, scrolling (structured as future work in [11 — Roadmap](docs/11-roadmap-and-risks.md))
- Gaming-grade latency or esports use
- IR hardware / vendor eye-trackers (pluggable backend later)
- Accessibility-grade guarantees for users with motor impairments (a possible later mode with stricter requirements)
- Training a custom gaze model (research appendix only)

## Conventions in these docs

- Every numeric value (timings, thresholds, sizes) is a **starting default, configurable** in the settings/config layer.
- "px" means logical desktop pixels unless a physical unit is stated.
- Latency and accuracy targets are **p95** unless stated otherwise.
- "Must / should / could" follow RFC 2119 intent.
- Revenue-safe assumption: all model and dataset licenses must be verified before shipping; see [09](docs/09-evaluation-and-testing.md) and [10](docs/10-privacy-and-security.md).

## Development

Requirements: Rust 1.92+ (stable; pinned via `rust-toolchain.toml`) and Cargo. The workspace is Rust-only — no Python or Node build step for the core crates.

```bash
cargo check --workspace
cargo check --workspace --all-targets --features live   # full check incl. camera + ONNX
cargo test --workspace --features live                   # 204 tests
cargo run -p heimdall-app --features live -- models verify
cargo run -p heimdall-app --features live -- camera list
cargo run -p heimdall-app --features live -- camera check --frames 30
cargo run -p heimdall-app --features live -- run --arm --once # live CLI session
cargo run -p heimdall-app -- sim                          # headless end-to-end simulation
cargo run -p heimdall-research -- info
```

Workspace layout: `crates/heimdall-core` (pure domain logic), `heimdall-config`, `heimdall-vision`, `heimdall-platform`, `heimdall-app`, `heimdall-research`, and `src-tauri` (desktop shell + `ui/` webviews). Architecture details live in [docs/01-architecture.md](docs/01-architecture.md); phase plan in [docs/12-build-plan.md](docs/12-build-plan.md).

### Tests

```bash
cargo test --workspace --features live    # 204 tests (unit, integration, property, CLI e2e, live mocks)
cargo test -p heimdall-core --test safety_property_tests
```

The suite covers the activation FSM, chord parsing/detection, tracker math, calibration, blink taxonomy and intent engine, adaptive degradation, encrypted profile storage, blink setup, calibration flow, controller integration (arm → calibrate → track → click → disarm, modifier-leak blocking, pause/timeout, fault recovery, mouse preemption, lifecycle notices), the full simulation runner, both CLI binaries, platform adapters, property-based safety invariants, the YuNet decoder and gaze ONNX decode parity, webcam geometry (synthetic frames), model provisioning/self-heal, the live runtime pump, and the switchable desktop backend wrappers. See [docs/test-report.md](docs/test-report.md) for coverage details, bugs found during testing, and the manual acceptance checklist.

### Desktop app (Tauri 2)

```bash
cargo run -p heimdall-desktop    # live features enabled by default
```

The desktop shell runs a **switchable live/demo backend**. The live backend uses your webcam with the bundled ONNX models (provisioned to `%APPDATA%\heimdall\models` and SHA-256 verified on startup), real OS pointer injection, and the real display/foreground providers; the deterministic **scripted demo backend** remains available for practice without a camera. **Start live session** arms a real session: framing check → 9-point live calibration (900 ms settle + 2 s collect per point; a Warn result pauses with accept/reject) → tracking with dwell / long-blink clicks. **Run live blink setup** opens the camera for ~30 s to derive your personal intentional-blink threshold. The camera opens only while armed or during explicit blink setup and always closes on disarm/stop/quit. An always-on-top **status pill** (bottom-right, click-through) shows `HEIMDALL · OFF / ARMING / CALIBRATING / ACTIVE / PAUSED / FAULT`, and the overlay adds a thin colored frame while a session is armed. See [docs/user-guide.md](docs/user-guide.md), [docs/privacy.md](docs/privacy.md), and [docs/known-limitations.md](docs/known-limitations.md).

## Open questions to settle before M1

Tracked in [11 — Roadmap & Risks § 5 Open questions](docs/11-roadmap-and-risks.md#5-open-questions). Defaults are documented throughout and can be changed without affecting architecture.
