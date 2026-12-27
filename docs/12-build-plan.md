# 12 — Build Execution Plan (Phases 1–5)

This is the implementation roadmap used to build Heimdall. It maps the architecture docs into four delivery phases plus a final verification phase.

**Rule for execution:** Phases 1–4 contain **no tests** (`#[test]`, property tests, integration tests). All tests are written in **Phase 5**, which is end-to-end verification and test coverage of the whole product. Each phase is delivered as one batch PR covering that phase's issues (5+ issues per PR).

The architecture design lives in docs 00–11 and the ADRs. This document is about *order of work*.

## Summary

| Phase | Name | Focus | PR |
| --- | --- | --- | --- |
| 1 | Foundation & Core Engine | Rust workspace, domain types, activation FSM, config/chords, tracker math, calibration model, intent engine, research/replay formats | Batch PR #1 |
| 2 | Runtime, Vision & Windows Platform | Controller orchestration, vision pipeline, camera service, Windows hotkey hook + injector, calibration flow + encrypted profiles, headless CLI/simulation, blink setup | Batch PR #2 |
| 3 | Desktop App & UX | Tauri 2 shell, settings + calibration + blink setup UI, overlay HUD, first-run wizard, diagnostics, profile management | Batch PR #3 |
| 4 | Cross-platform, Runtime Vision & Release Hardening | macOS adapter, Linux X11 adapter + Wayland external trigger, ONNX Runtime estimator, degradation ladder, lifecycle hardening, docs/license/packaging/CI build | Batch PR #4 |
| 5 | Testing & End-to-End Verification | Unit tests, property tests, integration tests, replay goldens, platform/CLI tests, CI test workflow, bugfix sweep, release checklist | Batch PR #5 |

## Phase 1 — Foundation & Core Engine

**Goal:** a compiling Rust workspace with all pure logic in place: session state machine, chord model, config, tracker math, calibration, intent engine, and replay/research data formats.

Issues:
1. Scaffold Cargo workspace, crates, and project tooling
2. Core domain types and activation FSM (session epoch, states, transitions, guards)
3. Config schema, defaults, validation, and chord model
4. Tracker math: One-Euro filter, deadband, fixation/saccade detection, mouse preemption
5. Calibration model: ridge regression fit/predict, profile schema, fingerprint, validation metrics
6. Intent engine: eye closure detector, blink taxonomy, dwell, click arbitration FSM
7. Research crate: replay data format, synthetic stream generator, metrics report CLI

**Exit criteria:** `cargo check --workspace` passes; every subsystem has typed interfaces and documented defaults matching docs 01–09; no tests yet.

## Phase 2 — Runtime, Vision & Windows Platform

**Goal:** a working headless application on Windows: controller + vision pipeline + camera service + real OS hotkey/injection adapters + calibration flow + profile persistence + simulation CLI.

Issues:
8. Controller orchestration: session lifecycle, epoch gating, injection permit, disarm triggers
9. Vision pipeline: frame types, features, quality gates, estimator traits, ONNX preprocessing/manifest
10. Camera capture service: open/close lifecycle, latest-frame slot, hardware + synthetic sources
11. Windows hotkey service: low-level keyboard hook, clean release, Win suppression, Esc cancel, physical modifier mask
12. Windows pointer/click injector, foreground monitor, and display enumeration
13. Calibration flow engine and encrypted profile persistence
14. Headless app CLI + simulation runner: arm/track/click pipeline end to end without UI
15. Blink setup routine: per-user threshold calibration state machine

**Exit criteria:** `heimdall`/CLI can arm, run a simulated (and optional camera) session, execute calibration, and inject real pointer/click actions on Windows; no tests yet.

## Phase 3 — Desktop App & UX

**Goal:** the Tauri desktop application: tray, settings, calibration wizard, blink setup, overlay HUD, onboarding, diagnostics.

Issues:
16. Tauri 2 app shell: tray, windows, commands/events bridge, single instance, overlay window
17. Calibration UI wizard and settings pages wired to core/profile store
18. Overlay HUD: reticle, dwell progress ring, click flash, state chips, click-through window
19. First-run permissions/onboarding wizard and diagnostics panel
20. Overlay window platform glue and reticle fallback
21. Profile management, recalibration/recentre actions, and delete-all-data flow

**Exit criteria:** app launches, tray/window(s) work, UI drives calibration and settings through the Rust core, overlay renders and is click-through on Windows; no tests yet.

## Phase 4 — Cross-platform, Runtime Vision & Release Hardening

**Goal:** cross-platform adapters, real ONNX Runtime/camera integration, performance degradation, lifecycle hardening, docs and release configuration.

Issues:
22. macOS platform adapter: CGEventTap hotkey, CGEvent injection, TCC permission checks, panel overlay
23. Linux X11 adapter (XGrabKey/XTest/overlay) and Wayland external-trigger support
24. Real vision runtime: ONNX Runtime (`ort`) estimator, model manifest verification, preprocessing
25. Adaptive performance degradation ladder and diagnostics counters
26. Lifecycle hardening: lock/sleep/display-change/camera-unplug/permission-revocation hooks; logging redaction
27. User docs, privacy notice, known limitations, licensing, packaging/signing config, and CI build workflow

**Exit criteria:** workspace + app build on Windows (all-target code compile-checked where possible); README/user docs complete; build workflow present; no tests yet.

## Phase 5 — Testing & End-to-End Verification

**Goal:** full automated test coverage and end-to-end verification of the product; fix everything uncovered.

Issues:
28. Core unit tests: activation FSM, chord, config, tracker, calibration, intent
29. Property tests for safety invariants: no injection while disarmed, epoch isolation, modifier leak, atomic taps, disarm ordering
30. Integration tests: controller + synthetic camera/vision + mock injector end-to-end flows
31. Replay/golden metric tests and calibration/intent session tests
32. Windows platform tests and CLI end-to-end tests
33. CI test workflow, final end-to-end verification, bugfix sweep, release checklist

**Exit criteria:** `cargo test --workspace` green, CI passes, safety invariants proven by property tests, full simulated session works end to end, known limitations documented.
