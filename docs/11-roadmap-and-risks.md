# 11 — Roadmap & Risks

## 1. Phasing principles

- **De-risk the fundamentals first:** plain-RGB accuracy, blink separation, and the activation gate are the three things most likely to kill the product. Prove them before polishing a cross-platform shell.
- **Rust end to end.** One language and one pipeline for research, replay, and production; the same `heimdall-vision`/`heimdall-core` code runs in the benchmark binaries and in the app, so nothing needs porting and metrics transfer directly. Everything is testable without hardware from day one.
- **Safety gates precede feature gates.** False clicks and modifier leaks are stop-ship (see [09 § 9](09-evaluation-and-testing.md#9-bug-severity-and-triage)).
- **No custom model training until the interaction product works** and only if gates in [02 § 8](02-gaze-estimation.md#8-research-appendix--training-our-own-model-m5-conditional) pass.
- **One platform end-to-end first (Windows), then parity.** The architecture is cross-platform from the start; porting is a milestone, not a rewrite.

## 2. Milestones

### M0 — Research harness & model bake-off

**Goal:** prove that a plain RGB webcam + pretrained model + personal calibration can meet accuracy/latency expectations, and choose the vision stack.

**Deliverables:**
- Rust research crate (`heimdall-research`): capture + recording, replay runner, benchmark binaries, metrics report generator. Vision path via `ort`: YuNet-class face detector, candidate ONNX landmark models, candidate gaze models (L2CS-Net-class, lightweight fallback, ETH-XGaze-class), blendshape vs EAR closure signal.
- Internal replay corpus: ≥ 5 participants (consenting team/friends, diverse conditions per [09 § 4.2](09-evaluation-and-testing.md#42-internal-replay-corpus-local-consent-based)); ≥ 5 h labelled.
- Prototype 9-point calibration + ridge regressor offline experiment.
- Blink signal analysis report (blendshape vs EAR, natural blink duration distributions, separation of intentional vs involuntary closures).
- Model/licence/ONNX feasibility report; chosen default + fallback candidates for M2.
- Feature-vector v1 frozen ([02 § 4](02-gaze-estimation.md#4-feature-vector-specification)).

**Exit criteria:** [09 § 8 M0](09-evaluation-and-testing.md#m0--research-harness--model-bake-off). Key: calibrated median ≤ 2.5°, p90 ≤ 4.0°; calibration reduces error ≥ 30%; CPU latency fits budget or fallback identified; zero blink false candidates in natural replay.

**Primary risks addressed:** plain RGB accuracy, blink ambiguity, latency feasibility.

### M1 — Calibration & pointer prototype

**Goal:** a usable calibration experience and controllable cursor (early Rust desktop prototype on the Windows dev machine).

**Deliverables:**
- Full calibration protocol implemented: 9-point (12/16 optional), validation, Pass/Warn/Fail reporting, encrypted profile persistence, fingerprint invalidation.
- Tracker: calibration mapping → fixation detection → deadband → One-Euro smoothing → cursor mapping → OS pointer movement (real cursor); debug overlay.
- Replay runner + golden metrics; property tests for tracker math.
- First pilot study (n = 5–8): calibration UX, cursor control, accuracy/jitter, time-to-click.
- Blink setup prototype (if M0 shows promise) or deferred decision.

**Exit criteria:** [09 § 8 M1](09-evaluation-and-testing.md#m1--calibration--pointer-prototype). Key: median ≤ 2.0°, p90 ≤ 3.0°; calibration ≤ 30 s; jitter ≤ 8 px; ≥ 4/5 pass first attempt.

### M2 — Activation gate & intent engine (Tauri/Rust)

**Goal:** the product as an armable session — hotkey gate, dwell and long-blink clicks, safety guards, prototype UI shell.

**Deliverables:**
- Rust workspace scaffolding (`heimdall-core`, `-config`, `-vision`, `-platform`, `-app`), Tauri app with tray, settings, overlay.
- Windows platform adapters: low-level chord hook (clean release, Win suppression, Esc consumption, physical modifier mask), `SendInput` pointer/click, overlay window, foreground-change hook, camera capture (`nokhwa` or chosen crate), ONNX vision pipeline (chosen models from M0).
- Controller activation FSM + epoch guards; Camera lifecycle; privacy invariants; crash-safe disarm.
- IntentEngine: dwell + long-blink click, spatial/guard rules, cooldown, re-arm, mouse preemption; per-user blink setup.
- Overlay: reticle, dwell ring, click flash, state chips.
- Property tests for FSMs and guards; HIL tests for hotkey/injection/camera gate.
- Study/pilot (n = 8–12) on Windows: false clicks, hit rates, blink recall, safety scenarios.

**Exit criteria:** [09 § 8 M2](09-evaluation-and-testing.md#m2--activation-gate--intent-engine-rusttauri-app-skeleton). Key: false clicks ≤ 0.2/min; blink recall ≥ 95%; 96 px dwell hit ≥ 90%; all safety invariants; arm p95 ≤ 600 ms.

### M3 — Cross-platform & packaging

**Goal:** cross-platform desktop app with installers, permissions UX, and documented platform limits.

**Deliverables:**
- macOS adapter: CGEventTap (Accessibility/Input Monitoring), CGEvent pointer/click with flags cleared, NSPanel overlay, TCC checks/revocation, permissions wizard, notarized app.
- Linux X11 adapter: XGrabKey key chords (config default `Fn+Space`, but X11 rejects `Fn`; use the `Ctrl+Alt+Space` fallback), XTest, overlay, XRandR/display handling, AppImage/deb.
- Wayland spike: portal RemoteDesktop + `heimdall toggle` compositor shortcut; go/no-go; documented limitations; UI adjustments.
- Multi-monitor calibration on-demand; mixed-DPI handling; display-change disarm.
- Settings UI complete (chord recorder, modes, thresholds), first-run wizard, practice sandbox, diagnostics panel.
- External trigger CLI/IPC; single-instance; auto-start optional; packaging pipelines with signing.
- Platform acceptance matrix run.

**Exit criteria:** [09 § 8 M3](09-evaluation-and-testing.md#m3--cross-platform--packaging) and [07 § 10](07-platform-integration.md#10-platform-acceptance-matrix-m3).

### M4 — Hardening & release candidate

**Goal:** shippable v1.0.

**Deliverables:**
- Performance optimisation: quantisation, model choices, degradation ladder, battery/idle profile verified; performance baseline JSON.
- Reliability: drift detection + quick check + recentre; calibration history/rollback; failure-path polish; error copy.
- Safety review: property tests expanded, fuzzing of event streams, modifier-leak re-verification, crash tests.
- Human study n ≥ 8 on final builds for acceptance; final privacy/security checklist; supply-chain pinning/audit; signed installers/updates.
- User documentation: quick start, calibration guide, blink tuning, troubleshooting, known limitations, privacy.
- Release candidate + beta feedback loop.

**Exit criteria:** [09 § 8 M4](09-evaluation-and-testing.md#m4--hardening--release-candidate).

### M5 — Post-1.0 research & extensions (prioritised by user feedback)

- Personal refinement adapter / learned intent classifier (after [02 § 8](02-gaze-estimation.md#8-research-appendix--training-our-own-model-m5-conditional) gates).
- Precision mode, drag-and-drop, scrolling, gaze typing companion, radial clicks, per-app profiles.
- Hardware eye-tracker backend (Tobii/Pupil) behind `GazeEstimator` — near-zero vision change, higher accuracy; potential accessibility mode with stricter validation.
- Accessibility mode (longer dwell, larger targets, alternative triggers, calibration assistance) — needs separate user research and reliability bar.
- 60 fps fast mode; multi-user named profiles; cloud-free backup/export of calibration (opt-in).
- Mobile/browser exploration (WebGazer-class; independent feasibility doc).

## 3. Workstreams

| Workstream | M0 | M1 | M2 | M3 | M4 |
| --- | --- | --- | --- | --- | --- |
| Vision/ML | Model bake-off, feature spec | Calibration regressor | Rust vision pipeline | Optimisation, parity | Quantisation, tuning |
| Interaction | Blink signal analysis | Tracker/fixation/smoothing | IntentEngine, guards, overlay | Overlay parity, multi-display | Drift UX, polish |
| Platform | Recording tools (Win) | Pointer + overlay prototype | Windows adapters complete | macOS, X11, Wayland spike, packaging | Signing, updates, hardening |
| Quality/Study | Corpus + replay harness | Pilot n=5–8 | Pilot n=8–12 | Matrix + scripted HIL | Study n≥8, audit, final gates |
| Product/UX | Docs, decisions | Calibration UX | Blink setup, HUD, settings | First-run wizard, CLI/IPC, practice | Docs, privacy notice, release notes |

## 4. Risk register

Likelihood/impact: H/M/L. Status: open/mitigating/closed.

| ID | Risk | L | I | Mitigation | Trigger to revisit |
| --- | --- | --- | --- | --- | --- |
| R1 | Plain RGB webcam accuracy below usability threshold (targets too small, head motion) | M | H | Calibration + feature-rich regressor; model bake-off; large-target-first guidance; precision mode later; consider higher-res camera requirement | M0 gate fails (median > 2.5° / p90 > 4°) |
| R2 | Blinks too ambiguous for some users (dry eyes, long natural blinks, inability to wink) | M | H | Per-user blink setup; clamp thresholds to natural P99; dwell-only fallback; right-click optional; never force bad thresholds | Natural-blink replay shows overlap; study participants struggle |
| R3 | False clicks on dangerous UI (safety incident) | L | H | Guard stack (activation, grace, spatial, cooldown, re-arm, chord release, foreground change); property tests; S1 severity; docs warning | Any S1 bug in pilot |
| R4 | Modifier leak (Ctrl+click) from held chord | M | H | Clean-release toggle; arm only after chord release; atomic mask check in injector; hold-mode suppression + platform gating | Any test failure; hold mode platform support |
| R5 | Windows low-level hook blocked/flagged (anti-cheat, EDR) or limits in elevated apps | M | M | Sign binaries, document; fallback key-chord hotkey API; external trigger/tray; never auto-elevate; clearly state elevated-window limitation | User reports; HIL matrix |
| R6 | macOS TCC friction (Accessibility/Input Monitoring, secure input) | M | M | Clear wizard, deep links, re-check, disarm on revocation, non-sandboxed hardened runtime; document secure input limits | M3 spike |
| R7 | Wayland lacks pointer injection / global chords | H | M | External trigger via compositor shortcut; portal RemoteDesktop best-effort; overlay only on wlroots; honest UI; go/no-go in M3 | M3 spike |
| R8 | Camera open latency makes arming feel slow | M | M | Pre-negotiated format cache, lowest-latency capture backends, arm budget + spinner, warm models (not camera) | Arm p95 > 600 ms |
| R9 | Calibration fatigue/confusion → low acceptance rate | M | M | ≤ 30 s flow, clear instructions, retries, validation feedback, practice sandbox, test with 5–8 users early | M1 participants fail first attempt |
| R10 | Multi-monitor + mixed DPI complexity | M | M | v1 on-demand per-display calibration, clamp/select heuristics, disarm on layout change, explicit mixed-DPI tests | M3 matrix |
| R11 | Model/dataset licence forbids redistribution or commercial use | M | H | Licence audit in M0; prefer permissively licensed models or replace; bundle only verified assets; pinned manifest | M0 licence report |
| R12 | ONNX model acquisition/export or `ort` integration is painful or slow | M | M | `ort` + `nokhwa` spike in M0; prefer models with ONNX artifacts (or one-off external conversion producing pinned ONNX artifacts); manifest hash verification; lighter fallback model if latency is the issue | M0/M2 feasibility check |
| R13 | Overlay transparency/click-through/topmost issues per OS/webview | M | M | Early M2/M3 spikes; native fallback for reticle rendering (small Rust-drawn window) if webview fails on Linux; self-test at startup | Spike results |
| R14 | "Custom model" scope creep diverts from interaction work | M | M | ADR-0002; gates in [02 § 8](02-gaze-estimation.md#8-research-appendix--training-our-own-model-m5-conditional); M5 only; roadmap explicitly stages it | Backlog requests; accuracy gate fails |
| R15 | User expectations mismatch (thinks it fully replaces mouse for everything) | M | M | Docs/onboarding set scope: large targets, short bursts, arm-first; practice sandbox; known-limitations page | Study feedback; support questions |
| R16 | Battery/CPU drain on laptops | L | M | 30 fps cap, strict idle profile, CPU-only budget, degradation ladder, adaptive model | Idle > 0.1% CPU; study battery complaint |
| R17 | Supply chain / model tampering | L | M | SHA-256 manifest, signed releases/updates, pinned deps, audit, no remote model loading | Security review |
| R18 | Dwell on moving/animating content or video playback misfires | L | M | Foreground change cancel, re-arm rule, dwell radius, cooldown; documents say arm when target is stable | False clicks in study |
| R19 | Foreground/window change between gesture and click lands wrong | L | M | Foreground-change cancel; fresh fixation; pointer-move right before tap | Study edge cases |
| R20 | Session fatigue / eye strain from prolonged use | M | L | Product framing as short bursts; auto-disarm idle option; rest tips; keep sessions short in practice flows | User feedback |

## 5. Open questions

Defaults are chosen in the docs; these can be settled before M1/M2 without architectural change:

1. **Default chord confirmation:** default is `Fn+Space` (user request), with `Ctrl+Alt+Space` as the OS-visible fallback. Confirm on hardware where `Fn` is not delivered to the OS (most Windows/Linux keyboards).
2. **Mode default:** toggle (recommended). Do you want hold/push-to-arm as the default instead (closer to a momentary key switch)? Hold has modifier-cleanup complexity; toggle is safer and faster to use.
3. **Right-click gesture:** off by default in v1 (wink optional). Do you want wink enabled by default after setup passes?
4. **Overlay look:** reticle ring 24–32 px, dwell arc, minimal HUD chips — any visual direction preferences?
5. **Multi-monitor v1:** primary display only, or per-display on-demand calibration in M3? (Doc default: on-demand.)
6. **macOS/Linux priority:** macOS before Linux? (Doc assumes macOS first.)
7. **Custom model appetite:** confirm M5-only research path (doc default) versus pulling personalisation earlier if M0 accuracy disappoints.
8. **Privacy stance:** keep telemetry completely off (no opt-in UI) — doc default yes; confirm.
9. **Name/branding:** "Heimdall" used throughout as working name.

## 6. Explicit non-goals (repeat)

No cloud gaze service, no always-on camera, no continuous hands-free typing in v1, no game anti-cheat support, no mobile, no vendor-hardware requirement, no custom general gaze model training. See [00 § 5](00-overview.md#5-scope).
