# 09 — Evaluation & Testing

## 1. Testing strategy

Five layers, each with a clear owner and purpose:

| Layer | What | Runs | Purpose |
| --- | --- | --- | --- |
| 1. Unit / property tests | Pure logic: FSMs, tracker math, calibration fit, intent taxonomy, config validation | CI (fast, deterministic) | Correctness of rules and invariants |
| 2. Replay tests | Recorded video + event logs through the full offline pipeline | CI (golden metrics) + local | Accuracy/latency regressions, model comparisons |
| 3. Hardware-in-loop (HIL) tests | Real camera + scripted pointer/keyboard automation on reference machines | Nightly/manual | Platform adapters, hotkeys, injection, permissions, overlay |
| 4. Cross-platform matrix | Manual + scripted matrix across OSes, displays, cameras | Per milestone | Parity verification |
| 5. Human studies | Consent-based, small-n structured sessions | M1, M2, M4 | Real usability, error rates, false-click budget |

**Rule:** anything that can be made deterministic is tested deterministically. Videos, synthetic streams, and event sequences replace humans in CI; humans only confirm real-world behaviour at gates.

## 2. Metric definitions

Let `e_i` be the angular difference between the predicted gaze ray/point and ground-truth target at sample `i` (using calibration's viewing-distance assumption: `θ = atan2(px_error, view_dist_px)` or the stored degrees conversion), and `p_i` the screen-space error in logical px.

| Metric | Definition | Where used |
| --- | --- | --- |
| **Angular error** | median, p90, p95 of `e_i` over evaluation points | Calibration validation, model bake-off |
| **Pixel error** | median/p90 of `p_i` on the evaluation display | Calibration, UX diagnostics |
| **Hit rate (target size S)** | fraction of trials where first click lands inside an S×S px target centred on the intended point (S = 48/64/96) | Interaction acceptance |
| **Time to click** | from fixation start on target to click injection | UX quality |
| **Cursor jitter (RMS)** | RMS displacement of pointer from its mean during a 2 s steady fixation with no intended movement | Tracker tuning |
| **Saccade overshoot** | max excursion beyond target position after a fixation jump / jump distance | Tracker tuning |
| **Gaze-to-pointer latency** | time from simulated gaze change to pointer settle (≤ 0.5° of destination) | Performance |
| **Intentional-blink recall** | correctly detected intentional long blinks / instructed attempts | Blink intent |
| **Blink precision** | intentional-blink clicks / all blink-triggered clicks (no other gesture mixed) | Blink intent |
| **False clicks per minute** | clicks emitted when no click was intended (human study), per minute in `Tracking` | Safety gate |
| **Missed-click rate** | intended clicks not emitted (false negatives) / intended | Safety gate |
| **Dwell cancel rate** | dwells canceled by movement/blink before completion / dwell attempts | Dwell tuning |
| **Arm latency** | chord release → pointer ready | Performance |
| **Calibration duration** | from intro dismissal to result screen | UX |
| **Calibration acceptance rate** | participants reaching `Pass` on first attempt | Calibration UX |
| **Tracking coverage** | % of armed time in `Tracking` vs `Paused`/`Acquiring` in normal use (no deliberate occlusion) | Reliability |
| **Session abort/drift events** | recalibrations, drift hints per session-hour | Calibration drift |
| **Subjective** | 1–7 ratings: "cursor control", "click confidence", "fatigue", "would use again" | Human studies |

## 3. Reference displays and viewing distances

- **Reference display A:** 24″ 1920×1080, 100% scale, viewing distance 60 cm (≈ 38 px/° → 1.5° ≈ 57 px; 2° ≈ 76 px).
- **Reference display B:** 27″ 2560×1440, 100% scale, 65 cm.
- **Reference display C:** 14″ laptop 1920×1200 (or 2880×1800 @ 200%), 55 cm.
- Targets: 174 px corresponds to 4.5° (the classic gaze target) but UI targets are 48–96 px (≈ 1.3–2.5° at reference A). Expect 48 px targets to be near the accuracy limit → this is why 96 px is the primary acceptance benchmark.

## 4. Datasets and recording protocol

### 4.1 Public datasets (model evaluation only)

- **EVE** — real-world webcam gaze dataset; useful for evaluating appearance models under realistic webcam conditions.
- **MPIIFaceGaze / ETH-XGaze / Gaze360 / GazeCapture** — model selection/training benchmarks; not representative of Heimdall's exact setup (desktop + calibration regression).
- **Restrictions:** verify license for each model/dataset before shipping anything derived; research-only datasets/models stay in the research harness.

### 4.2 Internal replay corpus (local, consent-based)

- **Recording format:** video (H.264/VP9, 30 fps, original resolution) + `session.json` with ground-truth timeline: target screen points shown and when, display geometry/scale, camera name, conditions metadata (lighting, eyewear, distance), participant pseudonymous id, consent flag, any instructed gestures (blink attempts with expected intent).
- **Tooling (all Rust):** `heimdall-research` records (camera capture via `nokhwa`, video encode/decode via `video-rs`/`ffmpeg-next`, or PNG frame sequences for small fixtures); the replay runner consumes the same files through the same `heimdall-vision` pipeline. For CI, use pre-extracted frame sequences for vision-level goldens.
- **Storage:** recordings stay in the team's consenting-device storage (never in git); small synthetic/synthetic-derived fixtures only in `fixtures/`. Delete on participant request; documented consent text says exactly what is recorded, where it stays, and how to delete.
- **Scenarios to cover:** normal lighting; dim; bright/backlit; glasses (with/without reflections); no glasses; contacts; head pose ±20° yaw / ±15° pitch / ±10° roll; distance 45/60/80 cm; built-in and external 720p/1080p cams; 24″/27″/laptop displays; 1 and 2 monitors; Windows/macOS/Linux; 5+ diverse participants (skin tone, age, facial hair, makeup).

### 4.3 Synthetic streams

For unit and property tests, generate `GazeSample`/event sequences directly: perfect tracking, noisy tracking (calibrated noise), dropouts, blink timelines, saccades, face loss, epoch changes, corner states. Used for FSM conformance and fuzz/property testing without any video.

## 5. Replay harness and goldens

- **Replay runner:** `heimdall-replay` feeds recorded video through the same Rust `heimdall-vision` + `heimdall-core` pipeline the app uses (replay mode). Deterministic: fixed timestamps from the recording, no wall-clock dependence; output JSON of all metrics + event log.
- **Golden metrics:** for each fixture/replay, store expected metric ranges in `fixtures/goldens/*.json` (not exact equality — ranges with tolerances; exact for pure-logic cases). CI fails on regression beyond tolerance (e.g., calibration median error +10% or absolute +0.2°; hit rate −3 pts; jitter +1 px; latency +10%).
- **Event-log comparison:** for scripted scenarios, compare the intent/injection event sequence to an expected sequence (e.g., `[dwell_start, dwell_complete, click(left)]`).
- **Model bake-off harness:** runs candidate models over the corpus, produces the comparison table required for [02 § 9](02-gaze-estimation.md#9-open-experiments--questions-for-m0) and [M0 exit criteria](#8-acceptance-gates-per-milestone).

## 6. Test matrix (HIL / manual)

| Dimension | Values |
| --- | --- |
| OS | Windows 10/11, macOS 13/14/15, Ubuntu/Fedora X11, (Wayland: GNOME, KDE, wlroots) |
| Camera | laptop built-in 720p, external USB 1080p, USB 480p class |
| Display | reference A/B/C; 2 monitors (same and mixed DPI 100/150%); negative-origin monitor |
| Lighting | normal office, dim, bright backlit, mixed daylight |
| Eyewear | none, glasses, glasses glare, contacts |
| Head pose | neutral, yaw ±20°, pitch ±15°, lean closer/farther |
| Trigger | Ctrl+Win, Ctrl+Alt+Space, modifier-only, external CLI, tray |
| Interaction | dwell, long blink, wink (optional), mouse preempt, foreground change, Esc |
| Physical modifiers | none, Shift held, Ctrl held (must never leak), 3rd-key combos (Win+Ctrl+D etc.) |

Automation where possible: pointer position probes via platform APIs, screen capture of overlay, synthetic input generation (separate from Heimdall's injector); hotkey simulation via OS-level test drivers or hardware macro where hooks require it.

## 7. Human study protocol

### 7.1 Pilot studies (M1, n = 5–8; M2, n = 8–12; M4, n = 8–12)

- **Consent:** written plain-language consent; what is recorded (video only if they agree; otherwise metrics only); can stop/delete anytime; local-only storage.
- **Session outline (~60 min):**
  1. Setup + consent + questionnaire (eyewear, glasses, screen setup, prior eye-tracking experience).
  2. First-run wizard (permissions, calibration, blink setup) — measure time and failure points.
  3. Practice sandbox (big targets).
  4. Task block A — pointing: click specified targets of sizes 48/64/96 px at fixed positions (e.g., 30 trials per size), measure hit rate/time-to-click.
  5. Task block B — realistic micro-tasks: click a button in a mock form, open a menu item, hover a tooltip, close a dialog, click in a browser-like page.
  6. Task block C — false-click assessment: natural reading/browsing while armed for fixed intervals (no click instructions), count emitted clicks.
  7. Intentional-blink trials (if enabled): instructed clicks via long blink (≥ 25).
  8. Disarm/safety tests (Esc, chord, mouse override, lock screen).
  9. Debrief: SUS/NASA-TLX-lite + 5 questions + think-aloud notes.
- **Analysis:** per-metric aggregates with CIs; note outliers and failures qualitatively; small n means report medians and ranges, not significance claims.
- **Safety stopping rule:** any participant experiencing repeated false clicks (> 1/min) → stop the arm-while-browsing block for that participant, record as blocker.

### 7.2 Ethics and privacy

- No raw video persisted unless a separate recording consent is signed; default: metrics only. Pseudonymous IDs. Local encrypted storage. See [10](10-privacy-and-security.md).

## 8. Acceptance gates per milestone

Each gate must pass to proceed (or be explicitly waived with a recorded reason). Gates are deliberately conservative for safety-critical behavior (false clicks, leaks).

### M0 — Research harness & model bake-off

| Criterion | Target |
| --- | --- |
| Calibrated accuracy on internal corpus (9-pt ridge, prototype) | median ≤ 2.5°, p90 ≤ 4.0° on ≥ 5 participants, normal lighting |
| Uncalibrated vs calibrated gain demonstrated | calibration reduces median error ≥ 30% |
| Blink signal | natural-blink replay: zero click candidates above proposed threshold over 10 min/participant; blendshape vs EAR comparison done |
| Latency feasibility | pipeline fits ≤ 29 ms/frame CPU-only on reference laptop with chosen candidate(s) (or lightweight fallback chosen) |
| Model/licence report | candidates, licences, redistribution status, ONNX export feasibility |
| Replay recording format + harness working | ≥ 5 h of labelled corpus recorded with consent |

### M1 — Calibration & pointer prototype (early Rust)

| Criterion | Target |
| --- | --- |
| Calibrated error (human, 9-pt) | median ≤ 2.0°, p90 ≤ 3.0°; ≥ 4/5 participants pass first attempt |
| Calibration time | ≤ 30 s (median), ≤ 45 s p95 |
| Cursor jitter | RMS ≤ 8 px (reference A) at fixation; "controllable" rating ≥ 4/5 median |
| Tracker unit/property tests | pass (deadband, saccade hold, One-Euro, latency) |
| Latency | gaze-to-pointer ≤ 150 ms p95 |
| Calibration persistence | encrypted profile round-trip, fingerprint invalidation works |

### M2 — Activation gate & intent engine (Rust/Tauri app skeleton)

| Criterion | Target |
| --- | --- |
| False clicks | ≤ 0.2/min while `Tracking` in natural-use block; zero false clicks in disarmed state |
| Intentional blink recall | ≥ 95% in instructed trials; false blink clicks 0 in natural blocks |
| Dwell hit rate | ≥ 90% on 96 px targets, ≥ 75% on 64 px (benchmark), measured in study |
| Safety invariants | property tests pass: no injection while disarmed/paused/grace/cooldown; no modifier-leak (Ctrl physically held test); disarm → injection impossible ≤ 1 tick |
| Hotkey | clean-release, third-key cancel, Win suppression, Esc consumption, debounce all pass (Windows) |
| Camera gate | camera never open while disarmed (probe test); arm p95 ≤ 600 ms; disarm → closed ≤ 1 s |
| Arm-without-calibration flow | enters `Calibrating`, abort/pass paths tested |
| Crash safety | kill during armed session → no stuck buttons, camera released, restart disarmed |

### M3 — Cross-platform & packaging

| Criterion | Target |
| --- | --- |
| Feature parity | matrix [07 § 10](07-platform-integration.md#10-platform-acceptance-matrix-m3) passes on Windows + macOS; X11 passes; Wayland go/no-go decided and documented |
| Permissions UX | first-run wizard on each platform; denial/revocation handling verified |
| Mixed-DPI multi-monitor | cursor lands within 2° across displays with different scale; calibration invalidates on layout change |
| Overlay | transparent, click-through, topmost, no focus steal on all Tier 1; excluded from capture where supported |
| Packaging | signed/notarized installers; clean install/uninstall; single instance; external CLI works |
| Replay goldens | same metrics across OSes for vision/tracker core (within tolerance) |

### M4 — Hardening & release candidate

| Criterion | Target |
| --- | --- |
| All M2/M3 gates on final builds | no regressions |
| Human study (n ≥ 8) | hit rate ≥ 90% @96 px; false clicks ≤ 0.2/min; recall ≥ 95%; median calibrated error ≤ 2.0°; "would use again" median ≥ 5/7 |
| Performance | CPU-only profile meets budgets; degradation ladder tested; memory stable |
| Privacy | data-map review complete; delete-all verified; no network calls in normal operation (network trace) |
| Supply chain | models pinned by SHA-256; releases signed; dependency audit |
| Documentation | user guide (shortcut, calibration, blink tuning, troubleshooting, privacy) + known limitations |

### M5 — Research (post-1.0)

- Custom intent classifier and/or personal refinement adapter — go/no-go in [02 § 8](02-gaze-estimation.md#8-research-appendix--training-our-own-model-m5-conditional).
- Precision mode, drag/scroll, hardware eye-tracker backend — evaluated against user demand; not gated by a date.

## 9. Bug severity and triage

| Severity | Definition | Examples | Response |
| --- | --- | --- | --- |
| **S1 — Safety** | Unintended clicks, input injection while disarmed, modifier leak, stuck mouse button, camera open while disarmed | Click injected in Disarmed; Ctrl+click when chord held; camera LED on when idle | Stop-ship; fix before any release; add regression test immediately |
| **S2 — Core broken** | Cannot arm/calibrate/click reliably; crash | Hotkey never fires; calibration always fails; app crash on arm | Fix in current milestone |
| **S3 — Major UX** | Significant degradation or annoyance with workaround | Jitter over budget; wrong display selection; overlay stuck on top | Fix in milestone or next |
| **S4 — Minor** | Cosmetic, rare | Toast wording; HUD alignment | Backlog |

## 10. Regression workflow

1. Every bug fix adds a failing test first (unit/replay/property) where feasible.
2. Goldens live with fixtures; CI runs unit + property + replay (`heimdall-replay` on small fixtures).
3. HIL matrix run manually per milestone and before releases; results recorded in a checklist.
4. Model or calibration changes require re-running the bake-off metrics and updating goldens with a documented justification.
5. Performance baseline JSON committed; CI warns on > 10% regressions.

## 11. Open testing questions

1. What is the minimum-size internal corpus (participants × hours × conditions) needed to trust M0 model selection? Default proposal: 5 participants × 4 lighting/eyewear scenarios × ~15 min each covering grid + head poses.
2. Can we automate punctuation of hotkey chord tests on Windows/macOS without a hardware macro? (Look at OS test APIs / virtual HID; otherwise document a short manual script.)
3. Which public datasets, if any, can legally be used to sanity-check the gaze model before shipping? Research-only use is fine; keep them out of product artifacts.
4. How do we measure "intended click" in the natural-use block without biasing the user? Proposal: post-session annotated review of clip/timeline or a think-aloud operator, with an explicit definition.
