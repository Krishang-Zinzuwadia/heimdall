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
- [ ] **Model artifacts**: supply SHA-256-pinned ONNX files in `models/manifest.json` conforming to the documented contracts (`box5` face detector, `geometry_v1` landmark/closure, L2CS-style gaze bins + optional regression), then run on-device latency/enablement checks (docs/08 budgets, docs/09 gates).
- [ ] **Real hotkey + injection HIL**: Windows low-level hook (clean release, Win suppression, third-key combos, Esc consume, elevated-window limitation), SendInput clicks, DPAPI keystore; macOS Accessibility/Input Monitoring prompts, CGEventTap + CGEvent injection flags; Linux X11 grab/XTest/RandR; Wayland external-trigger + portal limitations.
- [ ] **Overlay visual QA** per OS: transparency, click-through, focus stealing, capture exclusion (Windows style probe is surfaced in Diagnostics; verify on each compositor).
- [ ] **Multi-monitor / mixed-DPI** calibration, display-change disarm, fingerprint invalidation on real hardware notifications.
- [ ] **Camera lifecycle**: open latency p95 ≤ 600 ms, LED off when disarmed, close ≤ 1 s, unplug → Fault/Disarmed.
- [ ] **Human study** (docs/09 metrics): calibration pass rate/time, hit rate on 96 px targets, false clicks/min, blink recall, fatigue — requires consenting participants.
- [ ] **Tauri UI manual QA** in the packaged build (tray menu actions, onboarding wizard, settings save/reload, blink setup, diagnostics copy).
- [ ] **Packaging/signing/notarization** and release workflows (`tauri build`) on each OS.
